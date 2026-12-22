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

import org.jkiss.code.NotNull;

import java.util.function.ToIntFunction;

/**
 * Text widths of row header labels, for one pass over all rows which looks for the widest one.
 * Most labels are row numbers and there may be 100 000 of them, while measuring text is slow.
 * A number is not wider than the sum of the advances of its digits, because fonts only tighten digits by kerning.
 * A number whose sum fits into the width which is already found is not measured. Other labels are always measured,
 * as well as all numbers of a font which moves some digits apart.
 */
class RowLabelWidths {
    // Digit strings of this length show advances and kerning with a precision of 0.01 pixel
    private static final int PROBE_LENGTH = 100;

    private final ToIntFunction<String> measure;
    // Width of PROBE_LENGTH copies of each digit
    private int[] digitAdvances;
    private boolean positiveKerning;

    RowLabelWidths(@NotNull ToIntFunction<String> measure) {
        this.measure = measure;
    }

    /**
     * @return width of the label, or any width not greater than {@code found} if the label is not wider than that
     */
    int width(@NotNull String label, int found) {
        if (isNumber(label)) {
            if (digitAdvances == null) {
                probeDigits();
            }
            if (!positiveKerning) {
                int advance = 0;
                for (int i = 0; i < label.length(); i++) {
                    advance += digitAdvances[label.charAt(i) - '0'];
                }
                if (advance <= (long) found * PROBE_LENGTH) {
                    return found;
                }
            }
        }
        return measure.applyAsInt(label);
    }

    private static boolean isNumber(@NotNull String label) {
        for (int i = 0; i < label.length(); i++) {
            char c = label.charAt(i);
            if (c < '0' || c > '9') {
                return false;
            }
        }
        return !label.isEmpty();
    }

    private void probeDigits() {
        digitAdvances = new int[10];
        for (int digit = 0; digit < 10; digit++) {
            digitAdvances[digit] = measure.applyAsInt(String.valueOf(digit).repeat(PROBE_LENGTH));
        }
        for (int first = 0; first < 10 && !positiveKerning; first++) {
            for (int second = 0; second < 10 && !positiveKerning; second++) {
                String pairs = (String.valueOf(first) + second).repeat(PROBE_LENGTH / 2);
                // One pixel of difference is allowed for rounding of the measured widths
                positiveKerning = measure.applyAsInt(pairs) * 2 - digitAdvances[first] - digitAdvances[second] > 2;
            }
        }
    }
}
