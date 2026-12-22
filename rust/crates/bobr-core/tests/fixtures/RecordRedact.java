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
package org.jkiss.dbeaver.ui.app.standalone.actions;

import java.io.PrintStream;
import java.lang.reflect.Method;
import java.nio.charset.StandardCharsets;
import java.util.Random;
import java.util.regex.MatchResult;
import java.util.regex.Matcher;
import java.util.regex.Pattern;

/**
 * Records what the connection and credential rules of DiagnosticInfoSanitizer do.
 * Prints "input TAB output" lines. Arguments: number of random inputs, seed. See rust/README.md.
 */
public class RecordRedact {
    private static final String[] INPUTS = {
        "", "plain text", "No suitable driver found for jdbc:postgresql://db.example.com:5432/app?user=app&password=s3cret",
        "JDBC:oracle:thin:scott/tiger@db.example.com:1521:orcl", "jdbc:sqlserver://h;databaseName=my db;password=x y;encrypt=true",
        "xjdbc:h2:mem", "(H2 Embedded; jdbc:h2:/private/database)", "Open [https://[2001:db8::1]/path]", "Open (https://db.example.com/path(a))",
        "[jdbc:a:b])}, next", "custom://app:s3cret@db.example.com/x", "ssh://bastion.example.com", "mongodb://db.example.com/x",
        "password=s3cret", "PASSWORD : 's3 cret' tail", "{\"password\": \"s3\\\"cret\", \"n\": 1}", "'token'='a\\'b'", "\"pwd=1", "api_key=k1&api-key=k2",
        "username=app;user=app", "password=\"unclosed", "password=", "password=\n next", "password=\u00e9\u00a0x y", "passwords=1", "mypassword=1",
        "Authorization: Bearer abc\r\nnext", "proxy-authorization:Basic abc", "CREATE USER a IDENTIFIED BY \"1234\" x", "identified  by 'a\\'b', c",
        "identified by secret;", "host=db.example.com port=5432", "hostname: db-1.example.com", "ghost=boo", "localhost:5432", "host=\u0431\u0430\u0437\u0430",
        "\u041f\u0430\u0440\u043e\u043b\u044c password=\u0441\u0435\u043a\u0440\u0435\u0442, \ud83d\ude00", "to\u212aen=1", "\u00e9jdbc:h2:mem", "password=\"a\\\u2028b\" c",
    };
    private static final String[] PARTS = {
        "jdbc:", "https://", "ssh://", "x://", "a@b", "user", "username", "password", "pwd", "token", "api_key", "authorization", "Authorization:",
        "identified by ", "host", "hostname", "=", ":", " = ", "\"", "'", "\\", "\\\"", " ", "\t", "\n", "\r\n", ",", ";", "&", "/", "(", ")", "[", "]", "{", "}",
        "<", ">", "abc", "X1", "db.example.com", "\u00e9", "\u00a0", "\u212a", "\u017f", "\ud83d\ude00", "\u2028", "\u0085", "\u000b",
    };

    public static void main(String[] args) throws Exception {
        PrintStream out = new PrintStream(System.out, false, StandardCharsets.UTF_8);
        for (String input : INPUTS) {
            record(out, input);
        }
        Random random = new Random(Long.parseLong(args[1]));
        for (int i = Integer.parseInt(args[0]); i > 0; i--) {
            StringBuilder input = new StringBuilder();
            for (int parts = 1 + random.nextInt(12); parts > 0; parts--) {
                input.append(PARTS[random.nextInt(PARTS.length)]);
            }
            record(out, input.toString());
        }
        out.flush();
    }

    private static void record(PrintStream out, String input) throws Exception {
        String text = pattern("CONNECTION").matcher(input).replaceAll(RecordRedact::location);
        text = pattern("URI_WITH_USERINFO").matcher(text).replaceAll(RecordRedact::location);
        text = pattern("AUTHORIZATION_HEADER").matcher(text).replaceAll(m -> Matcher.quoteReplacement(m.group(1) + "[REDACTED]"));
        text = pattern("SQL_PASSWORD").matcher(text).replaceAll(m -> value(m, 2));
        text = pattern("CREDENTIAL").matcher(text).replaceAll(m -> value(m, 3));
        text = pattern("HOST").matcher(text).replaceAll(m -> Matcher.quoteReplacement(m.group(1) + "[REDACTED]"));
        out.print(escape(input) + "\t" + escape(text) + "\n");
    }

    private static Pattern pattern(String name) throws Exception {
        var field = DiagnosticInfoSanitizer.class.getDeclaredField(name);
        field.setAccessible(true);
        return (Pattern) field.get(null);
    }

    private static String location(MatchResult match) {
        try {
            Method method = DiagnosticInfoSanitizer.class.getDeclaredMethod("redactLocation", String.class);
            method.setAccessible(true);
            return Matcher.quoteReplacement((String) method.invoke(null, match.group()));
        } catch (ReflectiveOperationException e) {
            throw new IllegalStateException(e);
        }
    }

    private static String value(MatchResult match, int group) {
        String value = match.group(group);
        String quote = value.startsWith("\"") || value.startsWith("'") ? value.substring(0, 1) : "";
        return Matcher.quoteReplacement(match.group(1) + quote + "[REDACTED]" + quote);
    }

    private static String escape(String text) {
        return text.replace("\\", "\\\\").replace("\t", "\\t").replace("\n", "\\n").replace("\r", "\\r");
    }
}
