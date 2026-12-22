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

import org.jkiss.dbeaver.model.data.DBDAttributeBinding;
import org.jkiss.dbeaver.tools.transfer.stream.IStreamDataExporterSite;

import java.io.PrintStream;
import java.io.PrintWriter;
import java.io.StringWriter;
import java.lang.reflect.Method;
import java.lang.reflect.Proxy;
import java.nio.charset.StandardCharsets;
import java.util.HashMap;
import java.util.Map;
import java.util.Random;

/**
 * Records how DataExporterCSV writes cells. Prints lines of tab separated fields: quote, delimiter, row delimiter,
 * line break replacement, output, then flags and text of each cell. Arguments: number of blocks, seed. See rust/README.md.
 */
public class RecordCsv {
    private static final String[] QUOTES = {"\"", "\"", "\"", "'", "~", "", "''", "\"a", "="};
    private static final String[] DELIMITERS = {",", ",", ",", ";", "\t", ", ", ",;", "\"'", "a", "aa", "\u20ac", "'", "\n"};
    private static final String[] ROW_DELIMITERS = {"\n", "\n", "\r\n", "|"};
    private static final String[] LINE_BREAKS = {"", "", "", " ", "\t", "\"", "\n", "\r", "<br>", "'\"", ",", "~~"};
    private static final String[] PARTS = {
        "a", "a", "bc", "1", " ", ",", ";", "\"", "\"\"", "'", "~", "=", "+", "-", "@", "\t", "\r", "\n", "\r\n", "\r\r\n", "\n\r",
        "\uff1d", "\uff0b", "\uff0d", "\uff20", "\u20ac", "\u0416", "\ud83d\ude00", "\\", "|", "<br>", "\u2028", "\u0000", "\uff0c",
    };

    public static void main(String[] args) throws Exception {
        PrintStream out = new PrintStream(System.out, false, StandardCharsets.UTF_8);
        Random random = new Random(Long.parseLong(args[1]));
        for (int i = Integer.parseInt(args[0]); i > 0; ) {
            String quote = pick(random, QUOTES);
            String delimiter = pick(random, DELIMITERS);
            // The exporter does not accept them
            if (!quote.isEmpty() && delimiter.startsWith(quote)) {
                continue;
            }
            record(out, random, quote, delimiter, pick(random, ROW_DELIMITERS), pick(random, LINE_BREAKS));
            i--;
        }
        out.flush();
    }

    private static void record(
        PrintStream out, Random random, String quote, String delimiter, String rowDelimiter, String lineBreak
    ) throws Exception {
        Map<String, Object> properties = new HashMap<>();
        properties.put("delimiter", delimiter);
        properties.put("rowDelimiter", rowDelimiter);
        properties.put("quoteChar", quote);
        properties.put("quoteNever", quote.isEmpty());
        properties.put("lineFeedEscapeString", lineBreak);
        StringWriter result = new StringWriter();
        PrintWriter writer = new PrintWriter(result);
        IStreamDataExporterSite site = (IStreamDataExporterSite) Proxy.newProxyInstance(
            RecordCsv.class.getClassLoader(), new Class[]{IStreamDataExporterSite.class}, (proxy, method, arguments) ->
                switch (method.getName()) {
                    case "getProperties" -> properties;
                    case "getWriter" -> writer;
                    case "getAttributes" -> new DBDAttributeBinding[0];
                    default -> throw new UnsupportedOperationException(method.getName());
                });
        DataExporterCSV exporter = new DataExporterCSV();
        exporter.init(site);

        StringBuilder cells = new StringBuilder();
        for (int cell = random.nextInt(6); cell >= 0; cell--) {
            int flags = random.nextInt(16);
            StringBuilder text = new StringBuilder();
            for (int parts = (flags & 4) != 0 ? 0 : random.nextInt(5); parts > 0; parts--) {
                text.append(pick(random, PARTS));
            }
            if ((flags & 4) == 0) {
                String value = text.toString();
                if ((flags & 2) != 0) {
                    value = (String) call(exporter, "sanitizeFormula", new Class[]{String.class}, value);
                }
                call(exporter, "writeCellValue", new Class[]{String.class, boolean.class}, value, (flags & 1) != 0);
            }
            call(exporter, (flags & 8) != 0 ? "writeRowLimit" : "writeDelimiter", new Class[0]);
            cells.append('\t').append(flags).append('\t').append(escape(text.toString()));
        }
        out.print(String.join("\t", escape(quote), escape(delimiter), escape(rowDelimiter), escape(lineBreak), escape(result.toString())));
        out.print(cells.append('\n'));
    }

    private static Object call(DataExporterCSV exporter, String name, Class<?>[] types, Object... arguments) throws Exception {
        Method method = DataExporterCSV.class.getDeclaredMethod(name, types);
        method.setAccessible(true);
        return method.invoke(exporter, arguments);
    }

    private static String pick(Random random, String[] values) {
        return values[random.nextInt(values.length)];
    }

    private static String escape(String text) {
        return text.replace("\\", "\\\\").replace("\t", "\\t").replace("\n", "\\n").replace("\r", "\\r");
    }
}
