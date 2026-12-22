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
package org.jkiss.dbeaver.ui.controls.lightgrid;

import org.junit.jupiter.api.Assertions;
import org.junit.jupiter.api.Test;

import java.util.List;
import java.util.function.ToIntFunction;

public class RowLabelWidthsTest {
    private static final List<String> LABELS = List.of(
        "", "1", "9", "10", "11", "12", "21", "99", "44444", "100000", "111111", "121212", "a", "12 - name");

    @Test
    public void widestLabelIsTheSameAsByMeasuringAll() {
        // All digits of equal width
        assertWidest(s -> s.length() * 7);
        // Wide "4" and narrow "1", as in a font without tabular digits
        assertWidest(RowLabelWidthsTest::proportional);
        // A difference below one pixel per digit
        assertWidest(s -> (int) Math.ceil(s.chars().mapToDouble(c -> c == '1' ? 6.5 : 7.0).sum()));
        // Negative and positive kerning
        assertWidest(s -> proportional(s) - occurrences(s, "07") - occurrences(s, "74"));
        assertWidest(s -> s.length() * 7 + occurrences(s, "12"));
    }

    @Test
    public void mostNumbersAreNotMeasured() {
        assertFewMeasurements(s -> s.length() * 7);
        assertFewMeasurements(s -> proportional(s) - occurrences(s, "07") - occurrences(s, "74"));
    }

    private static int proportional(String s) {
        return s.chars().map(c -> c == '1' ? 5 : c == '4' ? 9 : 8).sum();
    }

    private static int occurrences(String s, String pair) {
        return (s.length() - s.replace(pair, "").length()) / pair.length();
    }

    private static void assertWidest(ToIntFunction<String> measure) {
        RowLabelWidths widths = new RowLabelWidths(measure);
        int found = 0;
        int expected = 0;
        for (String label : LABELS) {
            found = Math.max(found, widths.width(label, found));
            expected = Math.max(expected, measure.applyAsInt(label));
            Assertions.assertEquals(expected, found, label);
        }
    }

    private static void assertFewMeasurements(ToIntFunction<String> measure) {
        int[] calls = new int[1];
        RowLabelWidths widths = new RowLabelWidths(s -> {
            calls[0]++;
            return measure.applyAsInt(s);
        });
        int found = 0;
        int expected = 0;
        for (int i = 1; i <= 100_000; i++) {
            String label = String.valueOf(i);
            found = Math.max(found, widths.width(label, found));
            expected = Math.max(expected, measure.applyAsInt(label));
        }
        Assertions.assertEquals(expected, found);
        // 110 probes and the numbers which could be wider than all the previous ones
        Assertions.assertTrue(calls[0] < 2_000, "Measured " + calls[0]);
    }
}
