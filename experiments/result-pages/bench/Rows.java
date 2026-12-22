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
import java.math.BigDecimal;
import java.nio.file.Files;
import java.nio.file.Path;
import java.sql.Timestamp;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.List;
import java.util.Map;

/** The same million rows as ResultSetModel holds them: a row object, its change map and boxed values. */
public class Rows {
    static final class Row {
        final Map<Object, Object> changes = new HashMap<>();
        int rowNumber;
        int visualNumber;
        Object[] values;
        byte state = 1;
        Object colorInfo;
    }

    public static void main(String[] args) throws Exception {
        long start = System.nanoTime();
        List<Row> rows = new ArrayList<>();
        for (int i = 0; i < 1_000_000; i++) {
            Row row = new Row();
            row.rowNumber = row.visualNumber = i;
            row.values = new Object[] {
                Long.valueOf(i),
                "customer number " + i,
                Double.valueOf(i / 7.0),
                Boolean.valueOf(i % 3 == 0),
                BigDecimal.valueOf(i * 100L + i % 100, 2),
                new Timestamp(1_767_225_600_000L + i * 1000L)
            };
            rows.add(row);
        }
        long built = (System.nanoTime() - start) / 1_000_000;
        System.gc();
        Map<String, Long> memory = new HashMap<>();
        for (String line : Files.readAllLines(Path.of("/proc/self/status"))) {
            if (line.startsWith("Vm")) {
                String[] parts = line.split("\\s+");
                memory.put(parts[0], Long.parseLong(parts[1]) / 1024);
            }
        }
        long heap = (Runtime.getRuntime().totalMemory() - Runtime.getRuntime().freeMemory()) >> 20;
        System.out.printf("java     build %5d ms  heap %4d MiB  RSS %4d MiB  peak %4d MiB  (%d rows)%n",
            built, heap, memory.get("VmRSS:"), memory.get("VmHWM:"), rows.size());
    }
}
