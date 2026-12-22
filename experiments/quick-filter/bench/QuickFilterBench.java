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
package org.jkiss.dbeaver.ui.controls.resultset;

import org.jkiss.code.NotNull;
import org.jkiss.dbeaver.model.DBPDataKind;
import org.jkiss.dbeaver.model.DBPDataSource;
import org.jkiss.dbeaver.model.data.DBDAttributeBinding;
import org.jkiss.dbeaver.model.data.DBDAttributeBindingMeta;
import org.jkiss.dbeaver.model.exec.DBCResultSet;
import org.jkiss.dbeaver.model.exec.DBCSession;
import org.jkiss.dbeaver.model.impl.data.DefaultValueHandler;
import org.jkiss.dbeaver.model.impl.local.LocalResultSetColumn;
import org.jkiss.dbeaver.model.runtime.VoidProgressMonitor;
import org.jkiss.dbeaver.ui.controls.findandreplace.SearchQuickFilterInfo;

import java.lang.management.ManagementFactory;
import java.lang.reflect.Proxy;
import java.math.BigDecimal;
import java.nio.file.Files;
import java.nio.file.Path;
import java.sql.Timestamp;
import java.util.ArrayList;
import java.util.List;
import java.util.Locale;
import java.util.Random;

/**
 * Checks and measures the plain text quick filter of loaded rows on a real ResultSetModel, see README.md.
 * The model is not changed by the Rust variant: its result is compared with the rows that the model shows.
 */
public class QuickFilterBench {

    private static final String[] WORDS = {
        "Almaty", "ASTANA", "astana", "almaty", "Shymkent", "Алматы", "алматы", "Караганда", "Taraz", "aktau"};
    private static final String[] PARTS = {
        "a", "a", "b", "ab", "A", "1", ".", "\\E", "\u0430", "\u0451", "\ud83d\ude00", "\ud83d", "\ude00", "\n", "some longer text",
        "\u0410", "\u0401", "\u00df", "\u1e9e", "\u0130", "i", "\ud801\udc00", "\ud801\udc28"};
    private static final DBPDataSource SOURCE = (DBPDataSource) stub(DBPDataSource.class);

    private static final com.sun.management.ThreadMXBean THREADS =
        (com.sun.management.ThreadMXBean) ManagementFactory.getThreadMXBean();

    public static void main(String[] args) throws Exception {
        if (args[0].equals("check")) {
            check(Integer.parseInt(args[1]));
        } else {
            bench(args[0], Integer.parseInt(args[1]), args[2].equals("wide") ? 40 : 5, Integer.parseInt(args[3]));
        }
    }

    private static void check(int tables) {
        Random random = new Random(1);
        int kept = 0;
        for (int i = 0; i < tables; i++) {
            int columns = 1 + random.nextInt(5);
            List<Object[]> data = new ArrayList<>();
            // Every 50th table needs several blocks, because of many cells or of long values
            int rows = i % 50 == 0 ? 20_000 : random.nextInt(20);
            int longText = i % 50 == 25 ? RustQuickFilter.MAX_CHARS : 0;
            for (int row = 0; row < rows; row++) {
                Object[] values = new Object[columns];
                for (int cell = 0; cell < columns; cell++) {
                    values[cell] = switch (random.nextInt(8)) {
                        case 0 -> null;
                        case 1 -> random.nextInt(200);
                        case 2 -> longText == 0 ? "" : "x".repeat(longText - 3 + random.nextInt(6)) + text(random, 4);
                        default -> text(random, 6);
                    };
                }
                data.add(values);
            }
            String needle = PARTS[random.nextInt(PARTS.length)] + text(random, 2);
            boolean caseSensitive = i % 2 == 0;
            if (!RustQuickFilter.supports(needle, false, false)) {
                continue;
            }
            ResultSetModel model = load(columns, data);
            List<ResultSetRow> all = model.getAllRows();
            List<ResultSetRow> found = RustQuickFilter.filter(all, needle, caseSensitive);
            model.setQuickFilter(new SearchQuickFilterInfo(needle, caseSensitive, false, false));
            expectSame(model.getAllRows(), found, "table " + i);
            kept += found.size();
        }
        expect(!RustQuickFilter.supports("a", true, false), "regular expression");
        expect(!RustQuickFilter.supports("a", false, true), "whole word");
        expect(!RustQuickFilter.supports("", false, false), "empty text");
        expect(!RustQuickFilter.supports("a\ud83d", false, false), "half of a pair");
        expect(kept > tables, "too few matches: " + kept);

        // The snapshot belongs to the rows that were loaded, a new result makes it obsolete
        ResultSetModel model = load(1, List.of(new Object[]{"a"}, new Object[]{"b"}));
        List<ResultSetRow> snapshot = new ArrayList<>(model.getAllRows());
        expect(isCurrent(model, snapshot), "the snapshot is current");
        model.appendData(new VoidProgressMonitor(), List.<Object[]>of(new Object[]{"a"}), false);
        expect(!isCurrent(model, snapshot), "appended rows make the snapshot obsolete");
        snapshot = new ArrayList<>(model.getAllRows());
        model.appendData(new VoidProgressMonitor(), List.of(new Object[]{"a"}, new Object[]{"b"}, new Object[]{"a"}), true);
        expect(!isCurrent(model, snapshot), "a new result makes the snapshot obsolete");
        System.out.println("OK: " + tables + " tables, " + kept + " kept rows");
    }

