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

import java.lang.foreign.Arena;
import java.lang.foreign.FunctionDescriptor;
import java.lang.foreign.Linker;
import java.lang.foreign.MemorySegment;
import java.lang.foreign.SymbolLookup;
import java.lang.foreign.ValueLayout;
import java.lang.invoke.MethodHandle;
import java.lang.management.ManagementFactory;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.List;
import java.util.Locale;
import java.util.Random;

/**
 * Checks and measures ordering by integer columns on a real ResultSetModel, see README.md.
 */
public class LocalOrderBench {

    private static final MethodHandle ORDER = Linker.nativeLinker().downcallHandle(
        SymbolLookup.libraryLookup(Path.of(System.getProperty("stand.library")).toAbsolutePath(), Arena.global())
            .findOrThrow("order_rows"),
        FunctionDescriptor.of(
            ValueLayout.JAVA_INT,
            ValueLayout.ADDRESS, ValueLayout.ADDRESS, ValueLayout.ADDRESS, ValueLayout.JAVA_LONG, ValueLayout.JAVA_LONG,
            ValueLayout.ADDRESS),
        Linker.Option.critical(true));

    private static final com.sun.management.ThreadMXBean THREADS =
        (com.sun.management.ThreadMXBean) ManagementFactory.getThreadMXBean();

    /**
     * Arguments: "check" and the number of tables, or variant, rows, ordering columns and repeats.
     */
    public static void main(String[] args) throws Exception {
        if (args[0].equals("check")) {
            check(Integer.parseInt(args[1]));
        } else {
            bench(args[0], Integer.parseInt(args[1]), Integer.parseInt(args[2]), Integer.parseInt(args[3]));
        }
    }

    private static void check(int tables) {
        Random random = new Random(1);
        for (int table = 0; table < tables; table++) {
            int keys = 1 + random.nextInt(2);
            List<Object[]> data = data(table % 50 == 0 ? 20_000 : random.nextInt(30), keys, table);
            ResultSetModel model = RecordLocalOrder.load(keys, data);
            boolean[] descending = new boolean[keys];
            for (int key = 0; key < keys; key++) {
                descending[key] = random.nextBoolean();
                RecordLocalOrder.order(model, key, key + 1, descending[key]);
            }
            List<ResultSetRow> expected = new ArrayList<>(model.getAllRows());
            order(expected, descending);
            model.resetOrdering(model.getAttributes()[0]);
            for (int i = 0; i < expected.size(); i++) {
                if (expected.get(i) != model.getAllRows().get(i)) {
                    throw new AssertionError("table " + table + ": different row at " + i);
                }
            }
        }
        System.out.println("OK: " + tables + " tables");
    }

    /**
     * Prints tab separated: variant, rows, keys, allocated bytes, milliseconds of each repeat. The last line is the memory peak.
     * Every repeat orders the rows from their original order.
     */
    private static void bench(@NotNull String variant, int rows, int keys, int repeats) throws Exception {
        ResultSetModel model = RecordLocalOrder.load(keys, data(rows, keys, 42));
        List<ResultSetRow> original = new ArrayList<>(model.getAllRows());
        boolean[] descending = new boolean[keys];
        for (int key = 0; key < keys; key++) {
            RecordLocalOrder.order(model, key, key + 1, false);
        }
        System.gc();
        System.out.println("loaded\t" + variant + "\t" + rows + "\t" + keys + "\t" + status("VmRSS"));
        int warmup = rows >= 100_000 ? 8 : rows >= 10_000 ? 50 : 400;
        StringBuilder times = new StringBuilder();
        long bytes = 0;
        for (int i = -warmup; i < repeats; i++) {
            // The model holds the list that it gives out, so this restores the original order
            List<ResultSetRow> all = model.getAllRows();
            for (int row = 0; row < rows; row++) {
                all.set(row, original.get(row));
            }
            long allocated = THREADS.getCurrentThreadAllocatedBytes();
            long start = System.nanoTime();
            switch (variant) {
                case "java" -> model.resetOrdering(model.getAttributes()[0]);
                case "rust" -> {
                    order(all, descending);
                    for (int row = 0; row < rows; row++) {
                        all.get(row).setVisualNumber(row);
                    }
                }
                case "keys" -> keys(all, keys);
                case "numbers" -> {
                    for (int row = 0; row < rows; row++) {
                        all.get(row).setVisualNumber(row);
                    }
                }
                default -> throw new IllegalArgumentException(variant);
            }
            long time = System.nanoTime() - start;
            bytes = THREADS.getCurrentThreadAllocatedBytes() - allocated;
            if (i >= 0) {
                times.append('\t').append(String.format(Locale.ROOT, "%.4f", time / 1e6));
            }
        }
        System.out.println(String.join("\t", variant, "" + rows, "" + keys, "" + bytes) + times);
        System.out.println("peak\t" + variant + "\t" + rows + "\t" + keys + "\t" + status("VmHWM"));
    }

    private record Keys(@NotNull long[] values, @NotNull byte[] nulls) {
    }

    @NotNull
    private static Keys keys(@NotNull List<ResultSetRow> rows, int keys) {
        int size = rows.size();
        long[] values = new long[size * keys];
        byte[] nulls = new byte[size * keys];
        for (int key = 0; key < keys; key++) {
            for (int row = 0; row < size; row++) {
                Object value = rows.get(row).getValues()[key];
                if (value == null) {
                    nulls[key * size + row] = 1;
                } else {
                    values[key * size + row] = ((Number) value).longValue();
                }
            }
        }
        return new Keys(values, nulls);
    }

    /**
     * Orders rows that are in their original order. The priority of a column is its number.
     */
    private static void order(@NotNull List<ResultSetRow> rows, @NotNull boolean[] descending) {
        Keys keys = keys(rows, descending.length);
        byte[] directions = new byte[descending.length];
        for (int key = 0; key < descending.length; key++) {
            directions[key] = (byte) (descending[key] ? 1 : 0);
        }
        int[] order = new int[rows.size()];
        int result;
        try {
            result = (int) ORDER.invokeExact(
                MemorySegment.ofArray(keys.values()), MemorySegment.ofArray(keys.nulls()), MemorySegment.ofArray(directions),
                (long) directions.length, (long) order.length, MemorySegment.ofArray(order));
        } catch (Throwable e) {
            throw new IllegalStateException("Unexpected error in the Rust ordering", e);
        }
        if (result != 0 || Arrays.stream(order).anyMatch(row -> row < 0 || row >= order.length)) {
            throw new IllegalStateException("Rust ordering failed with code " + result);
        }
        ResultSetRow[] source = rows.toArray(ResultSetRow[]::new);
        for (int i = 0; i < order.length; i++) {
            rows.set(i, source[order[i]]);
        }
    }

    @NotNull
    private static List<Object[]> data(int rows, int keys, long seed) {
        Random random = new Random(seed);
        List<Object[]> data = new ArrayList<>(rows);
        for (int row = 0; row < rows; row++) {
            Object[] values = new Object[keys];
            for (int key = 0; key < keys; key++) {
                // The first of two keys has many equal values, so the second one decides
                int range = keys > 1 && key == 0 ? 100 : 2_000_000;
                values[key] = random.nextInt(20) == 0 ? null : (long) random.nextInt(range) - range / 2;
            }
            data.add(values);
        }
        return data;
    }

    @NotNull
    private static String status(@NotNull String key) throws Exception {
        return Files.readAllLines(Path.of("/proc/self/status")).stream()
            .filter(line -> line.startsWith(key + ":")).findFirst().orElseThrow().replaceAll("\\D", "");
    }
}
