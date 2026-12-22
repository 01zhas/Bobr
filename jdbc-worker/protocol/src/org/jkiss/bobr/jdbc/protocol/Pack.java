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
import java.io.DataInputStream;
import java.io.DataOutputStream;
import java.io.EOFException;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.nio.ByteBuffer;
import java.nio.charset.CharacterCodingException;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.List;

/**
 * The part of MessagePack which the channel uses, and its frames. The worker takes no library for
 * it: null, Boolean, Long, Float, Double, String, byte[] and List are all it sends and reads.
 */
public final class Pack {
    /** Largest payload of a frame. */
    public static final int MAX_FRAME = 16 << 20;
    private static final int MAX_DEPTH = 64;

    private Pack() {
    }

    /** Writes one frame: a big-endian length and the value. */
    public static void writeFrame(@NotNull OutputStream out, @Nullable Object value) throws IOException {
        byte[] payload = encode(value);
        if (payload.length > MAX_FRAME) {
            throw new IOException("The message is larger than a frame may be");
        }
        DataOutputStream data = new DataOutputStream(out);
        data.writeInt(payload.length);
        data.write(payload);
        data.flush();
    }

    /** Returns the value of the next frame, or null when the channel was closed between two frames. */
    @Nullable
    public static Object readFrame(@NotNull InputStream in) throws IOException {
        DataInputStream data = new DataInputStream(in);
        int first = data.read();
        if (first < 0) {
            return null;
        }
        byte[] rest = new byte[3];
        data.readFully(rest);
        int length = first << 24 | (rest[0] & 0xff) << 16 | (rest[1] & 0xff) << 8 | rest[2] & 0xff;
        if (length < 0 || length > MAX_FRAME) {
            throw new IOException("The frame is longer than the limit");
        }
        byte[] payload = new byte[length];
        data.readFully(payload);
        return decode(payload);
    }

    @NotNull
    public static byte[] encode(@Nullable Object value) throws IOException {
        ByteArrayOutputStream bytes = new ByteArrayOutputStream();
        write(new DataOutputStream(bytes), value);
        return bytes.toByteArray();
    }

    /** Integers take their shortest form, as the Rust side writes them. */
    private static void write(@NotNull DataOutputStream out, @Nullable Object value) throws IOException {
        if (value == null) {
            out.writeByte(0xc0);
        } else if (value instanceof Boolean b) {
            out.writeByte(b ? 0xc3 : 0xc2);
        } else if (value instanceof Long || value instanceof Integer || value instanceof Short || value instanceof Byte) {
            writeInteger(out, ((Number) value).longValue());
        } else if (value instanceof Float f) {
            out.writeByte(0xca);
            out.writeInt(Float.floatToRawIntBits(f));
        } else if (value instanceof Double d) {
            out.writeByte(0xcb);
            out.writeLong(Double.doubleToRawLongBits(d));
        } else if (value instanceof String s) {
            byte[] utf8 = s.getBytes(StandardCharsets.UTF_8);
            if (utf8.length < 32) {
                out.writeByte(0xa0 | utf8.length);
            } else {
                writeLength(out, utf8.length, 0xd9);
            }
            out.write(utf8);
        } else if (value instanceof byte[] b) {
            writeLength(out, b.length, 0xc4);
            out.write(b);
        } else if (value instanceof List<?> list) {
            int size = list.size();
            if (size < 16) {
                out.writeByte(0x90 | size);
            } else if (size <= 0xffff) {
                out.writeByte(0xdc);
                out.writeShort(size);
            } else {
                out.writeByte(0xdd);
                out.writeInt(size);
            }
            for (Object item : list) {
                write(out, item);
            }
        } else {
            throw new IOException("The channel does not carry " + value.getClass().getName());
        }
    }

    private static void writeInteger(@NotNull DataOutputStream out, long v) throws IOException {
        if (v >= -32 && v < 128) {
            out.writeByte((int) v);
        } else if (v >= 0) {
            if (v <= 0xff) {
                out.writeByte(0xcc);
                out.writeByte((int) v);
            } else if (v <= 0xffff) {
                out.writeByte(0xcd);
                out.writeShort((int) v);
            } else if (v <= 0xffff_ffffL) {
                out.writeByte(0xce);
                out.writeInt((int) v);
            } else {
                out.writeByte(0xcf);
                out.writeLong(v);
            }
        } else if (v >= Byte.MIN_VALUE) {
            out.writeByte(0xd0);
            out.writeByte((int) v);
        } else if (v >= Short.MIN_VALUE) {
            out.writeByte(0xd1);
            out.writeShort((int) v);
        } else if (v >= Integer.MIN_VALUE) {
            out.writeByte(0xd2);
            out.writeInt((int) v);
        } else {
            out.writeByte(0xd3);
            out.writeLong(v);
        }
    }

