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
package org.jkiss.dbeaver.model.sql.format.tokenized;

import org.jkiss.code.NotNull;
import org.jkiss.dbeaver.Log;
import org.jkiss.dbeaver.ModelPreferences;
import org.jkiss.dbeaver.model.DBPDataSourceContainer;
import org.jkiss.dbeaver.model.DBPIdentifierCase;
import org.jkiss.dbeaver.model.DBPKeywordType;
import org.jkiss.dbeaver.model.connection.DBPConnectionConfiguration;
import org.jkiss.dbeaver.model.connection.DBPDriver;
import org.jkiss.dbeaver.model.exec.jdbc.JDBCDatabaseMetaData;
import org.jkiss.dbeaver.model.exec.jdbc.JDBCSession;
import org.jkiss.dbeaver.model.impl.jdbc.JDBCDataSource;
import org.jkiss.dbeaver.model.impl.jdbc.JDBCSQLDialect;
import org.jkiss.dbeaver.model.impl.sql.BasicSQLDialect;
import org.jkiss.dbeaver.model.preferences.DBPPreferenceStore;
import org.jkiss.dbeaver.model.sql.SQLDialect;
import org.jkiss.dbeaver.model.sql.SQLSyntaxManager;
import org.jkiss.dbeaver.model.sql.format.SQLFormatterConfiguration;
import org.jkiss.dbeaver.runtime.DBWorkbench;
import org.jkiss.junit.DBeaverUnitTest;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.condition.EnabledIfEnvironmentVariable;
import org.mockito.AdditionalAnswers;
import org.mockito.Mock;
import org.mockito.Mockito;

import java.io.PrintWriter;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.*;
import java.util.function.IntPredicate;

/**
 * Writes the reference data of the Rust formatter in {@code rust/crates/bobr-sql/src/format}: the
 * words of each dialect and what the Java formatter returns for generated scripts.
 * Does nothing unless {@code BOBR_FORMAT_RECORD} names the output directory, see the crate README.
 */
@EnabledIfEnvironmentVariable(named = "BOBR_FORMAT_RECORD", matches = ".+")
public class SQLFormatterCorpusRecorder extends DBeaverUnitTest {

    private static final Log log = Log.getLog(SQLFormatterCorpusRecorder.class);

    private static final String[] DIALECTS = {"basic", "postgresql", "mysql", "sqlserver", "sqlite"};

    /** Whole statements with the constructs the formatter treats specially. */
    private static final String[] STATEMENTS = {
        "select * from t", "SELECT a, b, count(*) FROM t WHERE a = 1 AND b <> 2 OR c IS NULL GROUP BY a, b HAVING count(*) > 1 ORDER BY a DESC",
        "select t.*, j.x from t join j on j.id = t.id left outer join k on (k.a = t.a and k.b = 1) where t.x between 1 and 5 and t.y in (1, 2, 3)",
        "insert into t (a, b, c) values (1, 'two', now()), (2, 'it''s', null)", "update t set a = 1, b = b + 1 where id = :id",
        "delete from t where id in (select id from u where u.flag = ?)", "select case when a > 1 then 'x' when a < 0 then 'y' else 'z' end as c from t",
        "create table t (id int primary key, name varchar(10) not null, unique (name), foreign key (id) references u (id))",
        "create or replace view v as select 1", "drop table if exists t", "alter table t add column c int",
        "with a as (select 1 union all select 2) select * from a limit 10 offset 5", "select distinct top 10 * from t",
        "select exists(select 1 from a where a.id = t.id) as e, coalesce(x, 0) from t", "select * from (select a from b) s where (x = 1 or y = 2)",
        "truncate table t", "merge into t using s on t.id = s.id when matched then update set t.a = s.a",
        "begin insert into t values (1); end", "select 1 intersect select 2 except select 3",
        "select a from t start with a = 1 connect by prior a = b", "select * from t natural join u cross join v full join w using (id)",
        "select /* hint */ a -- tail\nfrom t", "-- head\nselect 1", "/* a\n b */\nselect 2", "select 1 -- one\n, 2 -- two\nfrom t",
        "select \"Quoted Name\", `tick`, [bracket] from s.t", "select 1.5e+3, 0x1F, 12abc, -1, a||b, a!=b, a:=1, x::int, @v, @?, #tmp",
        "select $$body; select 1$$", "create function f() returns int as $f$ begin return 1; end $f$ language plpgsql",
        "select e'a\\'b', n'x' from t", "set @x = 1", "DELIMITER $$\ncreate procedure p() begin select 1; end$$\nDELIMITER ;",
        "select * from t where a like 'x%' and b = - 1", "select (a + b) * (c - d) / e from t", "select * from t where a = (+) b",
    };

