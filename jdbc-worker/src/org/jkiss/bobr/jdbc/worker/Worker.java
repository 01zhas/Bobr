/*
 * DBeaver - Universal Database Manager
 * Copyright (C) 2010-2026 DBeaver Corp and others
 *
 * Licensed under the Apache License, Version 2.0 (the "License");
 * you may not use this file except in compliance with the License.
 * You may obtain a copy of the License at
 *
 *     http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing, software
 * distributed under the License is distributed on an "AS IS" BASIS,
 * WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
 * See the License for the specific language governing permissions and
 * limitations under the License.
 */
package org.jkiss.bobr.jdbc.worker;

import org.jkiss.bobr.jdbc.protocol.Pack;
import org.jkiss.code.NotNull;
import org.jkiss.code.Nullable;

import java.io.FileDescriptor;
import java.io.FileInputStream;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.net.MalformedURLException;
import java.net.URL;
import java.net.URLClassLoader;
import java.nio.file.Files;
import java.nio.file.Path;
import java.sql.Connection;
import java.sql.Driver;
import java.sql.DriverPropertyInfo;
import java.sql.SQLException;
import java.util.ArrayList;
import java.util.List;
import java.util.Map;
import java.util.Properties;
import java.util.concurrent.ConcurrentHashMap;

import static org.jkiss.bobr.jdbc.protocol.Protocol.*;

/**
 * The process in which the JDBC drivers of the new client live. It reads requests from stdin and
 * answers on stdout; its log is stderr. The messages are described in protocol/README.md.
 * <p>
 * The main thread only reads, so that a cancel arrives while a statement runs. Each connection has
 * a thread of its own, which runs its requests one after another. When stdin closes, the client is
 * gone: statements are canceled, open transactions rolled back and the process ends.
 */
public final class Worker {
    /** What a failed message says about its kind and outcome, numbers of protocol/README.md. */
    static final long CONNECT_FAILED = 0;
    static final long QUERY_FAILED = 1;
    static final long CONNECTION_LOST = 2;
    static final long LIMIT_EXCEEDED = 3;
    static final long PROTOCOL_ERROR = 4;
    static final long NOT_APPLIED = 1;
    static final long UNKNOWN = 2;

    private static final int SHUTDOWN_MILLIS = 5_000;

    private final OutputStream out;
    private final Map<Long, Session> sessions = new ConcurrentHashMap<>();
    /** Requests which have no final reply yet, so that a cancel finds them. */
    private final Map<Long, Request> requests = new ConcurrentHashMap<>();
    /** One class loader for each set of JAR files, so that two versions of a driver can both be used. */
    private final Map<List<String>, ClassLoader> loaders = new ConcurrentHashMap<>();
    private long lastSession;

    private Worker(@NotNull OutputStream out) {
        this.out = out;
    }

    public static void main(@NotNull String[] args) throws IOException {
        InputStream in = new FileInputStream(FileDescriptor.in);
        Worker worker = new Worker(new FileOutputStream(FileDescriptor.out));
        // a driver which prints must not break the channel
        System.setOut(System.err);
        try {
            worker.serve(in);
        } finally {
            worker.shutdown();
        }
    }

    private void serve(@NotNull InputStream in) throws IOException {
        Object hello = Pack.readFrame(in);
        if (!(hello instanceof List<?> greeting) || !Long.valueOf(HELLO).equals(greeting.get(0))) {
            return;
        }
        send(message(HELLO, VERSION, List.of()));
        if (!Long.valueOf(VERSION).equals(greeting.get(1))) {
            return;
        }
        while (Pack.readFrame(in) instanceof List<?> message) {
            handle(message);
        }
    }

