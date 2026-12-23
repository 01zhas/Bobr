import java.nio.ByteBuffer;
import java.nio.charset.StandardCharsets;
import java.text.MessageFormat;
import java.time.*;
import java.time.format.DateTimeFormatter;
import java.util.*;

/**
 * Records what the attribute transformers of DBeaver show. The bodies are those of
 * {@code org.jkiss.dbeaver.model.impl.data.transformers.*}, copied because the classes need the
 * whole OSGi model to load.
 * {@code java -Duser.language=en RecordTransforms.java > transforms.tsv}
 */
public class RecordTransforms {
    public static void main(String[] args) {
        for (long v : new long[] {0, 1, 255, -255, 8, 4294967296L, Long.MAX_VALUE, Long.MIN_VALUE + 1}) {
            for (int radix : new int[] {2, 8, 10, 16, 32}) {
                for (boolean prefix : new boolean[] {false, true}) {
                    for (boolean unsigned : new boolean[] {false, true}) {
                        out("org.jkiss.dbeaver.core.RadixAttributeTransformer",
                            "radix=" + radix + ";prefix=" + prefix + ";unsigned=" + unsigned, "i:" + v,
                            radix(v, radix, 32, prefix, unsigned));
                    }
                }
            }
        }
        out("org.jkiss.dbeaver.core.RadixAttributeTransformer", "radix=2;bits=4", "i:255", radix(255, 2, 4, false, false));
        String epoch = "org.jkiss.dbeaver.core.EpochTimeAttributeTransformer";
        String[][] units = {
            {"seconds", "0", "1700000000", "-1"},
            {"milliseconds", "0", "1700000000123", "-1"},
            {"microseconds", "1700000000000123", "-1"},
            {"nanoseconds", "1700000000000000123"},
            {"dotnet", "638000000000000000", "621355967999999999"},
            {"w32filetime", "133000000000000001"},
            {"oadate", "45000", "25569"},
            {"sqliteJulian", "2460000", "2440587"}};
        for (String[] unit : units) {
            for (int i = 1; i < unit.length; i++) {
                for (String zone : new String[] {"UTC", "Asia/Almaty", "+03:00"}) {
                    out(epoch, "unit=" + unit[0] + ";zoneId=" + zone, "i:" + unit[i],
                        epoch(Long.parseLong(unit[i]), unit[0], ZoneId.of(zone)));
                }
            }
        }
        for (long v : new long[] {0, 1, 2, -1, 256, 257}) {
            out("boolean", "", "i:" + v, Boolean.toString(Long.valueOf(v).byteValue() != 0));
        }
        byte[] uuid = new byte[16];
        for (int i = 0; i < 16; i++) {
            uuid[i] = (byte) (i * 17);
        }
        String hex = "00112233445566778899aabbccddeeff";
        for (String type : new String[] {"Version1", "Version2", "Ordered"}) {
            for (String cased : new String[] {"Lower case", "Upper case"}) {
                String text = uuid(uuid, type).toString();
                out("org.jkiss.dbeaver.core.UUIDAttributeTransformer", "type=" + type + ";case=" + cased, "b:" + hex,
                    cased.equals("Upper case") ? text.toUpperCase(Locale.ENGLISH) : text);
            }
        }
        for (String type : new String[] {"byte", "short", "int", "long", "float", "double"}) {
            for (String text : new String[] {"1", "+5", "-7", "300", "1.5", "1e10", "abc", "1234567.125", "0.0001"}) {
                out("org.jkiss.dbeaver.core.NumericAttributeTransformer", "type=" + type, "t:" + text, numeric(text, type));
            }
        }
        String url = "org.jkiss.dbeaver.core.URLAttributeTransformer";
        for (String pattern : new String[] {"http://${value}", "https://x.test/a?q=${value}&r=''", "'${value}'=${value}"}) {
            out(url, "pattern=" + pattern, "t:host/a b", url("host/a b", pattern));
            out(url, "pattern=" + pattern, "i:1234567", url(1234567L, pattern));
        }
    }

