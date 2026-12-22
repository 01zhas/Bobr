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

import java.nio.file.Files;
import java.nio.file.Path;
import java.sql.Connection;
import java.sql.DriverManager;
import java.sql.ResultSet;
import java.sql.Statement;
import java.util.ArrayList;
import java.util.List;

/** The same read inside one JVM, rows kept as objects, for comparison with the worker. */
public class InProcess {
    public static void main(String[] args) throws Exception {
        print("before the first connection");
        long start = System.nanoTime();
        try (Connection connection = DriverManager.getConnection(System.getenv("BOBR_JDBC_PG_URL"), System.getenv("BOBR_JDBC_PG_USER"), "")) {
            System.out.println("connect: " + (System.nanoTime() - start) / 1_000_000 + " ms");
            connection.setAutoCommit(false);
            start = System.nanoTime();
            List<Object[]> rows = new ArrayList<>();
            try (Statement statement = connection.createStatement()) {
                statement.setFetchSize(1000);
                try (ResultSet result = statement.executeQuery(System.getenv("BOBR_JDBC_SQL"))) {
                    int columns = result.getMetaData().getColumnCount();
                    while (result.next()) {
                        Object[] row = new Object[columns];
                        for (int i = 0; i < columns; i++) {
                            row[i] = result.getObject(i + 1);
                        }
                        rows.add(row);
                    }
                }
            }
            System.out.println(rows.size() + " rows: " + (System.nanoTime() - start) / 1_000_000 + " ms");
            print("after");
        }
    }

    private static void print(String name) throws Exception {
        StringBuilder text = new StringBuilder(name).append(':');
        for (String line : Files.readAllLines(Path.of("/proc/self/smaps_rollup"))) {
            if (line.startsWith("Pss:") || line.startsWith("Rss:")) {
                text.append(' ').append(line.replaceAll("\\s+", " "));
            }
        }
        for (String line : Files.readAllLines(Path.of("/proc/self/status"))) {
            if (line.startsWith("VmHWM:")) {
                text.append(' ').append(line.replaceAll("\\s+", " "));
            }
        }
        System.out.println(text);
    }
}
