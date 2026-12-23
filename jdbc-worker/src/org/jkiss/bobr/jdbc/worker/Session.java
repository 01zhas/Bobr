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
import org.jkiss.bobr.jdbc.protocol.Values;
import org.jkiss.code.NotNull;
import org.jkiss.code.Nullable;

import java.sql.Connection;
import java.sql.DatabaseMetaData;
import java.sql.ResultSet;
import java.sql.ResultSetMetaData;
import java.sql.SQLException;
import java.sql.SQLWarning;
import java.sql.Statement;
import java.time.LocalDate;
import java.time.LocalDateTime;
import java.time.LocalTime;
import java.time.OffsetDateTime;
import java.time.OffsetTime;
import java.util.ArrayList;
import java.util.LinkedHashSet;
import java.util.List;
import java.util.Locale;
import java.util.Set;
import java.util.UUID;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.RejectedExecutionException;
import java.util.concurrent.TimeUnit;

import static org.jkiss.bobr.jdbc.protocol.Protocol.*;

/** One connection and its thread. Only {@link #cancel} is called from another one. */
final class Session {
    /** Text and bytes beyond this length are sent as their beginning only. */
    private static final int PREVIEW = 64 * 1024;
    /** The largest value which is sent whole when a statement asks for whole values; a row must fit a page. */
    private static final int WHOLE = 2 * 1024 * 1024;
    private static final int PLAN = 4 * 1024 * 1024;
    /** A page ends at this size whatever the client asks, so that its frame is not refused. */
    private static final long MAX_PAGE = Pack.MAX_FRAME / 2;
    private static final int MAX_WARNINGS = 100;
    private static final int MAX_WARNING = 4000;

    final long id;
    private final Worker worker;
    private final ExecutorService thread = Executors.newSingleThreadExecutor();
    /** Requests with an open result. They belong to the thread of the session. */
    private final Set<Request> open = new LinkedHashSet<>();
    /** The largest value of the current page which is not cut to a preview. */
    private int preview = PREVIEW;
    private Connection connection;
    private String provider = "";

    Session(@NotNull Worker worker, long id) {
        this.worker = worker;
        this.id = id;
    }

    void run(@NotNull Request request, @NotNull Runnable task) {
        submit(() -> {
            try {
                task.run();
            } catch (Throwable e) {
                // out of memory and broken drivers end the request, not the worker
                release(request);
                long kind = e instanceof OutOfMemoryError ? Worker.LIMIT_EXCEEDED : Worker.QUERY_FAILED;
                worker.reply(request.id, Worker.failed(request.id, kind, Worker.UNKNOWN, null, 0, Worker.text(e)));
            }
        });
    }

    private void submit(@NotNull Runnable task) {
        try {
            thread.execute(task);
        } catch (RejectedExecutionException e) {
            // the connection is closing, which ends its requests
        }
    }

    void open(@NotNull Connection connection, boolean autoCommit) throws SQLException {
        this.connection = connection;
        connection.setAutoCommit(autoCommit);
        provider = connection.getMetaData().getDatabaseProductName().toLowerCase(Locale.ROOT);
    }

    void execute(@NotNull Request request, @NotNull String sql, long maxRows, long maxBytes) {
        if (request.canceled) {
            worker.reply(request.id, message(CANCELLED, request.id, false));
            return;
        }
        try {
            Statement statement = connection.createStatement();
            request.running = statement;
            statement.setFetchSize((int) Math.min(Math.max(maxRows, 1), 10_000));
            boolean rows = statement.execute(sql);
            warnings(request, statement);
            if (request.canceled) {
                close(statement);
                worker.reply(request.id, message(CANCELLED, request.id, true));
            } else if (rows) {
                publish(request, statement, statement.getResultSet(), maxRows, maxBytes);
            } else {
                long updated = statement.getLargeUpdateCount();
                close(statement);
                worker.reply(request.id, message(DONE, request.id, updated < 0 ? null : updated));
            }
        } catch (SQLException e) {
            fail(request, e);
        }
    }

    /** Notices of the database, which would be lost with the statement. */
    private void warnings(@NotNull Request request, @NotNull Statement statement) {
        List<Object> texts = new ArrayList<>();
        try {
            for (SQLWarning w = statement.getWarnings(); w != null && texts.size() < MAX_WARNINGS; w = w.getNextWarning()) {
                String text = string(w.getMessage());
                texts.add(text.substring(0, Math.min(text.length(), MAX_WARNING)));
            }
        } catch (SQLException e) {
            // the statement ran all the same
            System.err.println("The warnings could not be read");
        }
        if (!texts.isEmpty()) {
            worker.send(message(WARNINGS, request.id, texts));
        }
    }

