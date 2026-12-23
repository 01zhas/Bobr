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
import java.io.IOException;
import java.math.BigDecimal;
import java.math.BigInteger;
import java.nio.file.Files;
import java.nio.file.Path;
import java.time.LocalDate;
import java.time.LocalDateTime;
import java.time.LocalTime;
import java.time.OffsetDateTime;
import java.time.OffsetTime;
import java.time.ZoneId;
import java.time.ZoneOffset;
import java.time.ZonedDateTime;
import java.util.Arrays;
import java.util.HexFormat;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.UUID;

import static org.jkiss.bobr.jdbc.protocol.Protocol.*;

/**
 * Keeps corpus.tsv, the frames which both languages read. Without arguments but the file it checks
 * that Java writes and reads exactly these bytes, with "write" it records them.
 */
public class CorpusTest {

    @NotNull
    private static Map<String, Object> corpus() {
        Map<String, Object> corpus = new LinkedHashMap<>();
        corpus.put("hello", message(HELLO, VERSION, List.of()));
        corpus.put("connect", message(CONNECT, 1, "org.test.Driver", List.of("/drivers/a.jar"), "jdbc:test:db",
            List.of(List.of("user", "bench"), List.of("password", "synthetic")), false));
        corpus.put("metadata", message(METADATA, 6, 7, 2, null, "public", "t", 200, 1_048_576));
        corpus.put("driver-info", message(DRIVER_INFO, 7, "org.test.Driver", List.of("/drivers/a.jar"), "jdbc:test:db"));
        corpus.put("execute", message(EXECUTE, 2, 7, "select 1", 200, 1_048_576, false));
        corpus.put("fetch", message(FETCH, 2, 200, 1_048_576));
        corpus.put("cancel", message(CANCEL, 2));
        corpus.put("close", message(CLOSE, 2));
        corpus.put("commit", message(COMMIT, 3, 7));
        corpus.put("rollback", message(ROLLBACK, 4, 7));
        corpus.put("disconnect", message(DISCONNECT, 5, 7));
        corpus.put("auto-commit", message(AUTO_COMMIT, 8, 7, true));
        corpus.put("warnings", message(WARNINGS, 2, List.of("notice", "предупреждение")));
        corpus.put("connected", message(CONNECTED, 1, 7));
        corpus.put("columns", message(COLUMNS, 2, List.of(
            List.of("id", 4, "int4", 10, 0),
            List.of("сумма", 2, "numeric", 1000, -2))));
        corpus.put("nulls", page(Values.encode(null), Values.encode(""), Values.encode(new byte[0]), Values.encode(new Object[0])));
        corpus.put("integers", page(Values.encode(true), Values.encode(0), Values.encode(127), Values.encode(128), Values.encode(255),
            Values.encode(256), Values.encode(65_536),
            Values.encode(4_294_967_296L), Values.encode(-32), Values.encode(-33), Values.encode(-129), Values.encode(-32_769),
            Values.encode(Long.MIN_VALUE), Values.encode(Long.MAX_VALUE),
            Values.encode(new BigInteger("18446744073709551616"))));
        corpus.put("decimals", page(Values.encode(new BigDecimal("12345678901234567890123456789012345678.90")),
            Values.encode(new BigDecimal("1.00")), Values.encode(new BigDecimal("-1E+3")), Values.encode(new BigDecimal("1E-20"))));
        corpus.put("floats", page(Values.encode(-0.0f), Values.encode(Float.NaN), Values.encode(1.0e23),
            Values.encode(Double.NEGATIVE_INFINITY)));
        corpus.put("text", page(Values.encode("Ünï\u0000 😀"), Values.encode("x".repeat(40)), Values.encode("y".repeat(300)),
            Values.encode(new byte[] {0, -1}), Values.encode(UUID.fromString("00112233-4455-6677-8899-aabbccddeeff"))));
        corpus.put("times", page(Values.encode(LocalDate.of(-44, 3, 15)), Values.encode(LocalTime.of(23, 59, 59, 999_999_999)),
            Values.encode(OffsetTime.of(1, 2, 3, 4000, ZoneOffset.ofHoursMinutes(-9, -30))),
            Values.encode(LocalDateTime.of(2026, 12, 22, 14, 5, 6, 7000)),
            Values.encode(OffsetDateTime.of(2026, 1, 1, 0, 0, 0, 0, ZoneOffset.ofHours(5))),
            // the second 02:30 of the night when the clocks go back
            Values.encode(ZonedDateTime.of(2026, 10, 25, 2, 30, 0, 0, ZoneId.of("Europe/Berlin")).withLaterOffsetAtOverlap())));
        corpus.put("nested", page(Values.encode(new Object[] {null, 1, new Object[] {"a"}}),
            Values.encode(new Values.Struct("point", new String[] {"x", "y"}, new Object[] {1.5, null})),
            Values.encode(new Values.Opaque("postgresql", "tsvector", "'a':1")),
            Values.encode(new Values.Opaque("postgresql", "internal", null))));
        corpus.put("lobs", page(Values.encode(new Values.Lob(1, 1_000_000L, "beginning")),
            Values.encode(new Values.Lob(2, null, new byte[] {1, 2}))));
        corpus.put("page-last", message(PAGE, 2, 2, false, List.of()));
        corpus.put("done", message(DONE, 3, null));
        corpus.put("done-updated", message(DONE, 2, 1000));
        corpus.put("cancelled", message(CANCELLED, 2, true));
        corpus.put("failed", message(FAILED, 2, 1, 1, "42601", 0, "syntax error", 8));
        corpus.put("failed-lost", message(FAILED, 2, 2, 2, null, -1, "connection lost", null));
        return corpus;
    }

