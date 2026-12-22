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
import org.jkiss.dbeaver.ui.controls.findandreplace.SearchQuickFilterInfo;

import java.lang.foreign.Arena;
import java.lang.foreign.FunctionDescriptor;
import java.lang.foreign.Linker;
import java.lang.foreign.MemorySegment;
import java.lang.foreign.SymbolLookup;
import java.lang.foreign.ValueLayout;
import java.lang.invoke.MethodHandle;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.List;

/**
 * Quick filter of the plain text modes through Rust: texts of loaded values go in blocks, indexes of matching rows come back.
 */
final class RustQuickFilter {

    static final int MAX_CHARS = 131_072;
    static final int MAX_CELLS = 32_768;

    private static final MethodHandle SEARCH = Linker.nativeLinker().downcallHandle(
        SymbolLookup.libraryLookup(Path.of(System.getProperty("stand.library")).toAbsolutePath(), Arena.global())
            .findOrThrow("quick_filter_block"),
        FunctionDescriptor.of(
            ValueLayout.JAVA_LONG,
            ValueLayout.ADDRESS, ValueLayout.JAVA_LONG,
            ValueLayout.ADDRESS, ValueLayout.JAVA_LONG,
            ValueLayout.ADDRESS, ValueLayout.JAVA_LONG,
            ValueLayout.ADDRESS, ValueLayout.JAVA_LONG,
            ValueLayout.ADDRESS, ValueLayout.JAVA_INT),
        Linker.Option.critical(true));

    private final List<ResultSetRow> rows;
    // Checks the values that do not fit a block
    private final SearchQuickFilterInfo info;
    private final boolean caseSensitive;
    private final char[] needle;
    private final char[] chars = new char[MAX_CHARS];
    private final int[] cellEnds = new int[MAX_CELLS];
    private final int[] rowEnds = new int[MAX_CELLS];
    private final int[] found = new int[MAX_CELLS];
    private final List<ResultSetRow> result = new ArrayList<>();
    private int length;
    private int cells;
    private int blockRows;
    // Index of the first row of the block
    private int firstRow;
    // Index of the last row in the result
    private int lastFound = -1;

    private RustQuickFilter(@NotNull List<ResultSetRow> rows, @NotNull String text, boolean caseSensitive) {
        this.rows = rows;
        this.info = new SearchQuickFilterInfo(text, caseSensitive, false, false);
        this.caseSensitive = caseSensitive;
        this.needle = text.toCharArray();
    }

    /**
     * False means that the whole filter must be done by Java.
     */
    static boolean supports(@NotNull String text, boolean useRegex, boolean wholeWord) {
        return !useRegex && !wholeWord && !text.isEmpty()
            && text.codePoints().noneMatch(c -> c >= Character.MIN_SURROGATE && c <= Character.MAX_SURROGATE);
    }

    @NotNull
    static List<ResultSetRow> filter(@NotNull List<ResultSetRow> rows, @NotNull String text, boolean caseSensitive) {
        RustQuickFilter filter = new RustQuickFilter(rows, text, caseSensitive);
        for (int i = 0; i < rows.size(); i++) {
            filter.add(i, rows.get(i).getValues());
        }
        filter.search();
        return filter.result;
    }

    private void add(int row, @NotNull Object[] values) {
        for (Object value : values) {
            String cell = value == null ? "" : value.toString();
            if (cell.isEmpty()) {
                continue;
            }
            if (length + cell.length() > MAX_CHARS || cells == MAX_CELLS) {
                // The row continues in the next block
                rowEnds[blockRows++] = cells;
                search();
                firstRow = row;
                if (lastFound != row && cell.length() > MAX_CHARS && info.stringMatch(cell)) {
                    keep(row);
                }
                if (lastFound == row) {
                    break;
                }
                if (cell.length() > MAX_CHARS) {
                    continue;
                }
            }
            cell.getChars(0, cell.length(), chars, length);
            length += cell.length();
            cellEnds[cells++] = length;
        }
        rowEnds[blockRows++] = cells;
        if (blockRows == MAX_CELLS) {
            search();
            firstRow = row + 1;
        }
    }

    private void search() {
        long count;
        try {
            // asSlice checks the lengths before any address reaches the native code
            count = (long) SEARCH.invokeExact(
                MemorySegment.ofArray(needle), (long) needle.length,
                MemorySegment.ofArray(chars).asSlice(0, (long) length * Character.BYTES), (long) length,
                MemorySegment.ofArray(cellEnds).asSlice(0, (long) cells * Integer.BYTES), (long) cells,
                MemorySegment.ofArray(rowEnds).asSlice(0, (long) blockRows * Integer.BYTES), (long) blockRows,
                MemorySegment.ofArray(found), caseSensitive ? 0 : 1);
        } catch (Throwable e) {
            throw new IllegalStateException("Unexpected error in the Rust quick filter", e);
        }
        if (count < 0 || count > blockRows) {
            throw new IllegalStateException("Rust quick filter failed with code " + count);
        }
        for (int i = 0; i < count; i++) {
            keep(firstRow + found[i]);
        }
        length = 0;
        cells = 0;
        blockRows = 0;
    }

    private void keep(int row) {
        // Two blocks may have parts of one row
        if (row != lastFound) {
            result.add(rows.get(row));
            lastFound = row;
        }
    }
}
