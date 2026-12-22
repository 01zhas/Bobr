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
import org.jkiss.dbeaver.model.DBPDataKind;
import org.jkiss.dbeaver.model.DBValueFormatting;
import org.jkiss.dbeaver.model.data.DBDBinaryFormatter;
import org.jkiss.dbeaver.model.data.DBDDisplayFormat;
import org.jkiss.dbeaver.model.data.DBDValueHandler;
import org.jkiss.dbeaver.model.impl.data.DefaultValueHandler;
import org.jkiss.dbeaver.model.impl.data.formatters.BinaryFormatterBase64;
import org.jkiss.dbeaver.model.impl.data.formatters.BinaryFormatterHex;
import org.jkiss.dbeaver.model.impl.data.formatters.BinaryFormatterHexNative;
import org.jkiss.dbeaver.model.impl.data.formatters.BinaryFormatterHexString;
import org.jkiss.dbeaver.model.impl.data.formatters.BinaryFormatterString;
import org.jkiss.dbeaver.model.impl.data.formatters.DateTimeDataFormatter;
import org.jkiss.dbeaver.model.impl.data.formatters.NumberDataFormatter;
import org.jkiss.dbeaver.model.impl.data.formatters.NumberFormatSample;
import org.jkiss.dbeaver.model.impl.jdbc.data.JDBCCollection;
import org.jkiss.dbeaver.model.struct.DBSDataType;
import org.jkiss.dbeaver.model.struct.DBSTypedObject;

import java.io.ByteArrayOutputStream;
import java.io.DataOutputStream;
import java.io.IOException;
import java.io.PrintStream;
import java.lang.reflect.Proxy;
import java.math.BigDecimal;
import java.math.BigInteger;
import java.math.RoundingMode;
import java.nio.charset.StandardCharsets;
import java.sql.Timestamp;
import java.time.LocalDate;
import java.time.LocalDateTime;
import java.time.LocalTime;
import java.time.OffsetDateTime;
import java.time.OffsetTime;
import java.time.ZoneId;
import java.time.ZoneOffset;
import java.time.ZonedDateTime;
import java.time.format.DateTimeFormatter;
import java.time.temporal.TemporalAccessor;
import java.util.Arrays;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.HexFormat;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.Random;
import java.util.UUID;

/**
 * Records how the Java client formats and parses values, and writes the values in the encoding of bobr-data.
 * Prints "operation TAB arguments TAB result" lines. Arguments: number of random cases, seed. See ../../README.md.
 */
public class RecordValues {
    private static final PrintStream OUT = new PrintStream(System.out, false, StandardCharsets.UTF_8);
    private static final String ERROR = "!error";

    private static final String DATE = "yyyy-MM-dd";
    private static final String TIME = "HH:mm:ss";
    private static final String TIME_TZ = "HH:mm:ss Z";
    private static final String TIMESTAMP = "yyyy-MM-dd HH:mm:ss.SSS";
    private static final String TIMESTAMP_TZ = "yyyy-MM-dd HH:mm:ss.SSS Z";
    private static final String TIMESTAMP_NANO = "yyyy-MM-dd'T'HH:mm:ss.SSSSSSSSS";

    public static void main(String[] args) throws Exception {
        Random random = new Random(Long.parseLong(args[1]));
        int count = Integer.parseInt(args[0]);
        numbers(random, count);
        numberParsing(random, count);
        dates(random, count);
        timestamps(random, count);
        dateParsing(random, count);
        bytes(random);
        nested();
        OUT.flush();
    }

    // ---- numbers