    private void handle(@NotNull List<?> m) {
        long kind = number(m, 0);
        long id = number(m, 1);
        if (kind == CONNECT) {
            Session session = new Session(this, ++lastSession);
            Request request = start(id, session);
            session.run(request, () -> connect(request, text(m, 2), strings(m.get(3)), text(m, 4), pairs(m.get(5)), (Boolean) m.get(6)));
        } else if (kind == DRIVER_INFO) {
            Session session = new Session(this, ++lastSession);
            Request request = start(id, session);
            session.run(request, () -> {
                try {
                    driverInfo(request, text(m, 2), strings(m.get(3)), text(m, 4));
                } finally {
                    session.stop();
                }
            });
        } else if (kind == CANCEL) {
            Request request = requests.get(id);
            if (request != null) {
                request.session.cancel(request);
            }
        } else if (kind == FETCH || kind == CLOSE) {
            Request request = requests.get(id);
            if (request == null) {
                return; // it ended while this message was on its way
            }
            if (kind == FETCH) {
                request.session.run(request, () -> request.session.fetch(request, number(m, 2), number(m, 3)));
            } else {
                request.session.run(request, () -> request.session.close(request));
            }
        } else if (kind == EXECUTE || kind == METADATA || kind == COMMIT || kind == ROLLBACK || kind == DISCONNECT
            || kind == AUTO_COMMIT || kind == PING) {
            Session session = sessions.get(number(m, 2));
            if (session == null) {
                reply(id, failed(id, QUERY_FAILED, NOT_APPLIED, null, 0, "There is no such connection"));
                return;
            }
            Request request = start(id, session);
            if (kind == EXECUTE) {
                request.whole = (Boolean) m.get(6);
                session.run(request, () -> session.execute(request, text(m, 3), number(m, 4), number(m, 5)));
            } else if (kind == METADATA) {
                session.run(request, () -> session.metadata(request, number(m, 3), (String) m.get(4), (String) m.get(5),
                    (String) m.get(6), number(m, 7), number(m, 8)));
            } else if (kind == DISCONNECT) {
                sessions.remove(session.id);
                session.run(request, () -> session.disconnect(request));
            } else if (kind == PING) {
                session.run(request, () -> session.ping(request));
            } else if (kind == AUTO_COMMIT) {
                session.run(request, () -> session.autoCommit(request, (Boolean) m.get(3)));
            } else {
                session.run(request, () -> session.finish(request, kind == COMMIT));
            }
        } else {
            send(failed(id, PROTOCOL_ERROR, NOT_APPLIED, null, 0, "Unknown request"));
        }
    }

    @NotNull
    private Request start(long id, @NotNull Session session) {
        Request request = new Request(id, session);
        requests.put(id, request);
        return request;
    }

    private void connect(
        @NotNull Request request,
        @NotNull String driverClass,
        @NotNull List<String> jars,
        @NotNull String url,
        @NotNull Properties properties,
        boolean autoCommit
    ) {
        Session session = request.session;
        try {
            Driver driver = driver(driverClass, jars);
            Thread.currentThread().setContextClassLoader(driver.getClass().getClassLoader());
            Connection connection = driver.connect(url, properties);
            if (connection == null) {
                throw new SQLException("The driver does not accept this address");
            }
            session.open(connection, autoCommit);
            if (request.canceled) {
                session.discard();
                reply(request.id, message(CANCELLED, request.id, false));
                return;
            }
            sessions.put(session.id, session);
            reply(request.id, message(CONNECTED, request.id, session.id));
        } catch (Throwable e) {
            // a broken driver throws errors too; none of them may end the worker
            reply(request.id, failed(request.id, CONNECT_FAILED, NOT_APPLIED, state(e), code(e), text(e)));
            session.stop();
        }
    }

    /** The properties which a driver offers for an address: name, value, required, description. */
    private void driverInfo(@NotNull Request request, @NotNull String driverClass, @NotNull List<String> jars, @NotNull String url) {
        try {
            DriverPropertyInfo[] properties = driver(driverClass, jars).getPropertyInfo(url, new Properties());
            List<Object> rows = new ArrayList<>();
            for (DriverPropertyInfo p : properties) {
                rows.add(List.of(Session.cell(p.name), Session.cell(p.value), Session.cell(p.required), Session.cell(p.description)));
            }
            send(message(COLUMNS, request.id, List.of(
                Session.column("name", "text"), Session.column("value", "text"),
                Session.column("required", "boolean"), Session.column("description", "text"))));
            reply(request.id, message(PAGE, request.id, 1, false, rows));
        } catch (Throwable e) {
            reply(request.id, failed(request.id, CONNECT_FAILED, NOT_APPLIED, state(e), code(e), text(e)));
        }
    }