    private static boolean isCurrent(@NotNull ResultSetModel model, @NotNull List<ResultSetRow> snapshot) {
        List<ResultSetRow> rows = model.getAllRows();
        if (rows.size() != snapshot.size()) {
            return false;
        }
        for (int i = 0; i < rows.size(); i++) {
            if (rows.get(i) != snapshot.get(i)) {
                return false;
            }
        }
        return true;
    }

    /**
     * Prints tab separated: variant, rows, columns, query, allocated bytes, milliseconds of each repeat. The last line is the memory peak.
     */
    private static void bench(@NotNull String variant, int rows, int columns, int repeats) throws Exception {
        ResultSetModel model = load(columns, data(rows, columns));
        System.gc();
        System.out.println("loaded\t" + variant + "\t" + rows + "\t" + columns + "\t" + status("VmRSS"));
        // Variants that end with "-i" ignore case, the searched text is then typed in the other case
        boolean caseSensitive = !variant.endsWith("-i");
        String[][] queries = caseSensitive
            ? new String[][]{{"none", "zzqqzz"}, {"rare", "needle"}, {"first", "K"}, {"last", "tail"}}
            : new String[][]{{"none", "ZZQQZZ"}, {"rare", "NEEDLE"}, {"first", "k"}, {"last", "TAIL"}, {"cyrillic", "КАРАГАНДА"}};
        for (String[] query : queries) {
            SearchQuickFilterInfo info = new SearchQuickFilterInfo(query[1], caseSensitive, false, false);
            model.setQuickFilter(null);
            List<ResultSetRow> all = model.getAllRows();
            int warmup = rows >= 100_000 ? 8 : rows >= 10_000 ? 50 : 400;
            StringBuilder times = new StringBuilder();
            long bytes = 0;
            int found = 0;
            for (int i = -warmup; i < repeats; i++) {
                long allocated = THREADS.getCurrentThreadAllocatedBytes();
                long start = System.nanoTime();
                found = switch (variant) {
                    case "java", "java-i" -> {
                        model.setQuickFilter(info);
                        yield model.getRowCount();
                    }
                    case "contains" -> show(contains(all, query[1]));
                    case "contains-i" -> show(containsIgnoringCase(all, query[1]));
                    case "rust", "rust-i" -> show(RustQuickFilter.filter(all, query[1], caseSensitive));
                    case "prepare" -> prepare(all);
                    default -> throw new IllegalArgumentException(variant);
                };
                long time = System.nanoTime() - start;
                bytes = THREADS.getCurrentThreadAllocatedBytes() - allocated;
                if (i >= 0) {
                    times.append('\t').append(String.format(Locale.ROOT, "%.4f", time / 1e6));
                }
            }
            System.out.println(String.join("\t", variant, "" + rows, "" + columns, query[0], "" + found, "" + bytes) + times);
        }
        System.out.println("peak\t" + variant + "\t" + rows + "\t" + columns + "\t" + status("VmHWM"));
    }

    /**
     * What ResultSetModel does with the found rows.
     */
    private static int show(@NotNull List<ResultSetRow> rows) {
        for (int i = 0; i < rows.size(); i++) {
            rows.get(i).setVisualNumber(i);
        }
        return rows.size();
    }

    /**
     * The same search in Java without regular expressions.
     */
    @NotNull
    private static List<ResultSetRow> contains(@NotNull List<ResultSetRow> rows, @NotNull String text) {
        List<ResultSetRow> result = new ArrayList<>();
        for (ResultSetRow row : rows) {
            for (Object value : row.getValues()) {
                if (value != null && value.toString().contains(text)) {
                    result.add(row);
                    break;
                }
            }
        }
        return result;
    }