    private static void numbers(Random random, int count) throws IOException {
        List<Object> values = List.of(
            0L, 1L, -1L, 999L, 1000L, -1234567L, Long.MAX_VALUE, Long.MIN_VALUE, new BigInteger("123456789012345678901234567890"),
            new BigDecimal("0"), new BigDecimal("0.00"), new BigDecimal("0E+3"), new BigDecimal("0E-10"), new BigDecimal("1.10"),
            new BigDecimal("12345678901234567890123456789012345678"), new BigDecimal("-1234567890123456789012345678.9012345678"),
            new BigDecimal("0.00000000000000000000000000000000000001"), new BigDecimal("1E+30"), new BigDecimal("-1.5E-7"),
            new BigDecimal("0.000001"), new BigDecimal("0.0000001"), new BigDecimal("0.5"), new BigDecimal("1.5"), new BigDecimal("2.5"),
            new BigDecimal("0.0005"), new BigDecimal("0.0015"), new BigDecimal("0.0025"), new BigDecimal("-1.0025"), new BigDecimal("0.125"), 0.0625,
            new BigDecimal("-0.0004"), new BigDecimal("0.00049999"), new BigDecimal("0.00099996"), new BigDecimal("999.9999"), new BigDecimal("-999.99950"),
            0.0, -0.0, 0.1, 1.0, -1.5, 100.0, 0.001, 0.0001, 9.999E-4, 1.0E7, 9999999.999, 1.2345678123456E7, 1.0E23, 2.0E23, 0x1.0p64, 0x1.0p80, 3.6028797018963976E16, 2.2000000000000004E25, 4.75E21, 1.846846137041766E17, 1.7576392467162462E14, 1.7976931348623157E308,
            4.9E-324, 2.2250738585072014E-308, 1.0E-5, 1.0E-16, 5.0E-17, 1.5E-16, 1.0E-17, 1.0E-20, 9.007199254740993E15, 0.1 + 0.2,
            Double.NaN, Double.POSITIVE_INFINITY, Double.NEGATIVE_INFINITY,
            0.0f, -0.0f, 0.1f, 1.0E-5f, 1.0E10f, 3.4028235E38f, 1.4E-45f, 16777216f, 1.23456795E9f, Float.NaN, Float.NEGATIVE_INFINITY
        );
        for (Object value : values) {
            number(value);
            for (String style : STYLES) {
                numberUi(style, value);
            }
        }
        for (int i = 0; i < count; i++) {
            Object value = randomNumber(random);
            number(value);
            numberUi(randomStyle(random), value);
        }
    }

    private static Object randomNumber(Random random) {
        return switch (random.nextInt(7)) {
            case 0 -> random.nextLong() >> random.nextInt(64);
            case 1 -> Double.longBitsToDouble(random.nextLong());
            case 2 -> random.nextGaussian() * Math.pow(10, random.nextInt(24) - 12);
            case 3 -> Float.intBitsToFloat(random.nextInt());
            // from 2^23 to 2^123, where DecimalFormat does not always print the shortest digits
            case 5 -> Math.scalb(1 + random.nextDouble(), 23 + random.nextInt(100));
            case 4 -> new BigDecimal(BigInteger.valueOf(random.nextInt(2000) - 1000), random.nextInt(12) - 4);
            default -> new BigDecimal(new BigInteger(random.nextInt(126), random), random.nextInt(50) - 5).multiply(BigDecimal.valueOf(random.nextBoolean() ? 1 : -1));
        };
    }

    private static void number(Object value) throws IOException {
        line("java-string", encode(value), value.toString());
        line("native", "plain", encode(value), DBValueFormatting.convertNumberToNativeString((Number) value, false));
        line("native", "scientific", encode(value), DBValueFormatting.convertNumberToNativeString((Number) value, true));
    }

    // grouping, grouping size, max int, min int, max fraction, min fraction, rounding, native special, scientific small, use type scale,
    // type precision, type scale, leading zeroes. "-" is null.
    private static final String[] STYLES = {
        "true,3,2147483647,1,10,0,,false,false,false,-,-,false",
        "true,3,2147483647,1,3,0,,false,true,false,-,-,false",
        "false,3,2147483647,1,10,2,,true,false,false,38,5,false",
        "true,3,2147483647,1,2,0,HALF_UP,false,false,true,10,2,false",
        "true,3,2147483647,1,10,0,UNNECESSARY,false,false,false,10,4,true",
        "true,4,5,0,0,0,DOWN,true,true,false,8,0,true",
    };

