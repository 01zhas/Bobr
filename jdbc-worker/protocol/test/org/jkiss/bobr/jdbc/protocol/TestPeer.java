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
import java.io.FileDescriptor;
import java.io.FileInputStream;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.util.ArrayList;
import java.util.List;

import static org.jkiss.bobr.jdbc.protocol.Protocol.*;

/**
 * A worker without a database for the tests of the client. The SQL of an execute is the number of
 * rows to give. The argument chooses how it misbehaves.
 */
public class TestPeer {

    public static void main(@NotNull String[] args) throws IOException {
        String mode = args.length > 0 ? args[0] : "serve";
        InputStream in = new FileInputStream(FileDescriptor.in);
        OutputStream out = new FileOutputStream(FileDescriptor.out);
        Object hello = Pack.readFrame(in);
        if (hello == null) {
            return;
        }
        Pack.writeFrame(out, message(HELLO, mode.equals("old-version") ? 0 : VERSION, List.of("test")));
        long next = 0;
        long total = 0;
        long page = 0;
        while (Pack.readFrame(in) instanceof List<?> message) {
            long kind = (Long) message.get(0);
            Object request = message.get(1);
            if (mode.equals("die") && (kind == EXECUTE || kind == COMMIT)) {
                return;
            }
            if (mode.equals("die-in-frame") && kind == EXECUTE) {
                out.write(new byte[] {0, 0, 0, 100, (byte) 0x93});
                return;
            }
            if (mode.equals("long-frame") && kind == EXECUTE) {
                out.write(new byte[] {127, -1, -1, -1});
                return;
            }
            if (kind == CONNECT) {
                Pack.writeFrame(out, message(CONNECTED, request, 7));
            } else if (kind == EXECUTE || kind == FETCH) {
                int limits = 3;
                if (kind == EXECUTE) {
                    next = 0;
                    page = 0;
                    total = Long.parseLong((String) message.get(3));
                    limits = 4;
                    Pack.writeFrame(out, message(COLUMNS, request, List.of(List.of("n", 4, "int4", 10, 0))));
                }
                long maxRows = (Long) message.get(limits - (kind == FETCH ? 1 : 0));
                long maxBytes = (Long) message.get(limits + 1 - (kind == FETCH ? 1 : 0));
                List<Object> rows = new ArrayList<>();
                long bytes = 0;
                // at least one row, so that a page always moves on
                while (next < total && rows.size() < maxRows && (rows.isEmpty() || bytes < maxBytes)) {
                    List<Object> row = List.of(Values.encode(next++), Values.encode("row"));
                    bytes += Pack.encode(row).length;
                    rows.add(row);
                }
                Pack.writeFrame(out, message(PAGE, request, ++page, next < total, rows));
            } else if (kind == CANCEL) {
                Pack.writeFrame(out, message(CANCELLED, request, false));
            } else {
                Pack.writeFrame(out, message(DONE, request, null));
            }
        }
    }
}