    /** Length of a string or of binary data: one, two or four bytes after the marker. */
    private static void writeLength(@NotNull DataOutputStream out, int length, int marker) throws IOException {
        if (length <= 0xff) {
            out.writeByte(marker);
            out.writeByte(length);
        } else if (length <= 0xffff) {
            out.writeByte(marker + 1);
            out.writeShort(length);
        } else {
            out.writeByte(marker + 2);
            out.writeInt(length);
        }
    }

    /** Reads exactly one value. A cut value, bytes after it and unused types are errors. */
    @Nullable
    public static Object decode(@NotNull byte[] payload) throws IOException {
        ByteBuffer in = ByteBuffer.wrap(payload);
        try {
            Object value = read(in, 0);
            if (in.hasRemaining()) {
                throw new IOException("The frame has bytes after its message");
            }
            return value;
        } catch (java.nio.BufferUnderflowException e) {
            throw new EOFException("The frame is not a complete MessagePack value");
        }
    }

    @Nullable
    private static Object read(@NotNull ByteBuffer in, int depth) throws IOException {
        int marker = in.get() & 0xff;
        if (marker < 0x80 || marker >= 0xe0) {
            return (long) (byte) marker;
        }
        if (marker >= 0xa0 && marker < 0xc0) {
            return text(in, marker & 0x1f);
        }
        if (marker >= 0x90 && marker < 0xa0) {
            return list(in, marker & 0x0f, depth);
        }
        return switch (marker) {
            case 0xc0 -> null;
            case 0xc2 -> false;
            case 0xc3 -> true;
            case 0xc4 -> bytes(in, in.get() & 0xff);
            case 0xc5 -> bytes(in, in.getShort() & 0xffff);
            case 0xc6 -> bytes(in, in.getInt());
            case 0xca -> in.getFloat();
            case 0xcb -> in.getDouble();
            case 0xcc -> (long) (in.get() & 0xff);
            case 0xcd -> (long) (in.getShort() & 0xffff);
            case 0xce -> in.getInt() & 0xffff_ffffL;
            case 0xcf -> unsigned(in.getLong());
            case 0xd0 -> (long) in.get();
            case 0xd1 -> (long) in.getShort();
            case 0xd2 -> (long) in.getInt();
            case 0xd3 -> in.getLong();
            case 0xd9 -> text(in, in.get() & 0xff);
            case 0xda -> text(in, in.getShort() & 0xffff);
            case 0xdb -> text(in, in.getInt());
            case 0xdc -> list(in, in.getShort() & 0xffff, depth);
            case 0xdd -> list(in, in.getInt(), depth);
            default -> throw new IOException("The message has a MessagePack type which is not used");
        };
    }

    @NotNull
    private static Long unsigned(long v) throws IOException {
        if (v < 0) {
            throw new IOException("The integer is too large");
        }
        return v;
    }

    /** A declared length is checked against what is there before any memory is taken. */
    @NotNull
    private static byte[] bytes(@NotNull ByteBuffer in, int length) throws IOException {
        if (length < 0 || length > in.remaining()) {
            throw new EOFException("The frame is not a complete MessagePack value");
        }
        byte[] bytes = new byte[length];
        in.get(bytes);
        return bytes;
    }

    @NotNull
    private static String text(@NotNull ByteBuffer in, int length) throws IOException {
        try {
            return StandardCharsets.UTF_8.newDecoder().decode(ByteBuffer.wrap(bytes(in, length))).toString();
        } catch (CharacterCodingException e) {
            throw new IOException("The text is not UTF-8", e);
        }
    }

    @NotNull
    private static List<Object> list(@NotNull ByteBuffer in, int size, int depth) throws IOException {
        if (size < 0 || size > in.remaining() || depth >= MAX_DEPTH) {
            throw new IOException("The array is too long or too deep");
        }
        List<Object> list = new ArrayList<>(size);
        for (int i = 0; i < size; i++) {
            list.add(read(in, depth + 1));
        }
        return list;
    }
}