    private static String randomStyle(Random random) {
        String[] modes = {"", "UP", "DOWN", "CEILING", "FLOOR", "HALF_UP", "HALF_DOWN", "HALF_EVEN", "UNNECESSARY", "wrong"};
        int precision = 1 + random.nextInt(38);
        return random.nextBoolean() + "," + (1 + random.nextInt(4)) + "," + (random.nextInt(4) == 0 ? random.nextInt(8) : Integer.MAX_VALUE)
            + "," + random.nextInt(4) + "," + random.nextInt(20) + "," + random.nextInt(4) + "," + modes[random.nextInt(modes.length)]
            + "," + random.nextBoolean() + "," + random.nextBoolean() + "," + random.nextBoolean()
            + "," + (random.nextBoolean() ? "-" : precision) + "," + (random.nextBoolean() ? "-" : random.nextInt(precision + 1)) + "," + random.nextBoolean();
    }

    private static void numberUi(String style, Object value) throws IOException {
        String[] parts = style.split(",", -1);
        Map<String, Object> properties = new HashMap<>();
        properties.put(NumberFormatSample.PROP_USE_GROUPING, parts[0]);
        properties.put(NumberFormatSample.PROP_GROUPING_SIZE, parts[1]);
        properties.put(NumberFormatSample.PROP_MAX_INT_DIGITS, parts[2]);
        properties.put(NumberFormatSample.PROP_MIN_INT_DIGITS, parts[3]);
        properties.put(NumberFormatSample.PROP_MAX_FRACT_DIGITS, parts[4]);
        properties.put(NumberFormatSample.PROP_MIN_FRACT_DIGITS, parts[5]);
        properties.put(NumberFormatSample.PROP_ROUNDING_MODE, parts[6]);
        properties.put(NumberFormatSample.PROP_NATIVE_SPECIAL_VALUES, parts[7]);
        properties.put(NumberFormatSample.PROP_SCIENTIFIC_SMALL_VALUES, parts[8]);
        properties.put(NumberFormatSample.PROP_USE_TYPE_SCALE, parts[9]);
        DBSTypedObject type = (DBSTypedObject) Proxy.newProxyInstance(RecordValues.class.getClassLoader(), new Class<?>[]{DBSTypedObject.class},
            (proxy, method, arguments) -> switch (method.getName()) {
                case "getPrecision" -> parts[10].equals("-") ? null : Integer.valueOf(parts[10]);
                case "getScale" -> parts[11].equals("-") ? null : Integer.valueOf(parts[11]);
                case "getTypeModifiers" -> parts[12].equals("true") ? DBSTypedObject.TYPE_MOD_NUMBER_LEADING_ZEROES : 0L;
                default -> throw new UnsupportedOperationException(method.getName());
            });
        NumberDataFormatter formatter = new NumberDataFormatter();
        formatter.init(type, Locale.US, properties);
        line("number", style, encode(value), formatter.formatValue(value));
    }

    private static void numberParsing(Random random, int count) throws IOException {
        String[] texts = {
            "0", "-0", "+1", "007", "1", "-1", "127", "9223372036854775807", "9223372036854775808", "-9223372036854775809", "1.0", "1.", ".5", "-.5", ".", "+", "-", "1e3", "1E+3",
            "1E-3", "1e", "e1", "--1", "1_000", " 1", "1 ", "12345678901234567890123456789012345678", "0.10", "-0.00", "1E+2147483647", "1E-2147483647", "1E2147483648", "0E400",
            "NaN", "Infinity", "-Infinity", "+NaN", "nan", "inf", "infinity", "1e400", "-1e-400", "0.1", "16777217", "3.4028235677973366e38", "0x10", "1d", "1e5f", "1,5", "abc",
        };
        for (String text : texts) {
            numberParse(text);
        }
        String alphabet = "0123456789.-+eE";
        for (int i = 0; i < count; i++) {
            StringBuilder text = new StringBuilder();
            for (int k = random.nextInt(12); k >= 0; k--) {
                text.append(alphabet.charAt(random.nextInt(random.nextInt(3) == 0 ? alphabet.length() : 10)));
            }
            numberParse(text.toString());
        }
    }

