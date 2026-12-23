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
package org.jkiss.dbeaver.model.sql.translate;

import org.jkiss.dbeaver.model.impl.sql.BasicSQLDialect;
import org.jkiss.junit.DBeaverUnitTest;
import org.junit.jupiter.api.Test;

import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.List;

/**
 * Records what the translateSQL command of the desktop application prints, as the reference of
 * bobr-sql. Reads the cases of TRANSLATE_CASES, separated by a line of "-----", and writes each
 * result after its case into TRANSLATE_OUT.
 */
public class SQLTranslatorRecorder extends DBeaverUnitTest {
    @Test
    public void record() throws Exception {
        String cases = System.getenv("TRANSLATE_CASES");
        if (cases == null) {
            return;
        }
        List<String> results = new ArrayList<>();
        for (String script : Files.readString(Path.of(cases)).split("\n-----\n")) {
            String translated = SQLQueryTranslator.translateScript(
                new BasicSQLDialect() {
                },
                new BasicSQLDialect() {
                },
                SQLQueryTranslator.getDefaultPreferenceStore(),
                script
            );
            results.add(script + "\n=====\n" + translated);
        }
        Files.writeString(Path.of(System.getenv("TRANSLATE_OUT")), String.join("\n-----\n", results));
    }
}
