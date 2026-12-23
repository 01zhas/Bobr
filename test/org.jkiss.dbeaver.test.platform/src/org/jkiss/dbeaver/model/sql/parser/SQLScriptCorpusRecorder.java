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
package org.jkiss.dbeaver.model.sql.parser;

import org.eclipse.jface.text.Document;
import org.eclipse.jface.text.rules.FastPartitioner;
import org.jkiss.code.NotNull;
import org.jkiss.dbeaver.Log;
import org.jkiss.dbeaver.ModelPreferences;
import org.jkiss.dbeaver.model.DBPDataSourceContainer;
import org.jkiss.dbeaver.model.DBPKeywordType;
import org.jkiss.dbeaver.model.connection.DBPConnectionConfiguration;
import org.jkiss.dbeaver.model.connection.DBPDriver;
import org.jkiss.dbeaver.model.exec.jdbc.JDBCDatabaseMetaData;
import org.jkiss.dbeaver.model.exec.jdbc.JDBCSession;
import org.jkiss.dbeaver.model.impl.jdbc.JDBCDataSource;
import org.jkiss.dbeaver.model.impl.jdbc.JDBCSQLDialect;
import org.jkiss.dbeaver.model.impl.sql.BasicSQLDialect;
import org.jkiss.dbeaver.model.preferences.DBPPreferenceStore;
import org.jkiss.dbeaver.model.sql.*;
import org.jkiss.dbeaver.model.sql.registry.SQLCommandsRegistry;
import org.jkiss.dbeaver.model.stm.LSMInspections;
import org.jkiss.dbeaver.runtime.DBWorkbench;
import org.jkiss.junit.DBeaverUnitTest;
import org.jkiss.utils.Pair;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.condition.EnabledIfEnvironmentVariable;
import org.mockito.AdditionalAnswers;
import org.mockito.Mock;
import org.mockito.Mockito;

import java.io.IOException;
import java.io.PrintWriter;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.*;
import java.util.function.IntPredicate;

/**
 * Writes the reference data of the Rust port in {@code rust/crates/bobr-sql}: the parsing profile
 * of each supported dialect and the elements the Java parser finds in generated scripts.
 * Does nothing unless {@code BOBR_SQL_RECORD} names the output directory, see the crate README.
 */
@EnabledIfEnvironmentVariable(named = "BOBR_SQL_RECORD", matches = ".+")
public class SQLScriptCorpusRecorder extends DBeaverUnitTest {

    private static final Log log = Log.getLog(SQLScriptCorpusRecorder.class);

    private static final String[] DIALECTS = {"basic", "postgresql", "mysql", "sqlserver", "sqlite"};

    private static final String[] FRAGMENTS = {
        "select", "SELECT", "from", "where", "insert", "update", "delete", "create", "drop", "alter", "table",
        "view", "function", "procedure", "trigger", "package", "declare", "begin", "BEGIN", "end", "END",
        "case", "when", "then", "else", "if", "loop", "merge", "MERGE", "exec", "call", "commit", "rollback",
        "transaction", "tran", "distributed", "as", "AS", "is", "language", "set", "SET", "values", "with",
        "go", "GO", "Go", "DELIMITER", "delimiter", "source", "SOURCE", "t", "a1", "_x", "#tmp", "@v", "@@v",
        " ", " ", " ", " ", " ", " ", " ", " ", "  ", "\t", "\n", "\n", "\n", "\r\n", "\r\n", "\n\n", "\r",
        ";", ";", ";", ";", ";;", "//", "$", "$$", "$$", "$tag$", "$x", "$1", "${v}", "{{w}}", "$P{p}",
        "$P!{q}", "{", "}", "(", ")", "[", "]", ",", ".", "*", "=", "+", "-", "/", "--", "-- ", "#",
        "/*", "*/", "/", "'", "'", "\"", "\"", "`", "\\", "e'", "E'", "\\'", "''", ":", ":name", ":\"q\"",
        "::", "?", "?", "@set ", "@unset ", "@echo ", "@export ", "@include ", "@ai ", "@@ai ", "@", "@x",
        "1", "12.5", "0x1F", "1e+3", "3.", "ю", "Я", "😀", "é", " ", " ", "|", "<", ">", "!"
    };