    void ping(@NotNull Request request) {
        try {
            if (connection.isValid(10)) {
                worker.reply(request.id, message(DONE, request.id, (Object) null));
            } else {
                worker.reply(request.id, Worker.failed(request.id, Worker.CONNECTION_LOST, Worker.NOT_APPLIED,
                    null, 0, "The connection is closed"));
            }
        } catch (SQLException e) {
            fail(request, e);
        }
    }

    void autoCommit(@NotNull Request request, boolean on) {
        try {
            connection.setAutoCommit(on);
            worker.reply(request.id, message(DONE, request.id, (Object) null));
        } catch (SQLException e) {
            // switching it on commits, which a lost connection leaves open
            boolean lost = lost(e);
            worker.reply(request.id, Worker.failed(request.id, lost ? Worker.CONNECTION_LOST : Worker.QUERY_FAILED,
                lost && on ? Worker.UNKNOWN : Worker.NOT_APPLIED, e.getSQLState(), e.getErrorCode(), Worker.text(e)));
        }
    }

    /** what: 0 schemas, 1 tables and views, 2 columns; null narrows nothing. */
    void metadata(
        @NotNull Request request,
        long what,
        @Nullable String catalog,
        @Nullable String schema,
        @Nullable String table,
        long maxRows,
        long maxBytes
    ) {
        try {
            DatabaseMetaData metaData = connection.getMetaData();
            // SQLite has no getSchemas with filters
            ResultSet rows = what == 0 ? catalog == null && schema == null ? metaData.getSchemas() : metaData.getSchemas(catalog, schema)
                : what == 1 ? metaData.getTables(catalog, schema, table, null)
                : metaData.getColumns(catalog, schema, table, null);
            publish(request, null, rows, maxRows, maxBytes);
        } catch (SQLException e) {
            fail(request, e);
        }
    }

    private void publish(
        @NotNull Request request,
        @Nullable Statement statement,
        @NotNull ResultSet rows,
        long maxRows,
        long maxBytes
    ) throws SQLException {
        ResultSetMetaData metaData = rows.getMetaData();
        List<Object> columns = new ArrayList<>();
        for (int i = 1; i <= metaData.getColumnCount(); i++) {
            columns.add(List.of(metaData.getColumnLabel(i), metaData.getColumnType(i), string(metaData.getColumnTypeName(i)),
                metaData.getPrecision(i), metaData.getScale(i)));
        }
        request.result = new Result(statement, rows, columns.size());
        open.add(request);
        worker.send(message(COLUMNS, request.id, columns));
        fetch(request, maxRows, maxBytes);
    }

    @NotNull
    static List<Object> column(@NotNull String name, @NotNull String type) {
        return List.of(name, java.sql.Types.OTHER, type, 0, 0);
    }

    void fetch(@NotNull Request request, long maxRows, long maxBytes) {
        Result result = request.result;
        if (result == null) {
            return; // ended while this message waited
        }
        request.running = result.statement;
        preview = request.whole ? WHOLE : PREVIEW;
        try {
            List<Object> page = new ArrayList<>();
            long bytes = 0;
            while (!request.canceled && page.size() < Math.max(maxRows, 1) && (page.isEmpty() || bytes < Math.min(maxBytes, MAX_PAGE))) {
                List<Object> row = next(result);
                if (row == null) {
                    break;
                }
                for (Object cell : row) {
                    bytes += ((byte[]) cell).length + 5;
                }
                page.add(row);
            }
            if (!request.canceled) {
                result.ahead = next(result);
            }
            if (request.canceled) {
                release(request);
                worker.reply(request.id, message(CANCELLED, request.id, false));
            } else if (bytes > MAX_PAGE + MAX_PAGE / 2) {
                release(request);
                worker.reply(request.id, Worker.failed(request.id, Worker.LIMIT_EXCEEDED, Worker.NOT_APPLIED, null, 0,
                    "One row is larger than a page may be"));
            } else if (result.ahead != null) {
                worker.send(message(PAGE, request.id, ++result.page, true, page));
            } else {
                release(request);
                worker.reply(request.id, message(PAGE, request.id, ++result.page, false, page));
            }
        } catch (SQLException e) {
            fail(request, e);
        }
    }

    @Nullable
    private List<Object> next(@NotNull Result result) throws SQLException {
        List<Object> row = result.ahead;
        if (row != null) {
            result.ahead = null;
            return row;
        }
        if (!result.rows.next()) {
            return null;
        }
        row = new ArrayList<>(result.columns);
        for (int i = 1; i <= result.columns; i++) {
            row.add(read(result.rows, i));
        }
        return row;
    }