    /** Loads a driver from local files. Nothing is downloaded here. */
    @NotNull
    private Driver driver(@NotNull String driverClass, @NotNull List<String> jars) throws ReflectiveOperationException, SQLException {
        for (String jar : jars) {
            if (!Files.isRegularFile(Path.of(jar))) {
                throw new SQLException("The driver file is missing: " + jar);
            }
        }
        ClassLoader loader = loaders.computeIfAbsent(List.copyOf(jars), Worker::loader);
        Object driver = Class.forName(driverClass, true, loader).getConstructor().newInstance();
        if (!(driver instanceof Driver d)) {
            throw new SQLException("The class is not a JDBC driver: " + driverClass);
        }
        return d;
    }

    @NotNull
    private static ClassLoader loader(@NotNull List<String> jars) {
        URL[] urls = jars.stream().map(jar -> {
            try {
                return Path.of(jar).toUri().toURL();
            } catch (MalformedURLException e) {
                throw new IllegalArgumentException(e);
            }
        }).toArray(URL[]::new);
        // the platform loader and not ours: drivers see java.sql and nothing of the worker
        return new URLClassLoader(urls, ClassLoader.getPlatformClassLoader());
    }

    /** A final reply: the request is over before the client can learn of it. */
    void reply(long request, @NotNull List<Object> message) {
        requests.remove(request);
        send(message);
    }

    synchronized void send(@NotNull List<Object> message) {
        try {
            Pack.writeFrame(out, message);
        } catch (IOException e) {
            // the client is gone, the main thread sees the closed stdin
            System.err.println("The reply could not be sent");
        }
    }

    @NotNull
    static List<Object> failed(long request, long kind, long outcome, @Nullable String state, long code, @NotNull String text) {
        return message(FAILED, request, kind, outcome, state, code, text, null);
    }

    /**
     * The character of the statement, counted from 1, where PostgreSQL says it failed. The worker is built
     * without the driver, so it asks by name; other drivers give nothing.
     */
    @Nullable
    static Long position(@NotNull SQLException e) {
        try {
            Object server = e.getClass().getMethod("getServerErrorMessage").invoke(e);
            if (server != null && server.getClass().getMethod("getPosition").invoke(server) instanceof Integer p && p > 0) {
                return p.longValue();
            }
        } catch (ReflectiveOperationException ignored) {
            // not a driver which tells the place
        }
        return null;
    }

    @Nullable
    static String state(@NotNull Throwable e) {
        return e instanceof SQLException s ? s.getSQLState() : null;
    }

    static long code(@NotNull Throwable e) {
        return e instanceof SQLException s ? s.getErrorCode() : 0;
    }

    @NotNull
    static String text(@NotNull Throwable e) {
        String text = e instanceof SQLException && e.getMessage() != null ? e.getMessage() : e.toString();
        return text.length() > 4000 ? text.substring(0, 4000) : text;
    }

    private void shutdown() {
        // a driver which hangs must not keep the process alive
        Thread watchdog = new Thread(() -> {
            try {
                Thread.sleep(SHUTDOWN_MILLIS);
            } catch (InterruptedException ignored) {
                // ends the process too
            }
            Runtime.getRuntime().halt(1);
        });
        watchdog.setDaemon(true);
        watchdog.start();
        for (Request request : requests.values()) {
            request.session.cancel(request);
        }
        List<Session> open = new ArrayList<>(sessions.values());
        for (Session session : open) {
            session.shutdown();
        }
        for (Session session : open) {
            session.await(SHUTDOWN_MILLIS);
        }
        System.exit(0);
    }

    private static long number(@NotNull List<?> m, int i) {
        return (Long) m.get(i);
    }

    @NotNull
    private static String text(@NotNull List<?> m, int i) {
        return (String) m.get(i);
    }

    @NotNull
    private static List<String> strings(@NotNull Object value) {
        List<String> strings = new ArrayList<>();
        for (Object item : (List<?>) value) {
            strings.add((String) item);
        }
        return strings;
    }

    @NotNull
    private static Properties pairs(@NotNull Object value) {
        Properties properties = new Properties();
        for (Object item : (List<?>) value) {
            List<?> pair = (List<?>) item;
            properties.setProperty((String) pair.get(0), (String) pair.get(1));
        }
        return properties;
    }
}
