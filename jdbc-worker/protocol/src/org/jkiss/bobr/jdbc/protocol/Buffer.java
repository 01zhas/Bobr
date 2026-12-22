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

import java.io.ByteArrayOutputStream;
import java.util.Arrays;

/**
 * A {@link ByteArrayOutputStream} of one thread. Frames and cells are written byte by byte, and the
 * lock of the original took much of the time of a large result.
 */
final class Buffer extends ByteArrayOutputStream {
    Buffer(int size) {
        super(size);
    }

    @Override
    public void write(int b) {
        ensure(1);
        buf[count++] = (byte) b;
    }

    @Override
    public void write(@NotNull byte[] bytes, int offset, int length) {
        ensure(length);
        System.arraycopy(bytes, offset, buf, count, length);
        count += length;
    }

    private void ensure(int more) {
        if (more > buf.length - count) {
            buf = Arrays.copyOf(buf, Math.max(buf.length * 2, Math.addExact(count, more)));
        }
    }
}