    /**
     * A search without regard to case and without regular expressions. It is for comparison only: for a few code points
     * outside of the data of this stand it differs from the filter.
     */
    @NotNull
    private static List<ResultSetRow> containsIgnoringCase(@NotNull List<ResultSetRow> rows, @NotNull String text) {
        List<ResultSetRow> result = new ArrayList<>();
        for (ResultSetRow row : rows) {
            values:
            for (Object value : row.getValues()) {
                if (value != null) {
                    String string = value.toString();
                    for (int i = 0; i <= string.length() - text.length(); i++) {
                        if (string.regionMatches(true, i, text, 0, text.length())) {
                            result.add(row);
                            break values;
                        }
                    }
                }
            }
        }
        return result;
    }

    /**
     * Only the work that stays in Java: texts of values.
     */
    private static int prepare(@NotNull List<ResultSetRow> rows) {
        int length = 0;
        for (ResultSetRow row : rows) {
            for (Object value : row.getValues()) {
                length += value == null ? 0 : value.toString().length();
            }
        }
        return length;
    }

    @NotNull
    private static String status(@NotNull String key) throws Exception {
        return Files.readAllLines(Path.of("/proc/self/status")).stream()
            .filter(line -> line.startsWith(key + ":")).findFirst().orElseThrow().replaceAll("\\D", "");
    }

    @NotNull
    private static List<Object[]> data(int rows, int columns) {
        List<Object[]> data = new ArrayList<>(rows);
        for (int row = 0; row < rows; row++) {
            // A row depends on its number only
            Random random = new Random(42_000_126L + row);
            Object[] values = new Object[columns];
            for (int cell = 0; cell < columns; cell++) {
                if (random.nextInt(20) > 0) {
                    values[cell] = switch (cell % 4) {
                        case 1 -> WORDS[random.nextInt(WORDS.length)] + " " + random.nextInt(500);
                        case 2 -> BigDecimal.valueOf(random.nextInt(2_000_000) - 1_000_000, random.nextInt(3));
                        case 3 -> new Timestamp(1_700_000_000_000L + random.nextInt(100_000_000) * 100L);
                        default -> "text " + random.nextInt(100_000);
                    };
                }
            }
            values[0] = String.format("K%08d", random.nextInt(100_000_000));
            if (row % 1000 == 500) {
                values[1] = "needle " + row;
            }
            values[columns - 1] = "tail " + Integer.toHexString(random.nextInt());
            data.add(values);
        }
        return data;
    }

    @NotNull
    private static ResultSetModel load(int columns, @NotNull List<Object[]> data) {
        DBDAttributeBinding[] bindings = new DBDAttributeBinding[columns];
        DBCSession session = (DBCSession) stub(DBCSession.class);
        DBCResultSet resultSet = (DBCResultSet) stub(DBCResultSet.class);
        for (int i = 0; i < columns; i++) {
            bindings[i] = new DBDAttributeBindingMeta(
                null, session, new LocalResultSetColumn(resultSet, i, "c" + i, DBPDataKind.STRING)
            ) {
                @Override
                public DBPDataSource getDataSource() {
                    return SOURCE;
                }
            };
            bindings[i].setTransformHandler(DefaultValueHandler.INSTANCE);
        }
        ResultSetModel model = new ResultSetModel();
        model.setMetaData(resultSet, bindings);
        model.setData(new VoidProgressMonitor(), data);
        return model;
    }

    // Used only while rows are loaded, the filter does not call it
    @NotNull
    private static Object stub(@NotNull Class<?> type) {
        return Proxy.newProxyInstance(QuickFilterBench.class.getClassLoader(), new Class<?>[]{type}, (proxy, method, arguments) -> {
            Class<?> result = method.getReturnType();
            return switch (method.getName()) {
                case "equals" -> proxy == arguments[0];
                case "hashCode" -> System.identityHashCode(proxy);
                case "getDataSource", "getParentObject" -> null;
                default -> result == boolean.class ? (Object) false
                    : result == int.class ? (Object) 0
                    : result == long.class ? (Object) 0L
                    : result == String.class ? "stub"
                    : result.isInterface() && result.getName().startsWith("org.jkiss") ? stub(result) : null;
            };
        });
    }

    @NotNull
    private static String text(@NotNull Random random, int maxParts) {
        StringBuilder text = new StringBuilder();
        for (int parts = random.nextInt(maxParts); parts > 0; parts--) {
            text.append(PARTS[random.nextInt(PARTS.length)]);
        }
        return text.toString();
    }

    private static void expectSame(@NotNull List<ResultSetRow> expected, @NotNull List<ResultSetRow> actual, @NotNull String what) {
        expect(expected.size() == actual.size(), what + ": " + expected.size() + " rows in Java, " + actual.size() + " in Rust");
        for (int i = 0; i < expected.size(); i++) {
            expect(expected.get(i) == actual.get(i), what + ": different row at " + i);
        }
    }

    private static void expect(boolean condition, @NotNull String what) {
        if (!condition) {
            throw new AssertionError(what);
        }
    }
}
