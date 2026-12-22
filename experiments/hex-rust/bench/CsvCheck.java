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

import org.jkiss.dbeaver.model.data.DBDAttributeBinding;
import org.jkiss.dbeaver.model.data.DBDContent;
import org.jkiss.dbeaver.model.data.DBDContentStorage;
import org.jkiss.dbeaver.model.exec.DBCResultSet;
import org.jkiss.dbeaver.model.exec.DBCSession;
import org.jkiss.dbeaver.model.runtime.VoidProgressMonitor;
import org.jkiss.dbeaver.tools.transfer.stream.IStreamDataExporterSite;
import org.jkiss.dbeaver.tools.transfer.stream.exporter.DataExporterCSV;

import java.io.PrintWriter;
import java.io.StringReader;
import java.io.StringWriter;
import java.lang.reflect.InvocationHandler;
import java.lang.reflect.Proxy;
import java.util.Map;

/**
 * Exports two CSV files with several blocks each and prints CSV=ok if the text is right. Used by check-modes.sh.
 */
public class CsvCheck {
    private static final int ROWS = 20000;

    public static void main(String[] args) throws Exception {
        check(Map.of("header", "none", "rowDelimiter", "\\n"), "\"say \"\"hi\"\"\",'=1+1,\"\",\n");
        check(Map.of("header", "none", "rowDelimiter", "\\n", "quoteAlways", "all"), "\"say \"\"hi\"\"\",\"'=1+1\",\"\",\n");
        System.out.println("CSV=ok");
    }

    private static void check(Map<String, Object> properties, String row) throws Exception {
        StringWriter result = new StringWriter();
        PrintWriter writer = new PrintWriter(result);
        DataExporterCSV exporter = new DataExporterCSV();
        exporter.init(proxy(IStreamDataExporterSite.class, (proxy, method, arguments) -> switch (method.getName()) {
            case "getProperties" -> properties;
            case "getWriter" -> writer;
            case "getAttributes" -> new DBDAttributeBinding[3];
            default -> null;
        }));
        DBCSession session = proxy(DBCSession.class, (proxy, method, arguments) -> new VoidProgressMonitor());
        DBCResultSet resultSet = proxy(DBCResultSet.class, (proxy, method, arguments) -> null);
        exporter.exportHeader(session);
        for (int i = 0; i < ROWS; i++) {
            // The fourth value has no column, so the row ends with a delimiter
            exporter.exportRow(session, resultSet, new Object[]{content("say \"hi\""), content("=1+1"), content(""), null});
        }
        exporter.exportFooter(new VoidProgressMonitor());
        if (!result.toString().equals(row.repeat(ROWS))) {
            throw new IllegalStateException("Wrong CSV");
        }
    }

    private static DBDContent content(String text) {
        DBDContentStorage storage = proxy(DBDContentStorage.class, (proxy, method, arguments) -> new StringReader(text));
        return proxy(DBDContent.class, (proxy, method, arguments) -> switch (method.getName()) {
            case "getContents" -> storage;
            case "getContentType" -> "text/plain";
            default -> null;
        });
    }

    private static <T> T proxy(Class<T> type, InvocationHandler handler) {
        return type.cast(Proxy.newProxyInstance(CsvCheck.class.getClassLoader(), new Class[]{type}, handler));
    }
}
