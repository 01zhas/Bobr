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
package org.jkiss.dbeaver.tools.transfer.stream.exporter;

import org.jkiss.code.NotNull;

/**
 * Collects cells of CSV rows and encodes all of them with one Rust call.
 * Holds at most {@link #MAX_CHARS} characters and {@link #MAX_CELLS} cells, so a block may end inside of a row.
 */
final class CsvBlock {

    static final byte FORCE_QUOTES = 1;
    static final byte CHECK_FORMULA = 2;
    static final byte NO_VALUE = 4;
    static final byte ROW_END = 8;

    static final int MAX_CHARS = 128 * 1024;
    static final int MAX_CELLS = 32 * 1024;
    /**
     * Keeps the output buffer small: its size is multiplied by the length of the line break replacement.
     */
    private static final int MAX_SETTING_LENGTH = 16;

    private final char[] chars = new char[MAX_CHARS];
    private final int[] ends = new int[MAX_CELLS];
    private final byte[] flags = new byte[MAX_CELLS];
    private final char[] settings;
    private final int[] settingEnds;
    private final int maxOutputPerChar;
    private final int maxOutputPerCell;

    private char[] output = new char[0];
    private int length;
    private int cells;
    // The last cell has no delimiter yet
    private boolean open;

    CsvBlock(@NotNull String quote, @NotNull String delimiter, @NotNull String rowDelimiter, @NotNull String lineBreak) {
        settings = (quote + delimiter + rowDelimiter + lineBreak).toCharArray();
        int delimiterEnd = quote.length() + delimiter.length();
        int rowDelimiterEnd = delimiterEnd + rowDelimiter.length();
        settingEnds = new int[]{quote.length(), delimiterEnd, rowDelimiterEnd, settings.length};
        // The same as max_len in rust/crates/bobr-core/src/csv.rs: any character may be a quote that is doubled
        maxOutputPerChar = 2 * Math.max(lineBreak.length(), 1);
        maxOutputPerCell = 2 * quote.length() + Math.max(delimiter.length(), rowDelimiter.length()) + 2;
    }

    /**
     * Tells if blocks can be used with these settings.
     */
    static boolean accepts(
        @NotNull String quote,
        @NotNull String delimiter,
        @NotNull String rowDelimiter,
        @NotNull String lineBreak
    ) {
        return quote.length() <= MAX_SETTING_LENGTH
            && delimiter.length() <= MAX_SETTING_LENGTH
            && rowDelimiter.length() <= MAX_SETTING_LENGTH
            && lineBreak.length() <= MAX_SETTING_LENGTH
            // Java reads the replacement as a template of Matcher.replaceAll
            && lineBreak.indexOf('$') == -1 && lineBreak.indexOf('\\') == -1;
    }

    boolean isEmpty() {
        return cells == 0;
    }

    /**
     * Tells if a cell with a text of this length can be added.
     */
    boolean hasSpace(int textLength) {
        return cells < MAX_CELLS && textLength <= MAX_CHARS - length;
    }

    void addCell(@NotNull String text, boolean forceQuotes, boolean checkFormula) {
        text.getChars(0, text.length(), chars, length);
        length += text.length();
        addCell((forceQuotes ? FORCE_QUOTES : 0) | (checkFormula ? CHECK_FORMULA : 0));
    }

    /**
     * Adds a delimiter after the last cell, or after nothing when no cell was added since the previous delimiter.
     *
     * @return false if there is no space and the block did not change
     */
    boolean endCell(boolean rowEnd) {
        if (!open) {
            if (!hasSpace(0)) {
                return false;
            }
            addCell(NO_VALUE);
        }
        if (rowEnd) {
            flags[cells - 1] |= ROW_END;
        }
        open = false;
        return true;
    }

    private void addCell(int cellFlags) {
        ends[cells] = length;
        flags[cells] = (byte) cellFlags;
        cells++;
        open = true;
    }

    int getCellCount() {
        return cells;
    }

    boolean hasFlag(int cell, byte flag) {
        return (flags[cell] & flag) != 0;
    }

    @NotNull
    String getText(int cell) {
        int start = cell == 0 ? 0 : ends[cell - 1];
        return new String(chars, start, ends[cell] - start);
    }

    /**
     * Encodes all cells into {@link #getEncoded()} and returns the length of the result.
     */
    int encode() {
        // Can't overflow: the length of each setting is limited
        int maxLength = length * maxOutputPerChar + cells * maxOutputPerCell;
        if (output.length < maxLength) {
            output = new char[maxLength];
        }
        return RustCsvEncoder.encode(chars, length, ends, flags, cells, settings, settingEnds, output);
    }

    @NotNull
    char[] getEncoded() {
        return output;
    }

    void clear() {
        length = 0;
        cells = 0;
        open = false;
    }
}