    /** One cell. A value which has no form here goes as its text and is never guessed. */
    @NotNull
    private byte[] read(@NotNull ResultSet rows, int column) throws SQLException {
        String type = "";
        try {
            Object value = rows.getObject(column);
            if (value == null) {
                return cell(null);
            }
            if (value instanceof java.sql.Timestamp) {
                type = string(rows.getMetaData().getColumnTypeName(column));
                return cell(type.equals("timestamptz")
                    ? rows.getObject(column, OffsetDateTime.class) : rows.getObject(column, LocalDateTime.class));
            }
            if (value instanceof java.sql.Date) {
                return cell(rows.getObject(column, LocalDate.class));
            }
            if (value instanceof java.sql.Time) {
                type = string(rows.getMetaData().getColumnTypeName(column));
                return cell(type.equals("timetz")
                    ? rows.getObject(column, OffsetTime.class) : rows.getObject(column, LocalTime.class));
            }
            if (value instanceof String s) {
                return s.length() <= preview ? cell(s)
                    : cell(new Values.Lob(0, (long) s.length(), s.substring(0, Character.isHighSurrogate(s.charAt(PREVIEW - 1))
                        ? PREVIEW - 1 : PREVIEW)));
            }
            if (value instanceof byte[] b) {
                return b.length <= preview ? cell(b)
                    : cell(new Values.Lob(0, (long) b.length, java.util.Arrays.copyOf(b, PREVIEW)));
            }
            if (value instanceof java.sql.Blob blob) {
                long length = blob.length();
                if (length <= preview && preview > PREVIEW) {
                    return cell(blob.getBytes(1, (int) length));
                }
                return cell(new Values.Lob(0, length, blob.getBytes(1, (int) Math.min(length, PREVIEW))));
            }
            if (value instanceof java.sql.Clob clob) {
                long length = clob.length();
                if (length <= preview && preview > PREVIEW) {
                    return cell(clob.getSubString(1, (int) length));
                }
                return cell(new Values.Lob(0, length, clob.getSubString(1, (int) Math.min(length, PREVIEW))));
            }
            if (value instanceof java.sql.Array array && array.getArray() instanceof Object[] items) {
                // An element without a form here, or an array beyond the preview, is shown as text below.
                byte[] encoded = cell(items);
                if (encoded.length <= preview) {
                    return encoded;
                }
            }
            if (value instanceof ResultSet cursor) {
                // a refcursor, which the driver reads only inside a transaction
                type = string(rows.getMetaData().getColumnTypeName(column));
                try (cursor) {
                    return cell(new Values.Opaque(provider, type, json(cursor)));
                }
            }
            // PostgreSQL's driver gives money as a number up to the first thousands separator and
            // fails after it; its text is the whole value and what the server reads back
            if (value instanceof Double && rows.getMetaData().getColumnTypeName(column).equals("money")) {
                type = "money";
            } else if (value instanceof Boolean || value instanceof Number || value instanceof UUID
                || value instanceof LocalDate || value instanceof LocalTime || value instanceof LocalDateTime
                || value instanceof OffsetTime || value instanceof OffsetDateTime) {
                return cell(value);
            }
        } catch (SQLException | IllegalArgumentException e) {
            // for example money of PostgreSQL or text in a date column of SQLite: shown as text below
        }
        if (type.isEmpty()) {
            type = string(rows.getMetaData().getColumnTypeName(column));
        }
        String text = rows.getString(column);
        // A query plan is one value and is of no use cut short.
        int limit = rows.getMetaData().getColumnLabel(column).equals("QUERY PLAN") ? PLAN : preview;
        try {
            return cell(new Values.Opaque(provider, type,
                text != null && text.length() > limit ? text.substring(0, limit - 1) : text));
        } catch (IllegalArgumentException e) {
            return cell(new Values.Opaque(provider, type, null));
        }
    }

    /**
     * The rows of a cursor as a JSON array of objects with the values as their text, which the
     * value viewer shows as a tree. Rows which would not fit a preview are left out.
     */
    @NotNull
    private static String json(@NotNull ResultSet rows) throws SQLException {
        ResultSetMetaData columns = rows.getMetaData();
        StringBuilder text = new StringBuilder("[");
        while (rows.next()) {
            StringBuilder row = new StringBuilder(text.length() > 1 ? ",{" : "{");
            for (int i = 1; i <= columns.getColumnCount(); i++) {
                quote(row.append(i > 1 ? "," : ""), columns.getColumnLabel(i));
                String value = rows.getString(i);
                if (value == null) {
                    row.append(":null");
                } else {
                    quote(row.append(':'), value);
                }
            }
            if (text.length() + row.length() + 2 > PREVIEW) {
                break;
            }
            text.append(row).append('}');
        }
        return text.append(']').toString();
    }

