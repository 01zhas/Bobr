package bobr.bench;

import org.jkiss.dbeaver.model.DBPDataSource;
import org.jkiss.dbeaver.model.data.DBDContentStorage;
import org.jkiss.dbeaver.model.impl.data.formatters.BinaryFormatterHex;
import org.jkiss.dbeaver.model.impl.data.formatters.BinaryFormatterHexNative;
import org.jkiss.dbeaver.model.sql.SQLDialect;
import org.jkiss.dbeaver.tools.transfer.stream.StreamConsumerSettings;
import org.jkiss.dbeaver.tools.transfer.stream.StreamTransferUtils;
import org.openjdk.jmh.annotations.*;

import java.io.*;
import java.lang.invoke.MethodHandles;
import java.lang.invoke.VarHandle;
import java.lang.reflect.Proxy;
import java.nio.ByteOrder;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.HexFormat;
import java.util.Objects;
import java.util.Random;
import java.util.concurrent.TimeUnit;

/**
 * {@code formatter} runs the product class: Java or Rust, as set by -Dbobr.hex.mode.
 * {@code export*} is the full operation: read a stored BLOB, encode it, write it to a UTF-8 file.
 */
@State(Scope.Thread)
@OutputTimeUnit(TimeUnit.NANOSECONDS)
public class HexBench {
    static final HexFormat HEX = HexFormat.of().withUpperCase();

    static class HexFormatFormatter extends BinaryFormatterHex {
        @Override
        public String toString(byte[] bytes, int offset, int length) {
            return "0x" + HEX.formatHex(bytes, offset, offset + length);
        }
    }

    /** Best Java version found: a table with both digits of a byte in one short. */
    static class TableFormatter extends BinaryFormatterHex {
        static final VarHandle SHORTS = MethodHandles.byteArrayViewVarHandle(short[].class, ByteOrder.LITTLE_ENDIAN);
        static final short[] DIGITS = new short[256];

        static {
            byte[] hex = "0123456789ABCDEF".getBytes(StandardCharsets.ISO_8859_1);
            for (int i = 0; i < 256; i++) {
                DIGITS[i] = (short) (hex[i >> 4] | hex[i & 0xF] << 8);
            }
        }

        static String encode(byte[] bytes, int offset, int length) {
            Objects.checkFromIndexSize(offset, length, bytes.length);
            byte[] hex = new byte[Math.multiplyExact(length, 2)];
            for (int i = 0; i < length; i++) {
                SHORTS.set(hex, i * 2, DIGITS[bytes[offset + i] & 0xFF]);
            }
            return new String(hex, StandardCharsets.ISO_8859_1);
        }

        @Override
        public String toString(byte[] bytes, int offset, int length) {
            return "0x" + encode(bytes, offset, length);
        }
    }

    @Param({"16", "32", "256", "4096", "65536", "1048576"})
    int size;
    byte[] bytes;
    DBDContentStorage storage;
    DBPDataSource product;
    DBPDataSource hexFormat;
    DBPDataSource table;
    Path file;

    @Setup
    public void setup() throws IOException {
        bytes = new byte[size + 8];
        new Random(20261222).nextBytes(bytes);
        byte[] value = java.util.Arrays.copyOfRange(bytes, 8, bytes.length);
        storage = (DBDContentStorage) Proxy.newProxyInstance(HexBench.class.getClassLoader(), new Class[]{DBDContentStorage.class},
            (p, m, a) -> switch (m.getName()) {
                case "getContentStream" -> new ByteArrayInputStream(value);
                case "getContentLength" -> (long) value.length;
                default -> null;
            });
        product = dataSource(BinaryFormatterHexNative.INSTANCE);
        hexFormat = dataSource(new HexFormatFormatter());
        table = dataSource(new TableFormatter());
        file = Files.createTempFile("bobr-bench", ".sql");
        // The compared encoders must agree before they are timed
        if (!formatter().equals(hexFormat()) || !formatter().equals(table())) {
            throw new IllegalStateException("Different results");
        }
    }

    static DBPDataSource dataSource(BinaryFormatterHex formatter) {
        ClassLoader loader = HexBench.class.getClassLoader();
        Object dialect = Proxy.newProxyInstance(loader, new Class[]{SQLDialect.class}, (p, m, a) -> formatter);
        return (DBPDataSource) Proxy.newProxyInstance(loader, new Class[]{DBPDataSource.class}, (p, m, a) -> dialect);
    }

    @TearDown
    public void tearDown() throws IOException {
        Files.delete(file);
    }

    @Benchmark
    public String formatter() {
        return BinaryFormatterHex.INSTANCE.toString(bytes, 8, size);
    }

    @Benchmark
    public String hexFormat() {
        return HEX.formatHex(bytes, 8, 8 + size);
    }

    @Benchmark
    public String table() {
        return TableFormatter.encode(bytes, 8, size);
    }

    @Benchmark
    public void export() throws IOException {
        write(product);
    }

    @Benchmark
    public void exportHexFormat() throws IOException {
        write(hexFormat);
    }

    @Benchmark
    public void exportTable() throws IOException {
        write(table);
    }

    private void write(DBPDataSource dataSource) throws IOException {
        // Same writer chain as StreamTransferConsumer: PrintWriter over UTF-8 over a buffered file
        try (Writer out = new PrintWriter(new OutputStreamWriter(new BufferedOutputStream(new FileOutputStream(file.toFile()), 10000), StandardCharsets.UTF_8), true)) {
            StreamTransferUtils.writeBinaryData(storage, StreamConsumerSettings.LobEncoding.NATIVE, dataSource, out);
        }
    }
}
