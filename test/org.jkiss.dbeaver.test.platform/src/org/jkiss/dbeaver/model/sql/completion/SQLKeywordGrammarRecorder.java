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
package org.jkiss.dbeaver.model.sql.completion;

import org.antlr.v4.runtime.atn.*;
import org.jkiss.dbeaver.model.impl.sql.BasicSQLDialect;
import org.jkiss.dbeaver.model.lsm.LSMAnalyzer;
import org.jkiss.dbeaver.model.lsm.LSMAnalyzerParameters;
import org.jkiss.dbeaver.model.lsm.sql.dialect.LSMDialectRegistry;
import org.jkiss.dbeaver.model.lsm.sql.impl.syntax.SQLStandardParser;
import org.jkiss.dbeaver.model.sql.SQLSyntaxManager;
import org.jkiss.dbeaver.model.stm.*;
import org.jkiss.dbeaver.runtime.DBWorkbench;
import org.jkiss.junit.DBeaverUnitTest;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.condition.EnabledIfEnvironmentVariable;

import java.io.IOException;
import java.io.PrintWriter;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.List;
import java.util.TreeSet;

/**
 * Writes the data of the keyword filter of the Rust port in {@code rust/crates/bobr-sql}: the parser network
 * of the LSM grammar, and the words the Java engine predicts after some beginnings of statements.
 * Does nothing unless {@code BOBR_SQL_GRAMMAR} names the output directory, see the crate README.
 */
@EnabledIfEnvironmentVariable(named = "BOBR_SQL_GRAMMAR", matches = ".+")
public class SQLKeywordGrammarRecorder extends DBeaverUnitTest {

    // The rules whose words are names, not keywords: the list of LSMInspections.
    private static final int[] NAME_RULES = {
        SQLStandardParser.RULE_tableName,
        SQLStandardParser.RULE_columnReference,
        SQLStandardParser.RULE_identifier,
        SQLStandardParser.RULE_columnName,
        SQLStandardParser.RULE_nonReserved,
        SQLStandardParser.RULE_anyUnexpected,
        SQLStandardParser.RULE_anyWord,
        SQLStandardParser.RULE_correlationName,
        SQLStandardParser.RULE_tableHintKeywords
    };

    private static final String[] BEGINNINGS = {
        "SELECT ", "SELECT * ", "SELECT a ", "SELECT a, ", "SELECT DISTINCT ", "SELECT * FROM ", "SELECT * FROM t ",
        "SELECT * FROM t AS x ", "SELECT * FROM t, ", "SELECT * FROM t WHERE ", "SELECT * FROM t WHERE a ",
        "SELECT * FROM t WHERE a = 1 ", "SELECT * FROM t WHERE a IS ", "SELECT * FROM t WHERE a NOT ",
        "SELECT * FROM t WHERE a IN ", "SELECT * FROM t WHERE a BETWEEN 1 ", "SELECT * FROM t WHERE (a = 1) ",
        "SELECT * FROM t JOIN ", "SELECT * FROM t JOIN u ", "SELECT * FROM t LEFT ", "SELECT * FROM t LEFT OUTER ",
        "SELECT * FROM t JOIN u ON ", "SELECT * FROM t JOIN u ON t.a = u.a ", "SELECT * FROM t GROUP ",
        "SELECT * FROM t GROUP BY a ", "SELECT * FROM t GROUP BY a HAVING count(*) > 1 ", "SELECT * FROM t ORDER ",
        "SELECT * FROM t ORDER BY a ", "SELECT * FROM t ORDER BY a DESC ", "SELECT * FROM t LIMIT 1 ",
        "SELECT * FROM t UNION ", "SELECT * FROM (SELECT 1) x ", "SELECT CASE ", "SELECT CASE WHEN a = 1 ",
        "SELECT CASE WHEN a THEN 1 ", "SELECT CAST(a ", "SELECT count(*) ", "SELECT 1 + ", "SELECT a FROM s.t ",
        "WITH c AS ", "WITH c AS (SELECT 1) ", "INSERT ", "INSERT INTO ", "INSERT INTO t ", "INSERT INTO t (a) ",
        "INSERT INTO t (a) VALUES (1) ", "UPDATE ", "UPDATE t ", "UPDATE t SET ", "UPDATE t SET a = 1 ", "DELETE ",
        "DELETE FROM ", "DELETE FROM t ", "DELETE FROM t WHERE a = 1 ", "CREATE ", "CREATE TABLE ",
        "CREATE TABLE t (a int ", "CREATE VIEW v ", "ALTER ", "ALTER TABLE t ", "ALTER TABLE t ADD ", "DROP ",
        "DROP TABLE ", "DROP TABLE t ", "SET ", "GRANT "
    };