    @Mock
    private JDBCDataSource dataSource;
    @Mock
    private DBPDataSourceContainer dataSourceContainer;
    @Mock
    private JDBCSession session;
    @Mock
    private JDBCDatabaseMetaData databaseMetaData;
    @Mock
    private DBPDriver driver;

    @Test
    void record() throws Exception {
        Path output = Path.of(System.getenv("BOBR_SQL_RECORD"));
        int cases = Integer.parseInt(Objects.requireNonNullElse(System.getenv("BOBR_SQL_CASES"), "600"));
        long seed = Long.parseLong(Objects.requireNonNullElse(System.getenv("BOBR_SQL_SEED"), "1"));
        Files.createDirectories(output);

        DBPPreferenceStore basePreferences = DBWorkbench.getPlatform().getPreferenceStore();
        DBPConnectionConfiguration configuration = new DBPConnectionConfiguration();
        Mockito.lenient().when(dataSource.getContainer()).thenReturn(dataSourceContainer);
        Mockito.lenient().when(dataSourceContainer.getConnectionConfiguration()).thenReturn(configuration);
        Mockito.lenient().when(dataSourceContainer.getActualConnectionConfiguration()).thenReturn(configuration);
        Mockito.lenient().when(dataSourceContainer.getDriver()).thenReturn(driver);
        Mockito.lenient().when(driver.getSampleURL()).thenReturn("jdbc:sqlserver://localhost");

        try (
            PrintWriter profile = new PrintWriter(Files.newBufferedWriter(output.resolve("profile.tsv"), StandardCharsets.UTF_8));
            PrintWriter expected = new PrintWriter(Files.newBufferedWriter(output.resolve("cases.tsv"), StandardCharsets.UTF_8))
        ) {
            writeCharClasses(profile);
            for (String name : DIALECTS) {
                SQLDialect dialect = name.equals("basic")
                    ? BasicSQLDialect.INSTANCE
                    : DBWorkbench.getPlatform().getSQLDialectRegistry().getDialect(name).createInstance();
                // The SQLite dialect needs a live generic data source to read driver settings.
                if (dialect instanceof JDBCSQLDialect jdbcDialect && !name.equals("sqlite")) {
                    jdbcDialect.initDriverSettings(session, dataSource, databaseMetaData);
                }
                Mockito.lenient().when(dataSource.getSQLDialect()).thenReturn(dialect);
                Mockito.lenient().when(dataSourceContainer.getPreferenceStore()).thenReturn(basePreferences);
                writeDialect(profile, name, dialect, basePreferences);

                Random random = new Random(seed * 31 + name.hashCode());
                for (int i = 0; i < cases; i++) {
                    String script = generate(random);
                    String options = "";
                    DBPPreferenceStore preferences = basePreferences;
                    int variant = random.nextInt(8);
                    if (variant < 5) {
                        options = variant == 0 ? "no-blank-lines" : variant == 1 ? "anonymous" : "smart";
                        preferences = Mockito.mock(DBPPreferenceStore.class, AdditionalAnswers.delegatesTo(basePreferences));
                        if (variant != 1) {
                            Mockito.doReturn(variant == 0 ? "ONLY_SEPARATOR" : "SMART").when(preferences)
                                .getString(ModelPreferences.SCRIPT_STATEMENT_DELIMITER_BLANK);
                        } else {
                            Mockito.doReturn(true).when(preferences).getBoolean(ModelPreferences.SQL_ANONYMOUS_PARAMETERS_ENABLED);
                        }
                    }
                    Mockito.lenient().when(dataSourceContainer.getPreferenceStore()).thenReturn(preferences);
                    writeCase(expected, name, options, "script", script, extract(dialect, preferences, script, true, false, false));
                    writeCase(expected, name, options, "query", script, extract(dialect, preferences, script, false, false, false));
                    writeCase(expected, name, options, "keep", script, extract(dialect, preferences, script, true, true, false));
                    writeCase(expected, name, options, "batch", script, extract(dialect, preferences, script, true, false, true));
                    for (int j = 0; j < 4; j++) {
                        int position = j == 0 ? script.length() : random.nextInt(script.length() + 1);
                        writeCase(expected, name, options, "at:" + position, script, extractAt(dialect, preferences, script, position));
                    }
                }
            }
        }
    }

