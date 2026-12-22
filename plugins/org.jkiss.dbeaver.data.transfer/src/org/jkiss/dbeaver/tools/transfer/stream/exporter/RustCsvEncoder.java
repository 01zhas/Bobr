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
package org.jkiss.dbeaver.tools.transfer.stream.exporter;

import org.jkiss.code.NotNull;
import org.jkiss.code.Nullable;
import org.jkiss.dbeaver.utils.RustLibrary;

import java.lang.foreign.FunctionDescriptor;
import java.lang.foreign.Linker;
import java.lang.foreign.MemorySegment;
import java.lang.foreign.ValueLayout;
import java.lang.invoke.MethodHandle;

/**
 * Calls the Rust CSV encoder through the Java FFM API.
 */
final class RustCsvEncoder {

    private static final MethodHandle ENCODE;
    private static final Throwable LOAD_ERROR;

    static {
        MethodHandle encode = null;
        Throwable error = null;
        try {
            encode = link();
        } catch (RuntimeException | LinkageError e) {
            error = e;
        }
        ENCODE = encode;
        LOAD_ERROR = error;
    }

    private RustCsvEncoder() {
    }

    /**
     * Returns the reason why the library can't be used, or null if it is ready.
     */
    @Nullable
    static Throwable getLoadError() {
        return LOAD_ERROR;
    }

    /**
     * Encodes the first {@code cells} cells and returns the length of the result.
     * The layout is described in {@code rust/crates/bobr-ffi/src/lib.rs}.
     */
    static int encode(
        @NotNull char[] chars,
        int length,
        @NotNull int[] ends,
        @NotNull byte[] flags,
        int cells,
        @NotNull char[] settings,
        @NotNull int[] settingEnds,
        @NotNull char[] out
    ) {
        return call(ENCODE, chars, length, ends, flags, cells, settings, settingEnds, out);
    }

    private static int call(
        @NotNull MethodHandle encode,
        @NotNull char[] chars,
        int length,
        @NotNull int[] ends,
        @NotNull byte[] flags,
        int cells,
        @NotNull char[] settings,
        @NotNull int[] settingEnds,
        @NotNull char[] out
    ) {
        long result;
        try {
            // asSlice checks the lengths before any address reaches the native code
            result = (long) encode.invokeExact(
                MemorySegment.ofArray(chars).asSlice(0, (long) length * Character.BYTES), (long) length,
                MemorySegment.ofArray(ends).asSlice(0, (long) cells * Integer.BYTES),
                MemorySegment.ofArray(flags).asSlice(0, cells), (long) cells,
                MemorySegment.ofArray(settings), MemorySegment.ofArray(settingEnds),
                MemorySegment.ofArray(out), (long) out.length);
        } catch (RuntimeException | Error e) {
            throw e;
        } catch (Throwable e) {
            throw new IllegalStateException("Unexpected error in Rust CSV encoder", e);
        }
        if (result < 0 || result > out.length) {
            throw new IllegalStateException("Rust CSV encoder failed with code " + result);
        }
        return (int) result;
    }

    @NotNull
    private static MethodHandle link() {
        // size_t is 64 bit on the only supported platform. Heap access lets Rust use Java arrays without a copy.
        MethodHandle encode = RustLibrary.link(
            "bobr_csv_encode_block",
            FunctionDescriptor.of(
                ValueLayout.JAVA_LONG,
                ValueLayout.ADDRESS, ValueLayout.JAVA_LONG,
                ValueLayout.ADDRESS,
                ValueLayout.ADDRESS, ValueLayout.JAVA_LONG,
                ValueLayout.ADDRESS, ValueLayout.ADDRESS,
                ValueLayout.ADDRESS, ValueLayout.JAVA_LONG),
            Linker.Option.critical(true));

        // One cell with the text =" that needs an apostrophe and quotes. The settings are the quote, comma and line feed.
        char[] out = new char[12];
        int length = call(
            encode, new char[]{'=', '"'}, 2, new int[]{2}, new byte[]{CsvBlock.CHECK_FORMULA | CsvBlock.ROW_END}, 1,
            new char[]{'"', ',', '\n'}, new int[]{1, 2, 3, 3}, out);
        String text = new String(out, 0, length);
        if (!"\"'=\"\"\"\n".equals(text)) {
            throw new IllegalStateException("Self-test failed: " + text);
        }
        return encode;
    }
}