    /** The first step of DBValueFormatting.convertStringToNumber: without the fallback to the locale formatter. */
    private static void numberParse(String text) throws IOException {
        for (String kind : new String[]{"integer", "decimal", "float", "double"}) {
            String result;
            try {
                result = encode(switch (kind) {
                    case "integer" -> parseInteger(text);
                    case "decimal" -> new BigDecimal(text);
                    case "float" -> Float.valueOf(text);
                    default -> Double.valueOf(text);
                });
            } catch (NumberFormatException e) {
                result = ERROR;
            }
            line("parse-number", kind, text, result);
        }
    }

    private static Number parseInteger(String text) {
        try {
            return Long.valueOf(text);
        } catch (NumberFormatException e) {
            return new BigInteger(text);
        }
    }

    // ---- dates

    private static void dates(Random random, int count) throws IOException {
        ZoneId newYork = ZoneId.of("America/New_York");
        List<Object> values = List.of(
            LocalDate.of(2024, 2, 29), LocalDate.of(1, 1, 1), LocalDate.of(9999, 12, 31), LocalDate.of(12024, 1, 2), LocalDateTime.of(294276, 12, 31, 23, 59, 59), LocalTime.of(0, 0), LocalTime.of(23, 59, 59, 999_999_999),
            LocalTime.of(1, 2, 3), LocalTime.of(1, 2, 0, 1_000), LocalDateTime.of(2024, 3, 10, 2, 30), LocalDateTime.of(1500, 2, 28, 12, 0, 0, 1),
            LocalDateTime.of(2024, 1, 2, 3, 4, 5, 123_456_789), LocalDateTime.of(2024, 1, 2, 3, 4, 5, 120_000_000), LocalDateTime.of(2024, 1, 2, 3, 4, 0, 999_999_999),
            OffsetTime.of(1, 2, 3, 0, ZoneOffset.ofHoursMinutes(5, 30)), OffsetTime.of(1, 2, 3, 4, ZoneOffset.UTC), OffsetTime.of(1, 2, 3, 4, ZoneOffset.ofHoursMinutes(0, -30)),
            // both sides of the DST overlap and the gap
            ZonedDateTime.ofLocal(LocalDateTime.of(2024, 11, 3, 1, 30), newYork, ZoneOffset.ofHours(-4)),
            ZonedDateTime.ofLocal(LocalDateTime.of(2024, 11, 3, 1, 30), newYork, ZoneOffset.ofHours(-5)),
            ZonedDateTime.of(LocalDateTime.of(2024, 3, 10, 2, 30), newYork), ZonedDateTime.of(LocalDateTime.of(2024, 1, 1, 0, 0), ZoneOffset.UTC),
            OffsetDateTime.of(2024, 3, 1, 4, 30, 0, 5, ZoneOffset.ofHours(5)), OffsetDateTime.of(1890, 1, 1, 0, 0, 0, 0, ZoneOffset.UTC),
            OffsetDateTime.of(2024, 1, 1, 0, 0, 0, 0, ZoneOffset.ofHoursMinutesSeconds(2, 30, 17)), OffsetDateTime.of(9999, 12, 31, 23, 59, 59, 0, ZoneOffset.ofHours(-18))
        );
        String[] patterns = {
            DATE, TIME, TIME_TZ, TIMESTAMP, TIMESTAMP_TZ, TIMESTAMP_NANO, "''" + TIMESTAMP + "''", "'TIMESTAMP '''yyyy-MM-dd HH:mm:ss.SSSSSSSSS xxx''",
            "d.M.yy H:m:s", "yyyyMMdd HHmmss", "dd/MM/yyyy", "HH:mm:ss.SSSSSS XXX", "HH:mm xx XX",
        };
        for (Object value : values) {
            line("java-string", encode(value), value.toString());
            for (String pattern : patterns) {
                date(pattern, "", value);
                date(pattern, "Asia/Almaty", value);
            }
        }
        for (int i = 0; i < count; i++) {
            LocalDateTime local = LocalDateTime.of(1 + random.nextInt(9999), 1 + random.nextInt(12), 1 + random.nextInt(28),
                random.nextInt(24), random.nextInt(60), random.nextInt(3) == 0 ? 0 : random.nextInt(60), randomNanos(random));
            String[] zones = {"America/New_York", "Europe/London", "Asia/Almaty", "Asia/Kolkata", "Australia/Lord_Howe", "Africa/Monrovia", "America/Sao_Paulo"};
            LocalDateTime recent = local.withYear(1850 + random.nextInt(250));
            Object value = switch (random.nextInt(6)) {
                case 0 -> local.toLocalDate();
                case 1 -> local.toLocalTime();
                case 2 -> local;
                case 3 -> local.toLocalTime().atOffset(ZoneOffset.ofTotalSeconds(60 * (random.nextInt(2161) - 1080)));
                case 4 -> recent.atOffset(ZoneOffset.ofTotalSeconds(60 * (random.nextInt(2161) - 1080)));
                default -> recent.atZone(ZoneId.of(zones[random.nextInt(zones.length)]));
            };
            line("java-string", encode(value), value.toString());
            date(patterns[random.nextInt(patterns.length)], random.nextBoolean() ? "" : zones[random.nextInt(zones.length)], value);
        }
        // java.sql.Timestamp, the most common date class of JDBC drivers, crosses with the offset of the JVM zone
        List<Timestamp> timestamps = new ArrayList<>(List.of(Timestamp.valueOf(LocalDateTime.of(12024, 1, 2, 3, 4, 5))));
        for (String text : new String[]{"2024-01-02 03:04:05.123456789", "2024-07-01 00:00:00", "1970-01-01 00:00:00", "2024-11-03 01:30:00", "1500-03-01 10:00:00", "9999-12-31 23:59:59.999"}) {
            timestamps.add(Timestamp.valueOf(text));
        }
        for (Timestamp value : timestamps) {
            for (String pattern : new String[]{DATE, TIME, TIMESTAMP, TIMESTAMP_TZ, TIMESTAMP_NANO}) {
                date(pattern, "", value);
                if (value.getYear() > 0) {
                    date(pattern, "Asia/Almaty", value);
                }
            }
        }
    }

