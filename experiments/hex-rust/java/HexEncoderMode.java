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
import org.jkiss.dbeaver.Log;

import java.util.Locale;

/**
 * Selects the hex encoder. Set with system property {@code bobr.hex.mode}, read once.
 */
enum HexEncoderMode {
    /**
     * Java code only. The native library is never looked for.
     */
    JAVA,
    /**
     * Rust for every valid range. A missing or broken library is an error.
     */
    RUST,
    /**
     * Rust when the library works, otherwise Java.
     */
    AUTO;

    static final String PROPERTY = "bobr.hex.mode";

    private static final Log log = Log.getLog(HexEncoderMode.class);

    // Constants let the JIT remove the unused path
    private static final HexEncoderMode MODE = parse(System.getProperty(PROPERTY, "java"));
    private static final boolean USE_RUST = MODE == RUST || MODE == AUTO && isRustAvailable();

    /**
     * Encodes the range with Rust. Returns null when Java has to do it: Rust is off or the range is empty or invalid.
     */
    @Nullable
    static String encodeWithRust(@Nullable byte[] bytes, int offset, int length) {
        if (!USE_RUST || !RustHexEncoder.accepts(bytes, offset, length)) {
            return null;
        }
        try {
            return RustHexEncoder.encode(bytes, offset, length);
        } catch (IllegalStateException e) {
            if (MODE == RUST) {
                throw e;
            }
            // Encoding has no side effects, so Java can safely do it again
            log.debug("Rust hex encoder failed, Java one is used", e);
            return null;
        }
    }

    private static boolean isRustAvailable() {
        Throwable error = RustHexEncoder.getLoadError();
        if (error != null) {
            log.warn("Rust hex encoder is not available, Java one is used: " + error);
        }
        return error == null;
    }

    @NotNull
    private static HexEncoderMode parse(@NotNull String value) {
        // A typo must not silently select another encoder
        return valueOf(value.toUpperCase(Locale.ENGLISH));
    }
}