    private static final String[] FRAGMENTS = {
        "select", "from", "where", "and", "or", "not", "in", "is", "between", "join", "left", "on", "group", "order", "by",
        "insert", "into", "values", "update", "set", "delete", "create", "table", "case", "when", "then", "else", "end",
        "begin", "union", "limit", "with", "as", "top", "using", "character", "replace", "having", "start", "connect",
        "count", "max", "t", "a1", "ю", "😀x", " ", " ", " ", " ", " ", " ", "\n", "\n", "\r\n", "\n\n", "\t",
        "(", "(", ")", ")", ",", ",", ";", ".", "*", "=", "<", ">", "<=", "<>", "+", "-", "/", ":", "::", "%", "[", "]",
        "'s'", "'a;b'", "\"q\"", "`b`", "'", "\"", "-- c\n", "/* c */", "#", "$", "$$", "?", ":p", "@v", "1", "2.5", "1e",
        "0x", "3abc", "!", "|", "||", "~", "&", "{", "}", "\\",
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
        Path output = Path.of(System.getenv("BOBR_FORMAT_RECORD"));
        int cases = Integer.parseInt(Objects.requireNonNullElse(System.getenv("BOBR_FORMAT_CASES"), "700"));
        long seed = Long.parseLong(Objects.requireNonNullElse(System.getenv("BOBR_FORMAT_SEED"), "1"));
        Files.createDirectories(output);

        DBPPreferenceStore basePreferences = DBWorkbench.getPlatform().getPreferenceStore();
        DBPConnectionConfiguration configuration = new DBPConnectionConfiguration();
        Mockito.lenient().when(dataSource.getContainer()).thenReturn(dataSourceContainer);
        Mockito.lenient().when(dataSourceContainer.getConnectionConfiguration()).thenReturn(configuration);
        Mockito.lenient().when(dataSourceContainer.getActualConnectionConfiguration()).thenReturn(configuration);
        Mockito.lenient().when(dataSourceContainer.getDriver()).thenReturn(driver);
        Mockito.lenient().when(driver.getSampleURL()).thenReturn("jdbc:sqlserver://localhost");

        try (
            PrintWriter words = new PrintWriter(Files.newBufferedWriter(output.resolve("format.tsv"), StandardCharsets.UTF_8));
            PrintWriter expected = new PrintWriter(Files.newBufferedWriter(output.resolve("format-cases.tsv"), StandardCharsets.UTF_8))
        ) {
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
                writeDialect(words, name, dialect);

                Random random = new Random(seed * 31 + name.hashCode());
                for (int i = 0; i < cases; i++) {
                    String sql = i < STATEMENTS.length ? STATEMENTS[i] : generate(random);
                    int variant = i < STATEMENTS.length ? 0 : random.nextInt(8);
                    String options = switch (variant) {
                        case 0 -> "";
                        case 1 -> "comma";
                        case 2 -> "bracket";
                        case 3 -> "comma,bracket";
                        case 4 -> "lower";
                        case 5 -> "keep";
                        case 6 -> "compact";
                        default -> "blank";
                    };
                    DBPPreferenceStore preferences = Mockito.mock(DBPPreferenceStore.class, AdditionalAnswers.delegatesTo(basePreferences));
                    Mockito.doReturn(options.contains("comma")).when(preferences)
                        .getBoolean(ModelPreferences.SQL_FORMAT_LF_BEFORE_COMMA);
                    Mockito.doReturn(options.contains("bracket")).when(preferences)
                        .getBoolean(ModelPreferences.SQL_FORMAT_BREAK_BEFORE_CLOSE_BRACKET);
                    Mockito.doReturn(options.contains("blank")).when(preferences)
                        .getBoolean(ModelPreferences.SQL_FORMAT_INSERT_DELIMITERS_IN_EMPTY_LINES);
                    SQLSyntaxManager syntaxManager = new SQLSyntaxManager();
                    syntaxManager.init(dialect, preferences);
                    SQLFormatterConfiguration formatterConfiguration =
                        new SQLFormatterConfiguration(dataSource, syntaxManager, "DEFAULT");
                    formatterConfiguration.setKeywordCase(switch (options) {
                        case "lower" -> DBPIdentifierCase.LOWER;
                        case "keep" -> DBPIdentifierCase.MIXED;
                        default -> DBPIdentifierCase.UPPER;
                    });
                    String result;
                    try {
                        SQLFormatterTokenized formatter = new SQLFormatterTokenized();
                        formatter.setCompact(options.equals("compact"));
                        result = escape(formatter.format(sql, formatterConfiguration));
                    } catch (RuntimeException e) {
                        // An escaped value never holds a lone backslash.
                        result = "\\!";
                    }
                    expected.print(name + "\t" + options + "\t" + escape(sql) + "\t" + result + "\n");
                }
            }
        }
    }

    /** Times the formatter for the comparison with the Rust example {@code format_bench}. */
    @Test
    void benchmark() throws Exception {
        SQLDialect dialect = DBWorkbench.getPlatform().getSQLDialectRegistry().getDialect("postgresql").createInstance();
        DBPPreferenceStore preferences = DBWorkbench.getPlatform().getPreferenceStore();
        SQLSyntaxManager syntaxManager = new SQLSyntaxManager();
        syntaxManager.init(dialect, preferences);
        SQLFormatterConfiguration formatterConfiguration = new SQLFormatterConfiguration(dataSource, syntaxManager, "DEFAULT");
        var threads = (com.sun.management.ThreadMXBean) java.lang.management.ManagementFactory.getThreadMXBean();
        for (int statements : new int[] {1, 100, 1000, 10000}) {
            String script = ("select a.id, b.name, count(*) from a join b on a.id = b.id where a.x = 'y' and b.y in (1, 2) " +
                "group by a.id, b.name order by 1;\n").repeat(statements);
            long[] times = new long[7];
            long allocated = 0;
            for (int i = -3; i < times.length; i++) {
                long bytes = threads.getCurrentThreadAllocatedBytes();
                long start = System.nanoTime();
                new SQLFormatterTokenized().format(script, formatterConfiguration);
                if (i >= 0) {
                    times[i] = System.nanoTime() - start;
                    allocated = threads.getCurrentThreadAllocatedBytes() - bytes;
                }
            }
            Arrays.sort(times);
            log.info(String.format("BENCH java format %d median_us=%d allocated_kb=%d",
                statements, times[times.length / 2] / 1000, allocated / 1024));
        }
    }

    private static String generate(Random random) {
        StringBuilder sql = new StringBuilder();
        if (random.nextBoolean()) {
            int statements = 1 + random.nextInt(3);
            for (int i = 0; i < statements; i++) {
                String statement = STATEMENTS[random.nextInt(STATEMENTS.length)];
                // Damage some statements, so that the unusual paths are reached too.
                if (random.nextInt(3) == 0) {
                    int at = random.nextInt(statement.length() + 1);
                    statement = statement.substring(0, at) + FRAGMENTS[random.nextInt(FRAGMENTS.length)] + statement.substring(at);
                }
                sql.append(statement);
                sql.append(random.nextBoolean() ? ";\n" : random.nextBoolean() ? "\n\n" : " ");
            }
        } else {
            int parts = 1 + random.nextInt(random.nextInt(8) == 0 ? 90 : 30);
            for (int i = 0; i < parts; i++) {
                sql.append(FRAGMENTS[random.nextInt(FRAGMENTS.length)]);
                if (random.nextBoolean()) {
                    sql.append(' ');
                }
            }
        }
        return sql.toString();
    }

    private static void writeDialect(@NotNull PrintWriter out, @NotNull String name, @NotNull SQLDialect dialect) {
        out.print("dialect\t" + name + "\n");
        for (String word : dialect.getReservedWords()) {
            if (dialect.getKeywordType(word) == DBPKeywordType.KEYWORD) {
                out.print("keyword\t" + escape(word) + "\n");
            }
        }
        for (String function : dialect.getFunctions()) {
            out.print("function\t" + escape(function) + "\n");
        }
        if (dialect.validIdentifierStart('1')) {
            out.print("digit_start\n");
        }
        writeRanges(out, "identifier_part", c -> dialect.validIdentifierPart((char) c, false));
        writeRanges(out, "quoted_part", c -> dialect.validIdentifierPart((char) c, true));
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
        out.print(name + "\t" + ranges.substring(1) + "\n");
    }

    /** Keeps one record on one line. */
    private static String escape(String value) {
        StringBuilder result = new StringBuilder();
        for (char c : value.toCharArray()) {
            if (c < ' ' || c >= 127 || c == '\\') {
                result.append("\\u").append(String.format("%04x", (int) c));
            } else {
                result.append(c);
            }
        }
        return result.toString();
    }
}
