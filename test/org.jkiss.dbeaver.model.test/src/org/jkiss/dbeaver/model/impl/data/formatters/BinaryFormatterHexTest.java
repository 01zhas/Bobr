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
package org.jkiss.dbeaver.model.impl.data.formatters;

import org.jkiss.code.NotNull;
import org.jkiss.dbeaver.ModelPreferences;
import org.jkiss.dbeaver.ext.oracle.data.OracleBinaryFormatter;
import org.jkiss.dbeaver.model.DBPDataSource;
import org.jkiss.dbeaver.model.DBPDataSourceContainer;
import org.jkiss.dbeaver.model.DBValueFormatting;
import org.jkiss.dbeaver.model.data.DBDDisplayFormat;
import org.jkiss.dbeaver.model.preferences.DBPPreferenceStore;
import org.jkiss.dbeaver.model.sql.SQLDialect;
import org.jkiss.junit.DBeaverUnitTest;
import org.junit.jupiter.api.Assertions;
import org.junit.jupiter.api.Test;

import java.util.Arrays;
import java.util.Locale;
import java.util.Random;
import java.util.stream.IntStream;

import static org.mockito.Mockito.mock;
import static org.mockito.Mockito.when;

/**
 * Fixes the behavior of hex encoding that any other implementation must keep.
 */
public class BinaryFormatterHexTest extends DBeaverUnitTest {

    private static final byte[] SAMPLE = {0x00, 0x0A, (byte) 0xFF, 0x01};

    @Test
    public void encodesEveryByteValueInUpperCaseWithoutSeparators() {
        byte[] bytes = new byte[256];
        for (int i = 0; i < bytes.length; i++) {
            bytes[i] = (byte) i;
        }
        String hex = encode(bytes, 0, bytes.length);
        Assertions.assertEquals(reference(bytes, 0, bytes.length), hex);
        Assertions.assertTrue(hex.startsWith("000102") && hex.endsWith("FDFEFF"));
    }

    @Test
    public void encodesOnlyRequestedRange() {
        Assertions.assertEquals("0AFF", encode(SAMPLE, 1, 2));
        Assertions.assertEquals("FF01", encode(SAMPLE, 2, 2));
        Assertions.assertEquals("000AFF01", encode(SAMPLE, 0, 4));
    }

    @Test
    public void subclassesOnlyWrapTheDigits() {
        Assertions.assertEquals("0x0AFF", BinaryFormatterHexNative.INSTANCE.toString(SAMPLE, 1, 2));
        Assertions.assertEquals("x'0AFF'", BinaryFormatterHexString.INSTANCE.toString(SAMPLE, 1, 2));
        Assertions.assertEquals("'0AFF'", OracleBinaryFormatter.INSTANCE.toString(SAMPLE, 1, 2));
        Assertions.assertEquals("0x", BinaryFormatterHexNative.INSTANCE.toString(SAMPLE, 0, 0));
    }

    @Test
    public void emptyRangeIsNotValidated() {
        Assertions.assertEquals("", encode(new byte[0], 0, 0));
        Assertions.assertEquals("", encode(SAMPLE, SAMPLE.length, 0));
        // The loop never runs, so neither the offset nor the array is looked at
        Assertions.assertEquals("", encode(SAMPLE, -1, 0));
        Assertions.assertEquals("", encode(SAMPLE, 100, 0));
        Assertions.assertEquals("", encode(null, 0, 0));
    }

    @Test
    public void invalidRangeKeepsExceptionTypes() {
        Assertions.assertThrows(ArrayIndexOutOfBoundsException.class, () -> encode(SAMPLE, 0, 5));
        Assertions.assertThrows(ArrayIndexOutOfBoundsException.class, () -> encode(SAMPLE, 3, 2));
        Assertions.assertThrows(ArrayIndexOutOfBoundsException.class, () -> encode(SAMPLE, -1, 2));
        Assertions.assertThrows(ArrayIndexOutOfBoundsException.class, () -> encode(SAMPLE, Integer.MAX_VALUE, 2));
        Assertions.assertThrows(NegativeArraySizeException.class, () -> encode(SAMPLE, 0, -1));
        // length * 2 overflows int
        Assertions.assertThrows(NegativeArraySizeException.class, () -> encode(SAMPLE, 0, 1 << 30));
        Assertions.assertThrows(NullPointerException.class, () -> encode(null, 0, 1));
    }