    /**
     * Times the statement at the cursor and the split of a whole script, for the comparison with the
     * Rust example {@code bench}.
     */
    @Test
    void benchmark() {
        Mockito.lenient().when(dataSource.getContainer()).thenReturn(dataSourceContainer);
        Mockito.lenient().when(dataSourceContainer.getActualConnectionConfiguration()).thenReturn(new DBPConnectionConfiguration());
        DBPPreferenceStore preferences = DBWorkbench.getPlatform().getPreferenceStore();
        Mockito.lenient().when(dataSourceContainer.getPreferenceStore()).thenReturn(preferences);
        Mockito.lenient().when(dataSource.getSQLDialect()).thenReturn(BasicSQLDialect.INSTANCE);
        var threads = (com.sun.management.ThreadMXBean) java.lang.management.ManagementFactory.getThreadMXBean();
        for (int statements : new int[] {1, 100, 1000, 10000}) {
            String script = "SELECT id, name FROM t WHERE x = 'a;b' AND y = :p; -- c\n".repeat(statements);
            for (String mode : new String[] {"split", "at-start", "at-middle", "at-end"}) {
                int position = mode.equals("at-start") ? 0 : mode.equals("at-middle") ? script.length() / 2 : script.length() - 6;
                Runnable run = () -> {
                    if (mode.equals("split")) {
                        extract(BasicSQLDialect.INSTANCE, preferences, script, true, false, false);
                    } else {
                        extractAt(BasicSQLDialect.INSTANCE, preferences, script, position);
                    }
                };
                long[] times = new long[15];
                long allocated = 0;
                for (int i = -10; i < times.length; i++) {
                    long bytes = threads.getCurrentThreadAllocatedBytes();
                    long start = System.nanoTime();
                    run.run();
                    if (i >= 0) {
                        times[i] = System.nanoTime() - start;
                        allocated = threads.getCurrentThreadAllocatedBytes() - bytes;
                    }
                }
                Arrays.sort(times);
                log.info(String.format("BENCH java %d %s median_us=%d allocated_kb=%d",
                    statements, mode, times[times.length / 2] / 1000, allocated / 1024));
            }
        }
    }

    private static String generate(Random random) {
        StringBuilder script = new StringBuilder();
        int parts = 1 + random.nextInt(random.nextInt(8) == 0 ? 80 : 24);
        for (int i = 0; i < parts; i++) {
            script.append(FRAGMENTS[random.nextInt(FRAGMENTS.length)]);
        }
        return script.toString();
    }

    private SQLParserContext context(SQLDialect dialect, DBPPreferenceStore preferences, Document document) {
        SQLSyntaxManager syntaxManager = new SQLSyntaxManager();
        syntaxManager.init(dialect, preferences);
        SQLRuleManager ruleManager = new SQLRuleManager(syntaxManager);
        ruleManager.loadRules(dataSource, false);
        SQLParserContext context = new SQLParserContext(dataSource, syntaxManager, ruleManager, document);
        context.setPreferenceStore(preferences);
        return context;
    }

    private String extract(
        SQLDialect dialect,
        DBPPreferenceStore preferences,
        String script,
        boolean scriptMode,
        boolean keepDelimiters,
        boolean batchElements
    ) {
        try {
            SQLParserContext context = context(dialect, preferences, new Document(script));
            StringJoiner result = new StringJoiner("|");
            for (SQLScriptElement element : SQLScriptParser.extractScriptQueries(
                context, 0, script.length(), scriptMode, keepDelimiters, true, batchElements)
            ) {
                result.add(render(element));
            }
            return result.toString();
        } catch (Throwable e) {
            return "!" + e.getClass().getSimpleName();
        }
    }

    /** The same context the SQL editor builds: the document is split into comment and string partitions. */
    private String extractAt(SQLDialect dialect, DBPPreferenceStore preferences, String script, int position) {
        try {
            Document document = new Document(script);
            SQLParserContext context = context(dialect, preferences, document);
            FastPartitioner partitioner = new FastPartitioner(
                new SQLPartitionScanner(dataSource, dialect, context.getRuleManager()),
                SQLParserPartitions.SQL_CONTENT_TYPES
            );
            partitioner.connect(document);
            document.setDocumentPartitioner(SQLParserPartitions.SQL_PARTITIONING, partitioner);
            SQLScriptElement element = SQLScriptParser.extractQueryAtPos(context, position, false);
            return element == null ? "" : render(element);
        } catch (Throwable e) {
            return "!" + e.getClass().getSimpleName();
        }
    }