    /** ExtendedDateFormat inserts the fraction at its place in the pattern, whatever the length of the other fields. */
    private static void timestamps(Random random, int count) throws IOException {
        String[] patterns = {
            DATE, TIME, TIMESTAMP, TIMESTAMP_TZ, TIMESTAMP_NANO, "''" + TIMESTAMP + "''", "d.M.yy H:mm:ss.SSS", "yyyyMMddHHmmssSSSSSS", "SSS s m H", "'It''s \u0433\u043e\u0434' yyyy.SSS",
            "'TIMESTAMP '''yyyy-MM-dd H:mm:ss.SSSSSS''", "yyyy-MM-dd HH:mm:ss XXX SSS", "XXX SSS", "M/d/y",
        };
        for (int i = 0; i < count + 100; i++) {
            Timestamp value = Timestamp.valueOf(LocalDateTime.of(1 + random.nextInt(random.nextInt(4) == 0 ? 200000 : 3000), 1 + random.nextInt(12), 1 + random.nextInt(28),
                random.nextInt(24), random.nextInt(60), random.nextInt(60), randomNanos(random)));
            date(patterns[i % patterns.length], "", value);
        }
    }

    private static int randomNanos(Random random) {
        return switch (random.nextInt(4)) {
            case 0 -> 0;
            case 1 -> random.nextInt(1000) * 1_000_000;
            case 2 -> random.nextInt(1_000_000) * 1000;
            default -> random.nextInt(1_000_000_000);
        };
    }