    @NotNull
    private static Object page(@NotNull Object... cells) {
        return message(PAGE, 2, 1, true, List.of(Arrays.asList(cells)));
    }

    public static void main(@NotNull String[] args) throws IOException {
        Path file = Path.of(args[0]);
        HexFormat hex = HexFormat.of();
        StringBuilder recorded = new StringBuilder();
        for (Map.Entry<String, Object> entry : corpus().entrySet()) {
            recorded.append(entry.getKey()).append('\t').append(hex.formatHex(Pack.encode(entry.getValue()))).append('\n');
        }
        if (args.length > 1) {
            Files.writeString(file, recorded);
            return;
        }
        check(recorded.toString().equals(Files.readString(file)), "Java writes other bytes than the corpus");
        for (String line : Files.readAllLines(file)) {
            byte[] bytes = hex.parseHex(line.substring(line.indexOf('\t') + 1));
            check(Arrays.equals(bytes, Pack.encode(Pack.decode(bytes))), "Java reads another value: " + line.split("\t")[0]);
            for (int length = 0; length < bytes.length; length++) {
                rejected(Arrays.copyOf(bytes, length));
            }
            rejected(Arrays.copyOf(bytes, bytes.length + 1));
        }
        // a length which is not there takes no memory
        rejected(hex.parseHex("ddffffffff"));
        rejected(hex.parseHex("dbffffffff"));
        rejected(hex.parseHex("80"));
        rejected(hex.parseHex("91".repeat(100) + "c0"));
        try {
            Values.encode("\ud800");
            throw new AssertionError("A lone surrogate was sent");
        } catch (IllegalArgumentException expected) {
            // the worker sends such text as opaque
        }
        System.out.println("Java corpus: OK");
    }

    private static void rejected(@NotNull byte[] bytes) {
        try {
            Pack.decode(bytes);
        } catch (IOException e) {
            return;
        }
        throw new AssertionError("A broken frame was accepted: " + HexFormat.of().formatHex(bytes));
    }

    private static void check(boolean condition, @NotNull String message) {
        if (!condition) {
            throw new AssertionError(message);
        }
    }
}