    private static void quote(@NotNull StringBuilder to, @NotNull String text) {
        to.append('"');
        for (int i = 0; i < text.length(); i++) {
            char c = text.charAt(i);
            if (c == '"' || c == '\\') {
                to.append('\\').append(c);
            } else if (c < ' ') {
                to.append(String.format("\\u%04x", (int) c));
            } else {
                to.append(c);
            }
        }
        to.append('"');
    }

    @NotNull
    static byte[] cell(@Nullable Object value) {
        // BigInteger and every number class of the JDK have a form; others are refused by Values
        return Values.encode(value);
    }

    @NotNull
    private static String string(@Nullable String value) {
        return value == null ? "" : value;
    }

    void finish(@NotNull Request request, boolean commit) {
        try {
            if (commit) {
                connection.commit();
            } else {
                connection.rollback();
            }
            worker.reply(request.id, message(DONE, request.id, (Object) null));
        } catch (SQLException e) {
            // a commit which failed on a lost connection may have been done
            boolean lost = lost(e);
            worker.reply(request.id, Worker.failed(request.id, lost ? Worker.CONNECTION_LOST : Worker.QUERY_FAILED,
                lost && commit ? Worker.UNKNOWN : Worker.NOT_APPLIED, e.getSQLState(), e.getErrorCode(), Worker.text(e)));
        }
    }

    /** Ends a request whose result has rows left. */
    void close(@NotNull Request request) {
        if (request.result == null) {
            return; // its last page is already on the way
        }
        release(request);
        worker.reply(request.id, message(DONE, request.id, (Object) null));
    }

    void cancel(@NotNull Request request) {
        if (request.canceled) {
            return;
        }
        request.canceled = true;
        Statement statement = request.running;
        if (statement != null) {
            // some drivers talk to the server here, the reading thread must not wait for it
            Thread.startVirtualThread(() -> {
                try {
                    statement.cancel();
                } catch (SQLException e) {
                    System.err.println("The driver could not cancel the statement");
                }
            });
        }
        // an open result which nobody reads now ends here
        submit(() -> {
            if (request.result != null) {
                release(request);
                worker.reply(request.id, message(CANCELLED, request.id, false));
            }
        });
    }

    private void fail(@NotNull Request request, @NotNull SQLException e) {
        release(request);
        if (request.canceled) {
            worker.reply(request.id, message(CANCELLED, request.id, false));
            return;
        }
        boolean lost = lost(e);
        worker.reply(request.id, message(FAILED, request.id, lost ? Worker.CONNECTION_LOST : Worker.QUERY_FAILED,
            lost ? Worker.UNKNOWN : Worker.NOT_APPLIED, e.getSQLState(), (long) e.getErrorCode(), Worker.text(e),
            Worker.position(e)));
    }

    private boolean lost(@NotNull SQLException e) {
        if (e.getSQLState() != null && e.getSQLState().startsWith("08")) {
            return true;
        }
        try {
            return connection.isClosed();
        } catch (SQLException closed) {
            return true;
        }
    }

    private void release(@NotNull Request request) {
        Result result = request.result;
        request.result = null;
        request.running = null;
        open.remove(request);
        if (result != null) {
            close(result.rows);
            close(result.statement);
        }
    }

    private static void close(@Nullable AutoCloseable resource) {
        if (resource != null) {
            try {
                resource.close();
            } catch (Exception e) {
                System.err.println("The driver could not close a resource");
            }
        }
    }

    void disconnect(@NotNull Request request) {
        for (Request other : List.copyOf(open)) {
            release(other);
            worker.reply(other.id, message(CANCELLED, other.id, false));
        }
        closeConnection();
        worker.reply(request.id, message(DONE, request.id, (Object) null));
        stop();
    }

    /** Rolls back first: some drivers commit when a connection is closed. */
    private void closeConnection() {
        if (connection == null) {
            return;
        }
        try {
            if (!connection.isClosed() && !connection.getAutoCommit()) {
                connection.rollback();
            }
        } catch (SQLException e) {
            System.err.println("The transaction could not be rolled back");
        }
        close(connection);
    }

    /** Closes a connection which nobody will use. */
    void discard() {
        closeConnection();
        stop();
    }

    void stop() {
        thread.shutdown();
    }

    void shutdown() {
        thread.execute(this::closeConnection);
        thread.shutdown();
    }

    void await(int millis) {
        try {
            if (!thread.awaitTermination(millis, TimeUnit.MILLISECONDS)) {
                System.err.println("A connection did not close in time");
            }
        } catch (InterruptedException e) {
            Thread.currentThread().interrupt();
        }
    }
}