    private static void date(String pattern, String zone, Object value) throws IOException {
        String result;
        try {
            if (pattern.contains("x")) {
                // Only SQL literals use it, and they go straight to DateTimeFormatter: OracleTemporalAccessorValueHandler
                if (!zone.isEmpty()) {
                    return;
                }
                result = DateTimeFormatter.ofPattern(pattern).format((TemporalAccessor) value);
            } else {
                DateTimeDataFormatter formatter = new DateTimeDataFormatter();
                formatter.init(null, Locale.US, Map.of(DateTimeDataFormatter.PROP_PATTERN, pattern, DateTimeDataFormatter.PROP_TIMEZONE, zone));
                result = formatter.formatValue(value);
            }
        } catch (Exception e) {
            result = ERROR;
        }
        // Without a zone DateTimeDataFormatter gives a Timestamp to ExtendedDateFormat
        line(value instanceof Timestamp && zone.isEmpty() ? "sql-timestamp" : "date", pattern, zone, encode(value), result);
    }

    private static void dateParsing(Random random, int count) throws IOException {
        String[] texts = {
            "2024-02-29 01:02:03.004", "2023-02-29 01:02:03.004", "2023-02-31 01:02:03.004", "2024-04-31 00:00:00.000", "2024-04-32 00:00:00.000", "2024-13-01 00:00:00.000",
            "2024-01-01 24:00:00.000", "2024-01-01 24:00:01.000", "2024-01-01 25:00:00.000", "2024-01-01 00:60:00.000", "2024-01-01 00:00:60.000", "0000-00-00 00:00:00.000", "0000-01-01 00:00:00.000",
            "2024-1-1 00:00:00.000", "2024-01-01 00:00:00", "2024-01-01 00:00:00.0000", "2024-01-01 00:00:00.000 ", " 2024-01-01 00:00:00.000", "12024-01-01 00:00:00.000", "+12024-01-01 00:00:00.000",
            "+2024-01-01 00:00:00.000", "-2024-01-01 00:00:00.000", "24-01-01 00:00:00.000", "", "2024-01-01 00:00:00.000 +0000", "2024-01-01 00:00:00.000 -0330", "2024-01-01 00:00:00.000 +1800",
            "2024-01-01 00:00:00.000 +1801", "2024-01-01 00:00:00.000 +0260", "2024-01-01 00:00:00.000 Z", "2024-01-01 00:00:00.000 +03:00", "2024-01-01 00:00:00.000 +03", "2024-01-01 24:00:00.000 +0100",
            "2024-01-01T00:00:00.123456789", "2024-01-01T00:00:00.12345678", "2024-01-01", "00:00:00", "\u0662\u0660\u0662\u0664-01-01 00:00:00.000",
        };
        String[] patterns = {TIMESTAMP, TIMESTAMP_TZ, TIMESTAMP_NANO, "yyyy-MM-dd HH:mm", DATE, TIME};
        for (String text : texts) {
            for (String pattern : patterns) {
                dateParse(pattern, text);
            }
        }
        for (int i = 0; i < count; i++) {
            String text = String.format("%04d-%02d-%02d %02d:%02d:%02d.%03d", random.nextInt(3000), random.nextInt(14), random.nextInt(33),
                random.nextInt(26), random.nextInt(62), random.nextInt(62), random.nextInt(1000));
            dateParse(TIMESTAMP, text);
            dateParse(TIMESTAMP_TZ, text + String.format(" %s%02d%02d", random.nextBoolean() ? "+" : "-", random.nextInt(20), random.nextInt(62)));
        }
    }

