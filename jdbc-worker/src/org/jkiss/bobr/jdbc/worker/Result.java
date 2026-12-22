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
package org.jkiss.bobr.jdbc.worker;

import org.jkiss.code.NotNull;
import org.jkiss.code.Nullable;

import java.sql.ResultSet;
import java.sql.Statement;

/** An open result: what has to be read and closed. */
final class Result {
    @Nullable
    final Statement statement;
    final ResultSet rows;
    final int columns;
    /** A row which was read to learn that there are more. */
    java.util.List<Object> ahead;
    long page;

    Result(@Nullable Statement statement, @NotNull ResultSet rows, int columns) {
        this.statement = statement;
        this.rows = rows;
        this.columns = columns;
    }
}