    @Test
    public void record() throws IOException {
        Path out = Path.of(System.getenv("BOBR_SQL_GRAMMAR"));
        Files.createDirectories(out);
        writeGrammar(out.resolve("grammar.tsv"));
        writeWords(out.resolve("keywords.tsv"));
    }

    private static void writeGrammar(Path file) throws IOException {
        try (PrintWriter out = new PrintWriter(Files.newBufferedWriter(file, StandardCharsets.UTF_8))) {
            ATN atn = SQLStandardParser._ATN;
            var reserved = BasicSQLDialect.INSTANCE.getReservedWords();
            for (int token = 1; token <= atn.maxTokenType; token++) {
                String symbol = SQLStandardParser.VOCABULARY.getSymbolicName(token);
                String literal = SQLStandardParser.VOCABULARY.getLiteralName(token);
                boolean isReserved = reserved.contains(SQLStandardParser.VOCABULARY.getDisplayName(token));
                out.print("token\t" + token + "\t" + (symbol == null ? "" : symbol) + "\t"
                    + (literal == null ? "" : literal) + "\t" + (isReserved ? 1 : 0) + "\n");
            }
            for (int rule : NAME_RULES) {
                out.print("name\t" + rule + "\n");
            }
            out.print("start\t" + atn.ruleToStartState[SQLStandardParser.RULE_sqlQuery].stateNumber + "\n");
            for (ATNState state : atn.states) {
                if (state == null) {
                    continue;
                }
                if (state.getStateType() == ATNState.RULE_STOP) {
                    out.print("stop\t" + state.stateNumber + "\n");
                    continue;
                }
                for (Transition transition : state.getTransitions()) {
                    String head = state.stateNumber + "\t" + transition.target.stateNumber;
                    if (transition instanceof RuleTransition rule) {
                        out.print("rule\t" + head + "\t" + rule.followState.stateNumber + "\t" + rule.target.ruleIndex + "\n");
                    } else if (transition.isEpsilon()) {
                        out.print("skip\t" + head + "\n");
                    } else if (!(transition instanceof NotSetTransition) && !(transition instanceof WildcardTransition)) {
                        out.print("match\t" + head);
                        for (var interval : transition.label().getIntervals()) {
                            out.print("\t" + interval.a + "-" + interval.b);
                        }
                        out.print("\n");
                    } else {
                        // Anything but the listed tokens: matched, never offered.
                        out.print("any\t" + head);
                        if (transition instanceof NotSetTransition not) {
                            for (var interval : not.label().getIntervals()) {
                                out.print("\t" + interval.a + "-" + interval.b);
                            }
                        }
                        out.print("\n");
                    }
                }
            }
        }
    }

    private static void writeWords(Path file) throws IOException {
        var syntaxManager = new SQLSyntaxManager();
        syntaxManager.init(BasicSQLDialect.INSTANCE, DBWorkbench.getPlatform().getPreferenceStore());
        LSMAnalyzer analyzer = LSMDialectRegistry.getInstance()
            .getAnalyzerFactoryForDialect(BasicSQLDialect.INSTANCE)
            .createAnalyzer(LSMAnalyzerParameters.forDialect(BasicSQLDialect.INSTANCE, syntaxManager));
        try (PrintWriter out = new PrintWriter(Files.newBufferedWriter(file, StandardCharsets.UTF_8))) {
            for (String beginning : BEGINNINGS) {
                STMTreeNode tree = analyzer.parseSqlQueryTree(STMSource.fromString(beginning), new STMSkippingErrorListener());
                var inspection = new LSMInspections(BasicSQLDialect.INSTANCE, tree)
                    .prepareAbstractSyntaxInspection(beginning.length());
                List<String> words = inspection == null
                    ? List.of()
                    : List.copyOf(new TreeSet<>(inspection.predictedWords()));
                out.print(beginning + "\t" + String.join(" ", words) + "\n");
            }
        }
    }
}
