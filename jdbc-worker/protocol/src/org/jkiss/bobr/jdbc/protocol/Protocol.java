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
package org.jkiss.bobr.jdbc.protocol;

import org.jkiss.code.NotNull;

import java.util.ArrayList;
import java.util.Arrays;
import java.util.List;

/**
 * Numbers of the channel. The messages are described in README.md.
 */
public final class Protocol {
    public static final long VERSION = 2;

    public static final long HELLO = 0;
    public static final long CONNECT = 1;
    public static final long EXECUTE = 2;
    public static final long FETCH = 3;
    public static final long CANCEL = 4;
    public static final long CLOSE = 5;
    public static final long COMMIT = 6;
    public static final long ROLLBACK = 7;
    public static final long DISCONNECT = 8;
    public static final long METADATA = 9;
    public static final long DRIVER_INFO = 10;
    public static final long AUTO_COMMIT = 11;
    public static final long PING = 12;
    public static final long CONNECTED = 20;
    public static final long COLUMNS = 21;
    public static final long PAGE = 22;
    public static final long DONE = 23;
    public static final long CANCELLED = 24;
    public static final long FAILED = 25;
    public static final long WARNINGS = 26;

    private Protocol() {
    }

    /** A message: its number and its fields, which may be null. */
    @NotNull
    public static List<Object> message(long kind, Object... fields) {
        List<Object> list = new ArrayList<>(fields.length + 1);
        list.add(kind);
        list.addAll(Arrays.asList(fields));
        return list;
    }
}
