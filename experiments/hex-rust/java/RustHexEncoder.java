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
import org.jkiss.code.Nullable;

import java.io.IOException;
import java.io.InputStream;
import java.lang.foreign.Arena;
import java.lang.foreign.FunctionDescriptor;
import java.lang.foreign.Linker;
import java.lang.foreign.MemorySegment;
import java.lang.foreign.SymbolLookup;
import java.lang.foreign.ValueLayout;
import java.lang.invoke.MethodHandle;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;

/**
 * Calls the Rust hex encoder through the Java FFM API.
 * <p>
 * The library comes from one of two places: the directory in {@link #LIBRARY_DIR_PROPERTY} when it is set,
 * otherwise {@code /native/<platform>/} in this bundle or its fragment. Nothing is searched in system paths.
 */
final class RustHexEncoder {

    static final String LIBRARY_DIR_PROPERTY = "bobr.native.dir";

    private static final int ABI_VERSION = 1;
    private static final int OK = 0;
    private static final String PLATFORM = "linux-x86_64";
    private static final String LIBRARY_NAME = "libbobr_hex.so";
    /**
     * A critical call holds back the garbage collector, so one call never gets more input than this.
     */
    private static final int MAX_CHUNK = 1024 * 1024;
    /**
     * Largest input whose hex string still fits a Java array.
     */
    private static final int MAX_LENGTH = (Integer.MAX_VALUE - 8) / 2;

    private static final MethodHandle ENCODE;
    private static final Throwable LOAD_ERROR;

    static {
        MethodHandle encode = null;
        Throwable error = null;
        try {
            encode = load();
        } catch (IOException | RuntimeException | LinkageError e) {
            error = e;
        }
        ENCODE = encode;
        LOAD_ERROR = error;
    }

    private RustHexEncoder() {
    }

    /**
     * Returns the reason why the library can't be used, or null if it is ready.
     */
    @Nullable
    static Throwable getLoadError() {
        return LOAD_ERROR;
    }

    /**
     * Tells if the range is valid and not empty. Any other range belongs to the Java code, which keeps the old exceptions.
     */
    static boolean accepts(@Nullable byte[] bytes, int offset, int length) {
        return bytes != null && length > 0 && length <= MAX_LENGTH && offset >= 0 && length <= bytes.length - offset;
    }

    @NotNull
    static String encode(@NotNull byte[] bytes, int offset, int length) {
        if (ENCODE == null) {
            throw new IllegalStateException("Rust hex encoder is not available", LOAD_ERROR);
        }
        if (!accepts(bytes, offset, length)) {
            throw new IllegalArgumentException("Range is not supported by Rust hex encoder");
        }
        byte[] hex = new byte[length * 2];
        for (int done = 0; done < length; ) {
            int chunk = Math.min(length - done, MAX_CHUNK);
            int code = call(ENCODE, bytes, offset + done, chunk, hex, done * 2);
            if (code != OK) {
                throw new IllegalStateException("Rust hex encoder failed with code " + code);
            }
            done += chunk;
        }
        return new String(hex, StandardCharsets.ISO_8859_1);
    }

    private static int call(
        @NotNull MethodHandle encode,
        @NotNull byte[] src,
        int srcOffset,
        int length,
        @NotNull byte[] dst,
        int dstOffset
    ) {
        // asSlice checks the bounds before any address reaches the native code
        MemorySegment in = MemorySegment.ofArray(src).asSlice(srcOffset, length);
        MemorySegment out = MemorySegment.ofArray(dst).asSlice(dstOffset, length * 2L);
        try {
            return (int) encode.invokeExact(in, (long) length, out, length * 2L);
        } catch (RuntimeException | Error e) {
            throw e;
        } catch (Throwable e) {
            throw new IllegalStateException("Unexpected error in Rust hex encoder", e);
        }
    }

    @NotNull
    private static MethodHandle load() throws IOException {
        String os = System.getProperty("os.name");
        String arch = System.getProperty("os.arch");
        if (!"Linux".equals(os) || !"amd64".equals(arch)) {
            throw new UnsupportedOperationException("No Rust hex encoder for " + os + " " + arch);
        }

        String directory = System.getProperty(LIBRARY_DIR_PROPERTY);
        if (directory != null) {
            return link(Path.of(directory).toRealPath().resolve(LIBRARY_NAME));
        }

        String resource = "/native/" + PLATFORM + "/" + LIBRARY_NAME;
        try (InputStream stream = RustHexEncoder.class.getResourceAsStream(resource)) {
            if (stream == null) {
                throw new IOException("Library " + resource + " is not in the bundle");
            }
            // The directory is created with access for the current user only
            Path copyDirectory = Files.createTempDirectory("bobr-native");
            Path copy = copyDirectory.resolve(LIBRARY_NAME);
            try {
                Files.copy(stream, copy);
                return link(copy);
            } finally {
                // Linux keeps a loaded library mapped after its file is deleted
                Files.deleteIfExists(copy);
                Files.deleteIfExists(copyDirectory);
            }
        }
    }

    @NotNull
    private static MethodHandle link(@NotNull Path library) throws IOException {
        if (!Files.isRegularFile(library)) {
            throw new IOException("Library " + library + " does not exist");
        }
        Linker linker = Linker.nativeLinker();
        SymbolLookup symbols = SymbolLookup.libraryLookup(library, Arena.global());

        MethodHandle abiVersion = linker.downcallHandle(
            symbols.findOrThrow("bobr_hex_abi_version"),
            FunctionDescriptor.of(ValueLayout.JAVA_INT));
        int version;
        try {
            version = (int) abiVersion.invokeExact();
        } catch (Throwable e) {
            throw new IllegalStateException("Can't read ABI version", e);
        }
        if (version != ABI_VERSION) {
            throw new IllegalStateException("ABI version " + version + " instead of " + ABI_VERSION);
        }

        // size_t is 64 bit on the only supported platform. Heap access lets Rust use Java arrays without a copy.
        MethodHandle encode = linker.downcallHandle(
            symbols.findOrThrow("bobr_hex_encode_upper"),
            FunctionDescriptor.of(
                ValueLayout.JAVA_INT,
                ValueLayout.ADDRESS, ValueLayout.JAVA_LONG,
                ValueLayout.ADDRESS, ValueLayout.JAVA_LONG),
            Linker.Option.critical(true));

        byte[] hex = new byte[4];
        int code = call(encode, new byte[]{0x0A, (byte) 0xFF}, 0, 2, hex, 0);
        if (code != OK || !"0AFF".equals(new String(hex, StandardCharsets.ISO_8859_1))) {
            throw new IllegalStateException("Self-test failed with code " + code);
        }
        return encode;
    }
}
