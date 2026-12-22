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
package org.jkiss.dbeaver.utils;

import org.jkiss.code.NotNull;

import java.io.IOException;
import java.io.InputStream;
import java.lang.foreign.Arena;
import java.lang.foreign.FunctionDescriptor;
import java.lang.foreign.Linker;
import java.lang.foreign.SymbolLookup;
import java.lang.foreign.ValueLayout;
import java.lang.invoke.MethodHandle;
import java.nio.file.Files;
import java.nio.file.Path;

/**
 * Loads the Rust library through the Java FFM API, once for all adapters and only when the first one needs it.
 * <p>
 * The library comes from one of two places: the directory in {@link #LIBRARY_DIR_PROPERTY} when it is set,
 * otherwise {@code /native/<platform>/} in this bundle or its fragment. Nothing is searched in system paths.
 */
public final class RustLibrary {

    public static final String LIBRARY_DIR_PROPERTY = "bobr.native.dir";

    private static final int ABI_VERSION = 1;
    private static final String PLATFORM = "linux-x86_64";
    private static final String LIBRARY_NAME = "libbobr_ffi.so";

    private static final SymbolLookup SYMBOLS;
    private static final Throwable LOAD_ERROR;

    static {
        SymbolLookup symbols = null;
        Throwable error = null;
        try {
            symbols = load();
        } catch (IOException | RuntimeException | LinkageError e) {
            error = e;
        }
        SYMBOLS = symbols;
        LOAD_ERROR = error;
    }

    private RustLibrary() {
    }

    /**
     * A failure of Rust code in the mode that forbids Java to do the work instead. Must not be ignored.
     */
    public static final class CallException extends IllegalStateException {
        public CallException(@NotNull String message, @NotNull Throwable cause) {
            super(message, cause);
        }
    }

    /**
     * Returns the function of the library. Any problem with the library or the function is a runtime exception.
     */
    @NotNull
    public static MethodHandle link(
        @NotNull String function,
        @NotNull FunctionDescriptor descriptor,
        @NotNull Linker.Option... options
    ) {
        if (SYMBOLS == null) {
            throw new IllegalStateException("Can't load the Rust library: " + LOAD_ERROR, LOAD_ERROR);
        }
        return Linker.nativeLinker().downcallHandle(SYMBOLS.findOrThrow(function), descriptor, options);
    }

    @NotNull
    private static SymbolLookup load() throws IOException {
        String os = System.getProperty("os.name");
        String arch = System.getProperty("os.arch");
        if (!"Linux".equals(os) || !"amd64".equals(arch)) {
            throw new UnsupportedOperationException("No Rust library for " + os + " " + arch);
        }

        String directory = System.getProperty(LIBRARY_DIR_PROPERTY);
        if (directory != null) {
            return open(Path.of(directory).toRealPath().resolve(LIBRARY_NAME));
        }

        String resource = "/native/" + PLATFORM + "/" + LIBRARY_NAME;
        try (InputStream stream = RustLibrary.class.getResourceAsStream(resource)) {
            if (stream == null) {
                throw new IOException("Library " + resource + " is not in the bundle");
            }
            // The directory is created with access for the current user only
            Path copyDirectory = Files.createTempDirectory("bobr-native");
            Path copy = copyDirectory.resolve(LIBRARY_NAME);
            try {
                Files.copy(stream, copy);
                return open(copy);
            } finally {
                // Linux keeps a loaded library mapped after its file is deleted
                Files.deleteIfExists(copy);
                Files.deleteIfExists(copyDirectory);
            }
        }
    }

    @NotNull
    private static SymbolLookup open(@NotNull Path library) throws IOException {
        if (!Files.isRegularFile(library)) {
            throw new IOException("Library " + library + " does not exist");
        }
        SymbolLookup symbols = SymbolLookup.libraryLookup(library, Arena.global());
        MethodHandle abiVersion = Linker.nativeLinker().downcallHandle(
            symbols.findOrThrow("bobr_abi_version"),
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
        return symbols;
    }
}
