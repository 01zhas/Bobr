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

import org.jkiss.dbeaver.ext.postgresql.model.data.PostgreIntervalValueHandler;
import org.jkiss.dbeaver.ui.controls.findandreplace.SearchQuickFilterInfo;
import org.jkiss.utils.CommonUtils;

import java.io.PrintStream;
import java.math.BigDecimal;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.Comparator;
import java.util.HexFormat;
import java.util.Random;
import java.util.regex.PatternSyntaxException;

/**
 * Records what Java does with the quick filter and the local order for tests/view.rs.
 * The plugins of a built product must be on the class path. Run from the crate directory:
 * java -cp "PRODUCT/plugins/*" tests/fixtures/RecordView.java
 */
public class RecordView {
    private static final Random RANDOM = new Random(93);
    private static final String[] LETTERS = {
        "a", "b", "z", "A", "B", "Z", "_", "0", "1", "9", " ", "  ", "-", ".", "+", "*", "(", ")", "[", "]", "{", "}",
        "^", "$", "|", "\\", "\n", "\r", "\u2028", "\t", "а", "А", "л", "Л", "я", "Я", "ё", "Ё", "қ", "Қ", "ß", "ẞ",
        "i", "I", "İ", "ı", "s", "S", "ſ", "k", "K", "\u212A", "σ", "ς", "Σ", "\u0301", "é", "É", "😀", "𝒳", "𐐀", "𐐨",
        "٣", "Ⅻ", "²"
    };
    private static final String[] ATOMS = {
        "a", "b", "A", "а", "Я", "ß", "İ", "ſ", "σ", "1", " ", "_", ".", "\\d", "\\w", "\\s", "\\D", "\\W", "\\S",
        "\\.", "\\\\", "\\n", "[ab]", "[^a]", "[a-z]", "[A-Z]", "[а-я]", "[А-Я]", "[0-9a]", "[i]", "[s]", "[k-l]", "[h-j]", "[а-ё]", "[Α-Ω]", "[^a-z]", "[a-]", "[\\d]",
        "(a|b)", "(?:я)", "^", "$", "|", "😀"
    };
    private static final String[] QUANTIFIERS = {"", "", "", "*", "+", "?", "{2}", "{1,}", "{0,2}", "*?", "+?"};

    public static void main(String[] args) throws Exception {
        try (PrintStream out = new PrintStream(Files.newOutputStream(Path.of("tests/fixtures/view.tsv")), false,
            StandardCharsets.UTF_8)) {
            filters(out);
            texts(out);
            numbers(out);
            intervals(out);
        }
    }

    private static void filters(PrintStream out) {
        for (int i = 0; i < 6_000; i++) {
            boolean regex = i % 2 == 0;
            boolean caseSensitive = RANDOM.nextBoolean();
            boolean wholeWord = !regex && RANDOM.nextInt(3) == 0;
            String text = text(RANDOM.nextInt(14));
            String needle;
            if (regex) {
                StringBuilder pattern = new StringBuilder();
                for (int atom = 1 + RANDOM.nextInt(3); atom > 0; atom--) {
                    pattern.append(pick(ATOMS)).append(pick(QUANTIFIERS));
                }
                needle = pattern.toString();
            } else if (RANDOM.nextBoolean() && !text.isEmpty()) {
                int from = text.offsetByCodePoints(0, RANDOM.nextInt(text.codePointCount(0, text.length())));
                int left = text.codePointCount(from, text.length());
                needle = text.substring(from, text.offsetByCodePoints(from, 1 + RANDOM.nextInt(Math.min(left, 4))));
                if (RANDOM.nextBoolean()) {
                    needle = needle.toUpperCase();
                }
            } else {
                needle = text(1 + RANDOM.nextInt(3));
            }
            boolean found;
            try {
                found = new SearchQuickFilterInfo(needle, caseSensitive, regex, wholeWord).stringMatch(text);
            } catch (PatternSyntaxException e) {
                continue;
            }
            out.println(String.join("\t", "filter", bit(caseSensitive), bit(regex), bit(wholeWord),
                hex(needle), hex(text), bit(found)));
        }
    }

    private static void texts(PrintStream out) {
        for (int i = 0; i < 1_000; i++) {
            String a = text(RANDOM.nextInt(5));
            String b = RANDOM.nextInt(4) == 0 ? a.toUpperCase() : text(RANDOM.nextInt(5));
            line(out, "text", a, b, a.compareToIgnoreCase(b));
        }
    }

    private static void numbers(PrintStream out) {
        String[] values = {
            "0", "1", "-1", "2", "10", "9007199254740993", "9007199254740992", "d0", "d1", "d1.00", "d-1", "d2.50",
            "d-2.5", "d100", "d1E+2", "d0.001", "d-0.001", "d0.00", "d9007199254740993", "d9007199254740992",
            "d123456789012345678901234567890", "d123456789012345678901234567890.1", "f0.0", "f-0.0", "f1.0",
            "f2.5", "fNaN", "fInfinity", "f-Infinity", "f9.007199254740992E15"
        };
        for (String a : values) {
            for (String b : values) {
                out.println(String.join("\t", "number", a, b,
                    Integer.toString(Integer.signum(CommonUtils.compareNumbers(number(a), number(b))))));
            }
        }
    }

    /** d is BigDecimal, f is Double, the rest is Long. */
    private static Number number(String text) {
        return switch (text.charAt(0)) {
            case 'd' -> new BigDecimal(text.substring(1));
            case 'f' -> Double.valueOf(text.substring(1));
            default -> Long.valueOf(text);
        };
    }

    private static void intervals(PrintStream out) {
        Comparator<Object> comparator = PostgreIntervalValueHandler.INSTANCE.getComparator();
        String[] parts = {
            "1 year", "2 years", "-1 year", "1 mon", "11 mons", "-2 mons", "1 day", "400 days", "-9 days",
            "00:00:00", "00:00:01", "12:30:45.5", "-00:10:00", "720:00:00", "garbage", ""
        };
        for (int i = 0; i < 1_000; i++) {
            String a = (pick(parts) + " " + pick(parts)).strip();
            String b = (pick(parts) + " " + pick(parts)).strip();
            line(out, "interval", a, b, comparator.compare(a, b));
        }
    }

    private static void line(PrintStream out, String kind, String a, String b, int order) {
        out.println(String.join("\t", kind, hex(a), hex(b), Integer.toString(Integer.signum(order))));
    }

    private static String pick(String[] values) {
        return values[RANDOM.nextInt(values.length)];
    }

    private static String text(int length) {
        StringBuilder text = new StringBuilder();
        for (int i = 0; i < length; i++) {
            text.append(pick(LETTERS));
        }
        return text.toString();
    }

    private static String bit(boolean value) {
        return value ? "1" : "0";
    }

    private static String hex(String text) {
        return HexFormat.of().formatHex(text.getBytes(StandardCharsets.UTF_8));
    }
}
