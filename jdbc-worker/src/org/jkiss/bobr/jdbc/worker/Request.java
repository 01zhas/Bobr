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

/** A request without a final reply. Its fields but the last two belong to the thread of the session. */
final class Request {
    final long id;
    final Session session;
    Result result;
    /** Large values are sent whole. Set before the request reaches the thread of the session. */
    boolean whole;
    volatile java.sql.Statement running;
    volatile boolean canceled;

    Request(long id, @NotNull Session session) {
        this.id = id;
        this.session = session;
    }
}
