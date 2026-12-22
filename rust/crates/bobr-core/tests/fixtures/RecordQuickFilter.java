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

import org.jkiss.dbeaver.ui.controls.findandreplace.SearchQuickFilterInfo;

import java.io.PrintStream;
import java.lang.reflect.Method;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.List;
import java.util.Random;
import java.util.TreeSet;

/**
 * Records which rows the quick filter of ResultSetModel keeps. Prints lines of tab separated fields: searched text,
 * indexes of kept rows, then rows. Cells of a row are separated with U+001F, NULL is left out.
 * Arguments: number of tables, seed, and "ignore-case" for the search without regard to case.
 * <p>
 * "case-pairs" records for every code point that has another case which of those code points the filter finds.
 * "fold-table" prints the Rust table of folded code points. See rust/README.md.
 */
public class RecordQuickFilter {
    private static final String[] PARTS = {
        "a", "a", "b", "ab", "A", "1", " ", ".", "\\", "\\E", "\\Q", "*", "\t", "\n", "\r", "null", "\u0430", "\u0410", "\u0451", "\u0435\u0308",
        "\ud83d\ude00", "\ud83d\ude01", "\u0000", "\uffff", "long text without a match in it ",
    };

    /** Code points whose case rules differ between Java, Unicode and Rust. */
    private static final String[] CASE_PARTS = {
        "\u0130", "\u0131", "i", "I", "\u00df", "\u1e9e", "s", "S", "\u017f", "k", "K", "\u212a", "\u03a3", "\u03c3", "\u03c2",
        "\u01c4", "\u01c5", "\u01c6", "\u03f4", "\u03b8", "\ud801\udc00", "\ud801\udc28",
    };

    public static void main(String[] args) throws Exception {
        PrintStream out = new PrintStream(System.out, false, StandardCharsets.UTF_8);
        if (args[0].equals("case-pairs")) {
            recordCasePairs(out);
            return;
        }
        if (args[0].equals("fold-table")) {
            printFoldTable(out);
            return;
        }
        boolean ignoreCase = args.length > 2 && args[2].equals("ignore-case");
        List<String> parts = new ArrayList<>(List.of(PARTS));
        if (ignoreCase) {
            parts.addAll(List.of(CASE_PARTS));
        }
        Random random = new Random(Long.parseLong(args[1]));
        Method matches = ResultSetModel.class.getDeclaredMethod("rowMatchesQuickFilter", ResultSetRow.class, SearchQuickFilterInfo.class);
        matches.setAccessible(true);
        for (int i = Integer.parseInt(args[0]); i > 0; i--) {
            String needle = parts.get(random.nextInt(parts.size())) + text(random, parts, 2);
            SearchQuickFilterInfo filter = new SearchQuickFilterInfo(needle, !ignoreCase, false, false);
            StringBuilder kept = new StringBuilder();
            StringBuilder rows = new StringBuilder();
            int rowCount = random.nextInt(6);
            for (int row = 0; row < rowCount; row++) {
                Object[] values = new Object[random.nextInt(5)];
                StringBuilder cells = new StringBuilder();
                for (int cell = 0; cell < values.length; cell++) {
                    if (random.nextInt(6) > 0) {
                        values[cell] = text(random, parts, 7);
                        cells.append(cells.isEmpty() ? "" : "\u001f").append(values[cell]);
                    }
                }
                if ((boolean) matches.invoke(null, new ResultSetRow(row, values), filter)) {
                    kept.append(kept.isEmpty() ? "" : ",").append(row);
                }
                rows.append('\t').append(escape(cells.toString()));
            }
            out.print(escape(needle) + '\t' + kept + rows + '\n');
        }
        out.flush();
    }

    /** The first line lists the code points, then: searched text, the listed code points it finds. */
    private static void recordCasePairs(PrintStream out) {
        TreeSet<Integer> related = new TreeSet<>();
        for (int code = 0; code <= Character.MAX_CODE_POINT; code++) {
            for (int other : new int[]{Character.toUpperCase(code), Character.toLowerCase(code), fold(code)}) {
                if (other != code) {
                    related.add(code);
                    related.add(other);
                }
            }
        }
        out.print(text(related) + '\n');
        // A text of one code point and a longer text are compiled to different nodes of the pattern
        for (String prefix : new String[]{"", "x"}) {
            for (int needle : related) {
                SearchQuickFilterInfo filter = new SearchQuickFilterInfo(prefix + Character.toString(needle), false, false, false);
                List<Integer> found = related.stream().filter(code -> filter.stringMatch(prefix + Character.toString(code))).toList();
                out.print(prefix + Character.toString(needle) + '\t' + text(found) + '\n');
            }
        }
        out.flush();
    }

    private static void printFoldTable(PrintStream out) {
        out.print("// Generated by tests/fixtures/RecordQuickFilter.java with Java " + Runtime.version().feature() + ", do not edit.\n\n");
        out.print("/// Code points that Java folds to another one, with the result, in ascending order.\n");
        out.print("#[rustfmt::skip]\npub(super) const FOLD: &[(u32, u32)] = &[\n");
        for (int code = 0; code <= Character.MAX_CODE_POINT; code++) {
            int folded = fold(code);
            if (folded != code) {
                if (Character.charCount(folded) != Character.charCount(code) || fold(folded) != folded) {
                    throw new IllegalStateException("The Rust search does not handle U+" + Integer.toHexString(code));
                }
                out.print(String.format("    (0x%X, 0x%X),%n", code, folded));
            }
        }
        out.print("];\n");
        out.flush();
    }

    private static int fold(int code) {
        return Character.toLowerCase(Character.toUpperCase(code));
    }

    private static String text(Iterable<Integer> codes) {
        StringBuilder text = new StringBuilder();
        codes.forEach(text::appendCodePoint);
        return text.toString();
    }

    private static String text(Random random, List<String> allParts, int maxParts) {
        StringBuilder text = new StringBuilder();
        for (int parts = random.nextInt(maxParts); parts > 0; parts--) {
            text.append(allParts.get(random.nextInt(allParts.size())));
        }
        return text.toString();
    }

    private static String escape(String text) {
        return text.replace("\\", "\\\\").replace("\t", "\\t").replace("\n", "\\n").replace("\r", "\\r");
    }
}