    static void out(String id, String options, String value, String shown) {
        System.out.println(id + "\t" + options + "\t" + value + "\t" + shown);
    }

    static String radix(long longValue, int radix, int bits, boolean showPrefix, boolean unsigned) {
        final String strValue;
        final StringBuilder sb = new StringBuilder();
        if (unsigned || longValue >= 0) {
            strValue = Long.toUnsignedString(longValue, radix).toUpperCase(Locale.ENGLISH);
        } else {
            strValue = Long.toString(longValue, radix).substring(1).toUpperCase(Locale.ENGLISH);
            sb.append("-");
        }
        if (showPrefix) {
            if (radix == 16) {
                sb.append("0x");
            } else if (radix == 8) {
                sb.append("0");
            } else if (radix == 2) {
                sb.append("0b");
            }
        }
        if (radix == 2) {
            sb.append(strValue, 0, Math.max(1, Math.min(strValue.length(), bits)));
        } else {
            sb.append(strValue);
        }
        return sb.toString();
    }

    static String epoch(long value, String unit, ZoneId zone) {
        Instant instant = switch (unit) {
            case "seconds" -> Instant.ofEpochSecond(value);
            case "milliseconds" -> Instant.ofEpochMilli(value);
            case "microseconds" -> Instant.ofEpochSecond(value / 1_000_000, value % 1_000_000);
            case "nanoseconds" -> Instant.ofEpochSecond(value / 1_000_000_000, value % 1_000_000_000);
            case "dotnet" -> ticks(value, 621_355_968_000_000_000L);
            case "w32filetime" -> ticks(value, 116_444_736_000_000_000L);
            case "oadate" -> days(value, 25569.0);
            default -> days(value, 2440587.5);
        };
        String fraction = switch (unit) {
            case "seconds" -> "";
            case "milliseconds" -> ".SSS";
            case "microseconds" -> ".nnnnnn";
            case "nanoseconds", "oadate" -> ".nnnnnnnnn";
            case "sqliteJulian" -> ".nnnnn";
            default -> ".nnnnnnn";
        };
        return DateTimeFormatter.ofPattern("yyyy-MM-dd HH:mm:ss" + fraction, Locale.ENGLISH)
            .format(ZonedDateTime.ofInstant(instant, zone));
    }

    static Instant ticks(long raw, long offset) {
        long since = raw - offset;
        return Instant.ofEpochSecond(since / 10_000_000, since % 10_000_000 * 100);
    }

    static Instant days(double raw, double offset) {
        double since = raw - offset;
        long whole = (long) since;
        long nanos = (long) ((since - whole) * 86400 * 1_000_000_000);
        return Instant.ofEpochSecond(whole * 86400, nanos);
    }

    static UUID uuid(byte[] bytes, String type) {
        int[] order = switch (type) {
            case "Ordered" -> new int[] {4, 5, 6, 7, 2, 3, 0, 1, 8, 9, 10, 11, 12, 13, 14, 15};
            case "Version2" -> new int[] {3, 2, 1, 0, 5, 4, 7, 6, 8, 9, 10, 11, 12, 13, 14, 15};
            default -> new int[] {0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15};
        };
        ByteBuffer buffer = ByteBuffer.allocate(16);
        for (int i : order) {
            buffer.put(bytes[i]);
        }
        buffer.flip();
        return new UUID(buffer.getLong(), buffer.getLong());
    }

    static String numeric(String value, String type) {
        try {
            return String.valueOf(switch (type) {
                case "byte" -> (Object) Byte.valueOf(value);
                case "short" -> (Object) Short.valueOf(value);
                case "int" -> (Object) Integer.valueOf(value);
                case "long" -> (Object) Long.valueOf(value);
                case "float" -> (Object) Float.valueOf(value);
                default -> (Object) Double.valueOf(value);
            });
        } catch (NumberFormatException e) {
            return value;
        }
    }

    static String url(Object value, String pattern) {
        return new MessageFormat(pattern.replace("${value}", "{0}"), Locale.ENGLISH).format(new Object[] {value});
    }
}