    /** The first step of DateTimeDataFormatter.parseValue: without the fallback to SimpleDateFormat, which ignores the end of the text. */
    private static void dateParse(String pattern, String text) throws IOException {
        DateTimeFormatter formatter = DateTimeFormatter.ofPattern(pattern);
        String result;
        try {
            result = encode(pattern.contains("Z") ? OffsetDateTime.parse(text, formatter) : LocalDateTime.parse(text, formatter));
        } catch (Exception e) {
            result = ERROR;
        }
        line("parse-date", pattern, text, result);
    }

    // ---- bytes and nested values

    private static void bytes(Random random) throws IOException {
        byte[] all = new byte[256];
        for (int i = 0; i < all.length; i++) {
            all[i] = (byte) i;
        }
        byte[] large = new byte[2001];
        random.nextBytes(large);
        for (byte[] value : new byte[][]{{}, {0}, {(byte) 0xFF}, {0, (byte) 0xFF}, {0x0A, 0x1B, 0x2C}, all, large}) {
            for (DBDBinaryFormatter formatter : new DBDBinaryFormatter[]{
                new BinaryFormatterString(), new BinaryFormatterHex(), new BinaryFormatterHexNative(), new BinaryFormatterHexString(), new BinaryFormatterBase64()}) {
                line("bytes", formatter.getClass().getSimpleName().substring("BinaryFormatter".length()), encode(value), formatter.toString(value, 0, value.length));
            }
        }
        for (String text : new String[]{"", "00FF", "00ff", "0aF1"}) {
            line("parse-hex", text, encode(new BinaryFormatterHex().toBytes(text)));
        }
    }

    private static void nested() throws IOException {
        Object[][] arrays = {
            {}, {null}, {1L, null, 3L}, {"", null, "a'b", "\u041f\u0440\u0438\u0432\u0435\u0442 \ud83d\ude00\u0000"}, {new BigDecimal("1E+3"), new BigDecimal("0.10")}, {true, false},
            {UUID.fromString("00000000-0000-00ff-ff00-000000000001")},
        };
        for (Object[] array : arrays) {
            for (DBPDataKind kind : new DBPDataKind[]{DBPDataKind.NUMERIC, DBPDataKind.STRING}) {
                DBSDataType type = (DBSDataType) Proxy.newProxyInstance(RecordValues.class.getClassLoader(), new Class<?>[]{DBSDataType.class},
                    (proxy, method, arguments) -> kind);
                DBDValueHandler handler = DefaultValueHandler.INSTANCE;
                line("array", kind == DBPDataKind.NUMERIC ? "bare" : "quoted", encode(array), new JDBCCollection(null, type, handler, array).makeArrayString('{', '}'));
            }
            line("list", "ui", encode(array), DBValueFormatting.getDefaultValueDisplayString(Arrays.asList(array), DBDDisplayFormat.UI));
            line("list", "edit", encode(array), DBValueFormatting.getDefaultValueDisplayString(Arrays.asList(array), DBDDisplayFormat.EDIT));
            // JDBCComposite.getStringRepresentation
            line("struct", encode(new Struct("point", array)), Arrays.toString(array));
        }
        for (Object value : new Object[]{"", "NULL", "\ud83d\ude00", true, false, UUID.fromString("123e4567-e89b-12d3-a456-426614174000")}) {
            line("java-string", encode(value), value.toString());
        }
    }

    // ---- the encoding of bobr-data

    private record Struct(String type, Object[] values) {
    }

    private static String encode(Object value) throws IOException {
        ByteArrayOutputStream bytes = new ByteArrayOutputStream();
        write(new DataOutputStream(bytes), value);
        return HexFormat.of().withUpperCase().formatHex(bytes.toByteArray());
    }