    @Test
    public void encodesRandomRanges() {
        Random random = new Random(20261222);
        byte[] bytes = new byte[1024];
        for (int i = 0; i < 5000; i++) {
            random.nextBytes(bytes);
            int offset = random.nextInt(bytes.length);
            int length = random.nextInt(bytes.length - offset + 1);
            byte[] before = bytes.clone();
            Assertions.assertEquals(
                reference(bytes, offset, length),
                encode(bytes, offset, length),
                () -> "offset " + offset + ", length " + length);
            Assertions.assertArrayEquals(before, bytes, "The source must not change");
        }
    }

    @Test
    public void encodesLargeBuffers() {
        // The sizes are around 1 MiB blocks and end exactly at the end of the array
        for (int length : new int[]{(1 << 20) - 1, 1 << 20, (1 << 20) + 1, 5 * (1 << 20) + 3}) {
            byte[] bytes = new byte[length + 7];
            new Random(length).nextBytes(bytes);
            Assertions.assertEquals(reference(bytes, 7, length), encode(bytes, 7, length));
        }
    }

    @Test
    public void isSafeForParallelCalls() {
        IntStream.range(0, 2000).parallel().forEach(seed -> {
            byte[] bytes = new byte[1 + seed * 7];
            new Random(seed).nextBytes(bytes);
            Assertions.assertEquals(reference(bytes, 0, bytes.length), encode(bytes, 0, bytes.length));
        });
    }

    @Test
    public void gridValueIsCutToPreferenceLimit() {
        DBPPreferenceStore store = mock(DBPPreferenceStore.class);
        when(store.getString(ModelPreferences.RESULT_SET_BINARY_PRESENTATION)).thenReturn("hex");
        when(store.getInt(ModelPreferences.RESULT_SET_BINARY_STRING_MAX_LEN)).thenReturn(2);
        DBPDataSourceContainer container = mock(DBPDataSourceContainer.class);
        when(container.getPreferenceStore()).thenReturn(store);
        SQLDialect dialect = mock(SQLDialect.class);
        when(dialect.getNativeBinaryFormatter()).thenReturn(BinaryFormatterHexNative.INSTANCE);
        DBPDataSource dataSource = mock(DBPDataSource.class);
        when(dataSource.getContainer()).thenReturn(container);
        when(dataSource.getSQLDialect()).thenReturn(dialect);

        Assertions.assertEquals("000A...", DBValueFormatting.formatBinaryString(dataSource, SAMPLE, DBDDisplayFormat.UI));
        Assertions.assertEquals("0x000AFF01", DBValueFormatting.formatBinaryString(dataSource, SAMPLE, DBDDisplayFormat.NATIVE));
    }

    @Test
    public void decodingIsNotStrict() {
        Assertions.assertArrayEquals(Arrays.copyOf(SAMPLE, 3), BinaryFormatterHex.INSTANCE.toBytes("000aFF"));
        // The last digit of an odd string is dropped
        Assertions.assertArrayEquals(new byte[]{0x0A}, BinaryFormatterHex.INSTANCE.toBytes("0AF"));
        // Character.digit returns -1 for a bad digit and the result is still used
        Assertions.assertArrayEquals(new byte[]{(byte) ((-1 << 4) - 1)}, BinaryFormatterHex.INSTANCE.toBytes("ZZ"));
        Assertions.assertArrayEquals(new byte[]{0x0A}, BinaryFormatterHexNative.INSTANCE.toBytes("0x0A"));
    }

    private static String encode(byte[] bytes, int offset, int length) {
        return BinaryFormatterHex.INSTANCE.toString(bytes, offset, length);
    }

    /**
     * Independent and slow on purpose.
     */
    @NotNull
    private static String reference(@NotNull byte[] bytes, int offset, int length) {
        StringBuilder hex = new StringBuilder(length * 2);
        for (int i = offset; i < offset + length; i++) {
            int value = bytes[i] & 0xFF;
            hex.append(Character.forDigit(value >> 4, 16)).append(Character.forDigit(value & 0xF, 16));
        }
        return hex.toString().toUpperCase(Locale.ROOT);
    }
}
