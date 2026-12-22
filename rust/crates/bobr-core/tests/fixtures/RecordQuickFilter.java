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
import java.util.Random;

/**
 * Records which rows the quick filter of ResultSetModel keeps in the exact mode. Prints lines of tab separated fields: searched text,
 * indexes of kept rows, then rows. Cells of a row are separated with U+001F, NULL is left out.
 * Arguments: number of tables, seed. See rust/README.md.
 */
public class RecordQuickFilter {
    private static final String[] PARTS = {
        "a", "a", "b", "ab", "A", "1", " ", ".", "\\", "\\E", "\\Q", "*", "\t", "\n", "\r", "null", "\u0430", "\u0410", "\u0451", "\u0435\u0308",
        "\ud83d\ude00", "\ud83d\ude01", "\u0000", "\uffff", "long text without a match in it ",
    };

    public static void main(String[] args) throws Exception {
        PrintStream out = new PrintStream(System.out, false, StandardCharsets.UTF_8);
        Random random = new Random(Long.parseLong(args[1]));
        Method matches = ResultSetModel.class.getDeclaredMethod("rowMatchesQuickFilter", ResultSetRow.class, SearchQuickFilterInfo.class);
        matches.setAccessible(true);
        for (int i = Integer.parseInt(args[0]); i > 0; i--) {
            String needle = PARTS[random.nextInt(PARTS.length)] + text(random, 2);
            SearchQuickFilterInfo filter = new SearchQuickFilterInfo(needle, true, false, false);
            StringBuilder kept = new StringBuilder();
            StringBuilder rows = new StringBuilder();
            int rowCount = random.nextInt(6);
            for (int row = 0; row < rowCount; row++) {
                Object[] values = new Object[random.nextInt(5)];
                StringBuilder cells = new StringBuilder();
                for (int cell = 0; cell < values.length; cell++) {
                    if (random.nextInt(6) > 0) {
                        values[cell] = text(random, 7);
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

    private static String text(Random random, int maxParts) {
        StringBuilder text = new StringBuilder();
        for (int parts = random.nextInt(maxParts); parts > 0; parts--) {
            text.append(PARTS[random.nextInt(PARTS.length)]);
        }
        return text.toString();
    }

    private static String escape(String text) {
        return text.replace("\\", "\\\\").replace("\t", "\\t").replace("\n", "\\n").replace("\r", "\\r");
    }
}