    private static void write(DataOutputStream out, Object value) throws IOException {
        switch (value) {
            case null -> out.writeByte(0);
            case Boolean v -> {
                out.writeByte(1);
                out.writeBoolean(v);
            }
            case Long v -> {
                out.writeByte(2);
                out.writeLong(v);
            }
            case BigInteger v -> write(out, new BigDecimal(v));
            case BigDecimal v -> {
                out.writeByte(3);
                out.writeInt(v.scale());
                writeBytes(out, v.unscaledValue().toByteArray());
            }
            case Float v -> {
                out.writeByte(4);
                out.writeFloat(v);
            }
            case Double v -> {
                out.writeByte(5);
                out.writeDouble(v);
            }
            case String v -> {
                out.writeByte(6);
                writeText(out, v);
            }
            case byte[] v -> {
                out.writeByte(7);
                writeBytes(out, v);
            }
            case UUID v -> {
                out.writeByte(8);
                out.writeLong(v.getMostSignificantBits());
                out.writeLong(v.getLeastSignificantBits());
            }
            case LocalDate v -> {
                out.writeByte(9);
                writeDate(out, v);
            }
            case LocalTime v -> {
                out.writeByte(10);
                writeTime(out, v);
            }
            case OffsetTime v -> {
                out.writeByte(11);
                writeTime(out, v.toLocalTime());
                out.writeInt(v.getOffset().getTotalSeconds());
            }
            case LocalDateTime v -> {
                out.writeByte(12);
                writeDate(out, v.toLocalDate());
                writeTime(out, v.toLocalTime());
            }
            case OffsetDateTime v -> writeTimestampTz(out, v, "");
            case ZonedDateTime v -> writeTimestampTz(out, v.toOffsetDateTime(), v.getZone() instanceof ZoneOffset ? "" : v.getZone().getId());
            case Timestamp v -> writeTimestampTz(out, v.toLocalDateTime().atOffset(ZoneOffset.ofTotalSeconds(-60 * v.getTimezoneOffset())), "");
            case Object[] v -> {
                out.writeByte(14);
                out.writeInt(v.length);
                for (Object item : v) {
                    write(out, item);
                }
            }
            case Struct v -> {
                out.writeByte(15);
                writeText(out, v.type);
                out.writeInt(v.values.length);
                for (int i = 0; i < v.values.length; i++) {
                    writeText(out, "f" + i);
                    write(out, v.values[i]);
                }
            }
            default -> throw new IllegalArgumentException(value.getClass().getName());
        }
    }

    private static void writeTimestampTz(DataOutputStream out, OffsetDateTime value, String zone) throws IOException {
        out.writeByte(13);
        writeDate(out, value.toLocalDate());
        writeTime(out, value.toLocalTime());
        out.writeInt(value.getOffset().getTotalSeconds());
        writeText(out, zone);
    }

    private static void writeDate(DataOutputStream out, LocalDate value) throws IOException {
        out.writeInt(value.getYear());
        out.writeByte(value.getMonthValue());
        out.writeByte(value.getDayOfMonth());
    }

    private static void writeTime(DataOutputStream out, LocalTime value) throws IOException {
        out.writeInt(value.toSecondOfDay());
        out.writeInt(value.getNano());
    }

    private static void writeText(DataOutputStream out, String value) throws IOException {
        writeBytes(out, value.getBytes(StandardCharsets.UTF_8));
    }

    private static void writeBytes(DataOutputStream out, byte[] value) throws IOException {
        out.writeInt(value.length);
        out.write(value);
    }

    private static void line(String... fields) {
        for (int i = 0; i < fields.length; i++) {
            OUT.print(i == 0 ? "" : "\t");
            OUT.print(fields[i].replace("\\", "\\\\").replace("\t", "\\t").replace("\n", "\\n").replace("\r", "\\r").replace("\0", "\\0"));
        }
        OUT.print('\n');
    }
}