    /** {@code SQLScriptParser.ScriptElementContinuationDetector.statementStartKeywords}. */
    @SuppressWarnings("unchecked")
    private Set<String> smartStartKeywords(SQLDialect dialect, DBPPreferenceStore preferences) throws IOException {
        try {
            Class<?> detector = Class.forName(
                SQLScriptParser.class.getName() + "$ScriptElementContinuationDetector", true, SQLScriptParser.class.getClassLoader());
            var method = detector.getDeclaredMethod("getStatementStartKeywords", SQLParserContext.class);
            method.setAccessible(true);
            return (Set<String>) method.invoke(null, context(dialect, preferences, new Document()));
        } catch (ReflectiveOperationException e) {
            throw new IOException(e);
        }
    }

    private static String render(SQLScriptElement element) {
        String range = element.getOffset() + "," + element.getLength();
        if (element instanceof SQLQuery query) {
            StringBuilder result = new StringBuilder("Q ").append(range)
                .append(' ').append(Boolean.TRUE.equals(query.isEndsWithDelimiter()) ? 'd' : '-')
                .append(' ').append(escape(query.getText()));
            if (query.getParameters() != null) {
                for (SQLQueryParameter parameter : query.getParameters()) {
                    result.append(" P").append(parameter.getTokenOffset()).append(',').append(parameter.getTokenLength())
                        .append(',').append(parameter.getOrdinalPosition()).append(',').append(escape(parameter.getName()));
                }
            }
            return result.toString();
        }
        if (element instanceof SQLControlCommand command) {
            return "C " + range + " " + escape(command.getCommand()) + " " + escape(command.getText()) +
                (command.getParameter() == null ? "" : " " + escape(command.getParameter()));
        }
        return "B " + range + " " + escape(element.getText());
    }

    /** Keeps one record on one line and keeps the separators of this format unambiguous. */
    private static String escape(String value) {
        StringBuilder result = new StringBuilder();
        for (char c : value.toCharArray()) {
            if (c <= ' ' || c >= 127 || c == '\\' || c == '|') {
                result.append("\\u").append(String.format("%04x", (int) c));
            } else {
                result.append(c);
            }
        }
        return result.toString();
    }

    private static void writeCase(PrintWriter out, String dialect, String options, String mode, String script, String result) {
        out.print(dialect + "\t" + options + "\t" + mode + "\t" + escape(script) + "\t" + result + "\n");
    }

    private static void writeRanges(PrintWriter out, String name, IntPredicate predicate) {
        StringBuilder ranges = new StringBuilder();
        for (int c = 0; c <= 0xffff; c++) {
            if (predicate.test(c)) {
                int start = c;
                while (c < 0xffff && predicate.test(c + 1)) {
                    c++;
                }
                ranges.append(' ').append(Integer.toHexString(start)).append('-').append(Integer.toHexString(c));
            }
        }
        line(out, name, ranges.substring(1));
    }

    private static void writeCharClasses(PrintWriter out) {
        line(out, "chars", "");
        writeRanges(out, "whitespace", c -> Character.isWhitespace((char) c));
        writeRanges(out, "letter", c -> Character.isLetter((char) c));
        writeRanges(out, "digit", c -> Character.isDigit((char) c));
        writeRanges(out, "unicode_start", Character::isUnicodeIdentifierStart);
        writeRanges(out, "unicode_part", Character::isUnicodeIdentifierPart);
        writeRanges(out, "java_part", c -> Character.isJavaIdentifierPart((char) c));
    }

    private static void line(PrintWriter out, String key, String... values) {
        out.print(key);
        for (String value : values) {
            out.print('\t');
            out.print(value);
        }
        out.print('\n');
    }

