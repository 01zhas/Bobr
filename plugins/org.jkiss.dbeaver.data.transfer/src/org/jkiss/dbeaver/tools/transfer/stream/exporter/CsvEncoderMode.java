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
import org.jkiss.dbeaver.DBException;
import org.jkiss.dbeaver.Log;
import org.jkiss.dbeaver.utils.RustLibrary;

import java.util.Locale;

/**
 * Selects who escapes and assembles CSV rows. Set with system property {@code bobr.csv.mode}, read once.
 */
enum CsvEncoderMode {
    /**
     * Java code only. The native library is never looked for.
     */
    JAVA,
    /**
     * Rust for blocks of cells. A missing or broken library is an error.
     */
    RUST,
    /**
     * Rust when the library works, otherwise Java.
     */
    AUTO;

    static final String PROPERTY = "bobr.csv.mode";

    private static final Log log = Log.getLog(CsvEncoderMode.class);

    // A typo must not silently select another encoder
    private static final CsvEncoderMode MODE = valueOf(System.getProperty(PROPERTY, "java").toUpperCase(Locale.ENGLISH));

    /**
     * Returns an empty block, or null when Java has to write each value by itself.
     */
    @Nullable
    static CsvBlock createBlock(
        @NotNull String quote,
        @NotNull String delimiter,
        @NotNull String rowDelimiter,
        @NotNull String lineBreak
    ) throws DBException {
        if (MODE == JAVA) {
            return null;
        }
        // One line per export shows which side really writes the rows
        if (!CsvBlock.accepts(quote, delimiter, rowDelimiter, lineBreak)) {
            log.info("CSV rows are encoded by Java: Rust does not take these separators");
            return null;
        }
        Throwable error = RustCsvEncoder.getLoadError();
        if (error == null) {
            log.info("CSV rows are encoded by Rust");
            return new CsvBlock(quote, delimiter, rowDelimiter, lineBreak);
        }
        if (MODE == RUST) {
            throw new DBException("Rust CSV encoder is not available", error);
        }
        log.warn("Rust CSV encoder is not available, Java one is used: " + error);
        return null;
    }

    /**
     * Returns normally only if Java may assemble the failed block again. Nothing of it is written at this point.
     */
    static void handleFailure(@NotNull IllegalStateException error) {
        if (MODE == RUST) {
            throw new RustLibrary.CallException("Rust CSV encoder failed", error);
        }
        log.debug("Rust CSV encoder failed, Java one is used", error);
    }
}
