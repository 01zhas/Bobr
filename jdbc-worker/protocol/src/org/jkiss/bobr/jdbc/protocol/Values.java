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
package org.jkiss.bobr.jdbc.protocol;

import org.jkiss.code.NotNull;
import org.jkiss.code.Nullable;

import java.io.ByteArrayOutputStream;
import java.io.DataOutputStream;
import java.io.IOException;
import java.io.UncheckedIOException;
import java.math.BigDecimal;
import java.math.BigInteger;
import java.nio.ByteBuffer;
import java.nio.CharBuffer;
import java.nio.charset.CharacterCodingException;
import java.nio.charset.StandardCharsets;
import java.time.LocalDate;
import java.time.LocalDateTime;
import java.time.LocalTime;
import java.time.OffsetDateTime;
import java.time.OffsetTime;
import java.time.ZoneOffset;
import java.time.ZonedDateTime;
import java.util.UUID;

/**
 * One cell of a page in the binary form of the Rust crate bobr-data: a tag byte and a big-endian
 * body. The tags are listed in rust/crates/bobr-data/README.md and must not be renumbered.
 * <p>
 * Dates and times have to be java.time values: java.sql.Timestamp would depend on the zone of the
 * worker. A value of another class, and text which UTF-8 cannot express, has to be sent as
 * {@link Opaque}.
 */
public final class Values {

    public record Struct(@NotNull String typeName, @NotNull String[] names, @NotNull Object[] values) {
    }

    /** A value of a type which the client cannot represent: it is shown and never edited. */
    public record Opaque(@NotNull String provider, @NotNull String typeName, @Nullable String text) {
    }

    /** A large object which stays with the driver: its number there and its beginning, byte[] or String. */
    public record Lob(long id, @Nullable Long length, @NotNull Object preview) {
    }

    private Values() {
    }

    @NotNull
    public static byte[] encode(@Nullable Object value) {
        ByteArrayOutputStream bytes = new ByteArrayOutputStream();
        try {
            write(new DataOutputStream(bytes), value);
        } catch (IOException e) {
            throw new UncheckedIOException(e);
        }
        return bytes.toByteArray();
    }

    private static void write(@NotNull DataOutputStream out, @Nullable Object value) throws IOException {
        if (value == null) {
            out.writeByte(0);
        } else if (value instanceof Boolean v) {
            out.writeByte(1);
            out.writeBoolean(v);
        } else if (value instanceof Long || value instanceof Integer || value instanceof Short || value instanceof Byte) {
            out.writeByte(2);
            out.writeLong(((Number) value).longValue());
        } else if (value instanceof BigInteger v) {
            write(out, new BigDecimal(v));
        } else if (value instanceof BigDecimal v) {
            out.writeByte(3);
            out.writeInt(v.scale());
            writeBytes(out, v.unscaledValue().toByteArray());
        } else if (value instanceof Float v) {
            out.writeByte(4);
            out.writeInt(Float.floatToRawIntBits(v));
        } else if (value instanceof Double v) {
            out.writeByte(5);
            out.writeLong(Double.doubleToRawLongBits(v));
        } else if (value instanceof String v) {
            out.writeByte(6);
            writeText(out, v);
        } else if (value instanceof byte[] v) {
            out.writeByte(7);
            writeBytes(out, v);
        } else if (value instanceof UUID v) {
            out.writeByte(8);
            out.writeLong(v.getMostSignificantBits());
            out.writeLong(v.getLeastSignificantBits());
        } else if (value instanceof LocalDate v) {
            out.writeByte(9);
            writeDate(out, v);
        } else if (value instanceof LocalTime v) {
            out.writeByte(10);
            writeTime(out, v);
        } else if (value instanceof OffsetTime v) {
            out.writeByte(11);
            writeTime(out, v.toLocalTime());
            out.writeInt(v.getOffset().getTotalSeconds());
        } else if (value instanceof LocalDateTime v) {
            out.writeByte(12);
            writeDate(out, v.toLocalDate());
            writeTime(out, v.toLocalTime());
        } else if (value instanceof OffsetDateTime v) {
            writeZoned(out, v, "");
        } else if (value instanceof ZonedDateTime v) {
            writeZoned(out, v.toOffsetDateTime(), v.getZone() instanceof ZoneOffset ? "" : v.getZone().getId());
        } else if (value instanceof Object[] v) {
            out.writeByte(14);
            out.writeInt(v.length);
            for (Object item : v) {
                write(out, item);
            }
        } else if (value instanceof Struct v) {
            out.writeByte(15);
            writeText(out, v.typeName());
            out.writeInt(v.names().length);
            for (int i = 0; i < v.names().length; i++) {
                writeText(out, v.names()[i]);
                write(out, v.values()[i]);
            }
        } else if (value instanceof Opaque v) {
            out.writeByte(16);
            writeText(out, v.provider());
            writeText(out, v.typeName());
            out.writeBoolean(v.text() != null);
            if (v.text() != null) {
                writeText(out, v.text());
            }
        } else if (value instanceof Lob v) {
            out.writeByte(17);
            out.writeLong(v.id());
            out.writeBoolean(v.length() != null);
            if (v.length() != null) {
                out.writeLong(v.length());
            }
            if (v.preview() instanceof String text) {
                out.writeByte(1);
                writeText(out, text);
            } else {
                out.writeByte(0);
                writeBytes(out, (byte[]) v.preview());
            }
        } else {
            throw new IllegalArgumentException("No form for " + value.getClass().getName());
        }
    }

    private static void writeZoned(@NotNull DataOutputStream out, @NotNull OffsetDateTime value, @NotNull String zone) throws IOException {
        out.writeByte(13);
        writeDate(out, value.toLocalDate());
        writeTime(out, value.toLocalTime());
        out.writeInt(value.getOffset().getTotalSeconds());
        writeText(out, zone);
    }

    private static void writeDate(@NotNull DataOutputStream out, @NotNull LocalDate value) throws IOException {
        out.writeInt(value.getYear());
        out.writeByte(value.getMonthValue());
        out.writeByte(value.getDayOfMonth());
    }

    private static void writeTime(@NotNull DataOutputStream out, @NotNull LocalTime value) throws IOException {
        out.writeInt(value.toSecondOfDay());
        out.writeInt(value.getNano());
    }

    /** A lone surrogate is refused, not replaced. */
    private static void writeText(@NotNull DataOutputStream out, @NotNull String value) throws IOException {
        try {
            ByteBuffer utf8 = StandardCharsets.UTF_8.newEncoder().encode(CharBuffer.wrap(value));
            out.writeInt(utf8.remaining());
            out.write(utf8.array(), 0, utf8.remaining());
        } catch (CharacterCodingException e) {
            throw new IllegalArgumentException("The text has a lone surrogate", e);
        }
    }

    private static void writeBytes(@NotNull DataOutputStream out, @NotNull byte[] value) throws IOException {
        out.writeInt(value.length);
        out.write(value);
    }
}