    private void writeDialect(
        @NotNull PrintWriter out,
        @NotNull String name,
        @NotNull SQLDialect dialect,
        @NotNull DBPPreferenceStore preferences
    ) throws IOException {
        SQLSyntaxManager syntaxManager = new SQLSyntaxManager();
        syntaxManager.init(dialect, preferences);
        line(out, "dialect", name);
        line(out, "escape", Integer.toString(syntaxManager.getEscapeChar()));
        for (String[] quote : Objects.requireNonNullElse(syntaxManager.getIdentifierQuoteStrings(), new String[0][])) {
            line(out, "quote_id", quote[0], quote[1]);
        }
        for (String[] quote : Objects.requireNonNullElse(syntaxManager.getStringQuoteStrings(), new String[0][])) {
            line(out, "quote_str", quote[0], quote[1]);
        }
        for (String comment : dialect.getSingleLineComments()) {
            line(out, "line_comment", escape(comment));
        }
        Pair<String, String> comments = dialect.getMultiLineComments();
        if (comments != null) {
            line(out, "block_comment", comments.getFirst(), comments.getSecond(), dialect.supportsNestedComments() ? "nested" : "");
        }
        for (String delimiter : syntaxManager.getStatementDelimiters()) {
            line(out, "delimiter", escape(delimiter));
        }
        for (String delimiter : syntaxManager.getBatchDelimiters()) {
            line(out, "batch", escape(delimiter));
        }
        if (dialect.getScriptDelimiterRedefiner() != null) {
            line(out, "redefiner", dialect.getScriptDelimiterRedefiner());
        }
        for (String word : dialect.getReservedWords()) {
            DBPKeywordType type = dialect.getKeywordType(word);
            line(out, type == DBPKeywordType.FUNCTION || type == DBPKeywordType.OTHER ? "function" : "keyword", escape(word));
        }
        for (String word : Objects.requireNonNullElse(dialect.getBlockHeaderStrings(), new String[0])) {
            line(out, "header", word);
        }
        for (String[] block : Objects.requireNonNullElse(dialect.getBlockBoundStrings(), new String[0][])) {
            line(out, "block", block);
        }
        for (String prefix : Objects.requireNonNullElse(dialect.getInnerBlockPrefixes(), new String[0])) {
            line(out, "inner_prefix", prefix);
        }
        for (String word : dialect.getDDLKeywords()) {
            line(out, "ddl", word);
        }
        for (String word : dialect.getExecuteKeywords()) {
            line(out, "execute", word);
        }
        for (String prefix : syntaxManager.getNamedParameterPrefixes()) {
            line(out, "param_prefix", prefix);
        }
        if (dialect.isDelimiterAfterQuery()) {
            line(out, "delimiter_after_query");
        }
        if (dialect.isDelimiterAfterBlock()) {
            line(out, "delimiter_after_block");
        }
        if (dialect.supportsCommentQuery()) {
            line(out, "comment_query");
        }
        if (dialect.isStripCommentsBeforeBlocks()) {
            line(out, "strip_comments_before_blocks");
        }
        for (String word : dialect.getReservedWords()) {
            if (dialect.needsDelimiterFor(word, word)) {
                line(out, "needs_delimiter", word);
            }
        }
        writeRanges(out, "word_start", dialect::isWordStart);
        writeRanges(out, "word_part", c -> dialect.isWordPart(c));
        writeRanges(out, "identifier_part", c -> dialect.validIdentifierPart((char) c, false));
        switch (name) {
            case "postgresql" -> {
                line(out, "rule", "pg_dollar");
                line(out, "rule", "pg_escape_string");
            }
            case "mysql" -> line(out, "rule", "mysql_source");
            case "sqlserver" -> {
                line(out, "rule", "tsql_go");
                line(out, "rule", "tsql_variable");
                line(out, "rule", "tsql_begin_transaction");
            }
            default -> {
            }
        }
        for (var command : SQLCommandsRegistry.getInstance().getCommandHandlers()) {
            line(out, "command", command.getId());
        }
        // The words which may start a statement in the smart delimiter mode.
        Set<String> starts = new TreeSet<>(LSMInspections.prepareOffquerySyntaxInspection().predictedWords());
        starts.addAll(smartStartKeywords(dialect, preferences));
        for (String word : starts) {
            line(out, "start", escape(word.toUpperCase(Locale.ENGLISH)));
        }
    }
}
