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

import org.eclipse.jface.text.BadLocationException;
import org.eclipse.jface.text.Document;
import org.jkiss.code.NotNull;
import org.jkiss.dbeaver.DBException;
import org.jkiss.dbeaver.model.runtime.VoidProgressMonitor;
import org.jkiss.dbeaver.model.sql.analyzer.builder.TableAttributeContainerBuilder;
import org.jkiss.dbeaver.model.sql.analyzer.builder.request.RequestBuilder;
import org.jkiss.dbeaver.model.sql.analyzer.builder.request.RequestResult;
import org.jkiss.dbeaver.model.sql.semantics.completion.SQLQueryCompletionItemKind;
import org.jkiss.dbeaver.model.sql.semantics.completion.SQLQueryCompletionProposal;
import org.jkiss.dbeaver.model.struct.DBSEntityAttribute;
import org.jkiss.dbeaver.model.struct.rdb.DBSTable;
import org.jkiss.junit.DBeaverUnitTest;
import org.junit.jupiter.api.Assertions;
import org.junit.jupiter.api.BeforeEach;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.params.ParameterizedTest;
import org.junit.jupiter.params.provider.CsvSource;
import org.junit.jupiter.params.provider.ValueSource;

import java.util.List;
import java.util.concurrent.CompletableFuture;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicBoolean;

import static org.mockito.ArgumentMatchers.any;
import static org.mockito.Mockito.clearInvocations;
import static org.mockito.Mockito.times;
import static org.mockito.Mockito.verify;
import static org.mockito.Mockito.when;

/**
 * Reference for the SQL completion of the native client: the default engine (SQLQueryCompletionAnalyzer), two schemas
 * with the same table name and different columns. '|' is the caret. Items keep the order of the engine, the editor sorts them later.
 */
public class BobrCompletionContextTest extends DBeaverUnitTest {
    private static final int TIMEOUT_SECONDS = 30;

    private RequestResult connection;
    private TableAttributeContainerBuilder s1Orders;

    @BeforeEach
    public void init() throws DBException {
        connection = RequestBuilder.schemas(d -> {
            d.schema("s1", s -> {
                s1Orders = s.tableBuilder("orders", t -> t.attribute("id").attribute("customer").attribute("total"));
                s.table("items", t -> t.attribute("order_id").attribute("sku"));
            });
            d.schema("s2", s -> {
                s.table("orders", t -> t.attribute("id").attribute("vendor"));
                s.table("Mixed Case", t -> t.attribute("Odd Name").attribute("plain"));
            });
        }).prepare();
    }

    @ParameterizedTest
    @CsvSource(delimiter = ';', quoteCharacter = '`', value = {
        "SELECT o.| FROM s1.orders o; id, customer, total",
        "SELECT o.| FROM s2.orders o; id, vendor",
        "SELECT o.cu| FROM s1.orders o; customer",
        "SELECT o.| FROM s1.orders o WHERE o.id = '😀'; id, customer, total",
        "SELECT 'яя東', o.cu| FROM s1.orders o; customer",
        // CTE, including one that hides a table
        "WITH c AS (SELECT id, customer AS who FROM s1.orders) SELECT c.| FROM c; id, who",
        "WITH orders AS (SELECT sku FROM s1.items) SELECT o.| FROM orders o; sku",
        // Quoted identifiers
        "SELECT m.| FROM s2.\"Mixed Case\" m; \"Odd Name\", plain",
        "SELECT m.\"Od|\" FROM s2.\"Mixed Case\" m; \"Odd Name\"",
        // Unfinished JOIN
        "SELECT * FROM s1.orders o JOIN s1.items i ON i.|; order_id, sku",
        "SELECT * FROM s1.orders o JOIN s1.items i ON o.|; id, customer, total",
        // Tables
        "SELECT * FROM s1.|; orders o, items i",
        "SELECT * FROM s1.ord|; orders o",
        // The same column of two tables is offered with a qualifier
        "SELECT id| FROM s1.orders a, s2.orders b; a.id, b.id",
        "SELECT id| FROM s1.orders, s2.orders; s1.orders.id, s2.orders.id",
        // An ambiguous name means the last table
        "SELECT orders.| FROM s1.orders, s2.orders; id, vendor",
        "SELECT * FROM s1.orders o JOIN s2.orders o ON o.|; id, vendor",
    })
    public void testProposals(String sql, String expected) throws DBException {
        Assertions.assertEquals(expected, texts(connection.requestNewProposals(sql)));
    }

    @ParameterizedTest
    @CsvSource(delimiter = ';', quoteCharacter = '`', value = {
        "SELECT o.cu| FROM s1.orders o; SELECT o.customer FROM s1.orders o",
        "SELECT 'яя東', o.cu| FROM s1.orders o; SELECT 'яя東', o.customer FROM s1.orders o",
        "SELECT * FROM s1.ord|; SELECT * FROM s1.orders o",
        "SELECT id| FROM s1.orders a, s2.orders b; SELECT a.id FROM s1.orders a, s2.orders b",
        // Known behavior: the closing quote after the caret stays and is doubled
        "SELECT m.\"Od|\" FROM s2.\"Mixed Case\" m; SELECT m.\"Odd Name\"\" FROM s2.\"Mixed Case\" m",
    })
    public void testInsertFirstProposal(String sql, String expected) throws DBException, BadLocationException {
        SQLQueryCompletionProposal proposal = connection.requestNewProposals(sql).getFirst();
        Document document = new Document(sql.replace("|", ""));
        document.replace(proposal.getReplacementOffset(), proposal.getReplacementLength(), proposal.getReplacementString());
        Assertions.assertEquals(expected, document.get());
    }

    @Test
    public void testActiveSchemaResolvesUnqualifiedName() throws DBException {
        String columns = "SELECT o.| FROM orders o";
        String tables = "SELECT * FROM ord|";
        Assertions.assertEquals("", texts(connection.requestNewProposals(columns)));
        Assertions.assertEquals("", texts(connection.requestNewProposals(tables)));
        connection.setActiveSchema("s1");
        Assertions.assertEquals("id, customer, total", texts(connection.requestNewProposals(columns)));
        Assertions.assertEquals("orders o", texts(connection.requestNewProposals(tables)));
        connection.setActiveSchema("s2");
        Assertions.assertEquals("id, vendor", texts(connection.requestNewProposals(columns)));
        // A qualified name does not depend on the active schema
        Assertions.assertEquals("id, customer, total", texts(connection.requestNewProposals("SELECT o.| FROM s1.orders o")));
    }

    @Test
    public void testPreviousQueryDoesNotAffectAlias() throws DBException {
        String previous = "SELECT '😀', o.id FROM s1.orders o;\n";
        String script = previous + "SELECT o.| FROM s2.orders o;";
        List<? extends SQLQueryCompletionProposal> proposals = connection.requestNewScriptProposals(script);
        Assertions.assertEquals("id, vendor", texts(proposals));
        Assertions.assertEquals(script.indexOf('|'), proposals.getFirst().getReplacementOffset());
        Assertions.assertEquals("", texts(connection.requestNewScriptProposals(previous + "SELECT o.| FROM missing;")));
    }

    /** Known defect BOBR-176: the parser counts code points, the editor counts UTF-16 units. */
    @ParameterizedTest
    @ValueSource(strings = {
        "SELECT '😀', o.| FROM s1.orders o",
        "SELECT /* 😀 */ o.cu| FROM s1.orders o",
        "SELECT 1 AS \"😀\", o.cu| FROM s1.orders o",
    })
    public void testEmojiBeforeCaretLosesColumns(String sql) throws DBException {
        List<? extends SQLQueryCompletionProposal> proposals = connection.requestNewProposals(sql);
        Assertions.assertFalse(proposals.isEmpty());
        for (SQLQueryCompletionProposal proposal : proposals) {
            Assertions.assertEquals(SQLQueryCompletionItemKind.RESERVED, proposal.getItemKind());
        }
    }

    @Test
    public void testColumnsAreReadOnceUntilQueryIsParsedAgain() throws DBException {
        DBSTable table = s1Orders.build();
        clearInvocations(table);
        RequestResult.PreparedQuery query = connection.prepareQuery("SELECT o. FROM s1.orders o");
        verify(table, times(1)).getAttributes(any());
        int caret = "SELECT o.".length();
        for (int i = 0; i < 10; i++) {
            Assertions.assertEquals("id, customer, total", texts(connection.requestNewProposals(query, caret)));
        }
        verify(table, times(1)).getAttributes(any());

        // Refresh of metadata is visible only after the query is parsed again
        s1Orders.attribute("added");
        Assertions.assertEquals("id, customer, total", texts(connection.requestNewProposals(query, caret)));
        query = connection.prepareQuery("SELECT o. FROM s1.orders o");
        Assertions.assertEquals("id, customer, total, added", texts(connection.requestNewProposals(query, caret)));
        verify(table, times(2)).getAttributes(any());
    }

    @Test
    public void testLateAnswerKeepsItsConnection() throws Exception {
        TableAttributeContainerBuilder[] lateTable = new TableAttributeContainerBuilder[1];
        RequestResult late = RequestBuilder.schemas(d -> d.schema("s1", s ->
            lateTable[0] = s.tableBuilder("orders", t -> t.attribute("late_column")))).prepare();
        CountDownLatch started = new CountDownLatch(1);
        CountDownLatch release = new CountDownLatch(1);
        List<DBSEntityAttribute> columns = lateTable[0].getChildren();
        DBSTable table = lateTable[0].build();
        when(table.getAttributes(any())).then(x -> {
            started.countDown();
            Assertions.assertTrue(release.await(TIMEOUT_SECONDS, TimeUnit.SECONDS));
            return columns;
        });

        String sql = "SELECT o.| FROM s1.orders o";
        CompletableFuture<List<? extends SQLQueryCompletionProposal>> lateAnswer = CompletableFuture.supplyAsync(() -> {
            try {
                return late.requestNewProposals(sql);
            } catch (DBException e) {
                throw new IllegalStateException(e);
            }
        });
        try {
            Assertions.assertTrue(started.await(TIMEOUT_SECONDS, TimeUnit.SECONDS));
            Assertions.assertEquals("id, customer, total", texts(connection.requestNewProposals(sql)));
            Assertions.assertFalse(lateAnswer.isDone());
        } finally {
            release.countDown();
        }
        Assertions.assertEquals("late_column", texts(lateAnswer.get(TIMEOUT_SECONDS, TimeUnit.SECONDS)));
        Assertions.assertEquals("id, customer, total", texts(connection.requestNewProposals(sql)));
    }

    @Test
    public void testCanceledRecognitionGivesNoModel() throws DBException {
        AtomicBoolean canceled = new AtomicBoolean();
        VoidProgressMonitor monitor = new VoidProgressMonitor() {
            @Override
            public boolean isCanceled() {
                return canceled.get();
            }
        };
        String sql = "SELECT o.id FROM s1.orders o";
        Assertions.assertNotNull(connection.recognizeModel(sql, monitor));
        List<DBSEntityAttribute> columns = s1Orders.getChildren();
        DBSTable table = s1Orders.build();
        when(table.getAttributes(any())).then(x -> {
            canceled.set(true);
            return columns;
        });
        Assertions.assertNull(connection.recognizeModel(sql, monitor));
        canceled.set(false);
        when(table.getAttributes(any())).then(x -> columns);
        Assertions.assertEquals("id, customer, total", texts(connection.requestNewProposals("SELECT o.| FROM s1.orders o")));
    }

    @NotNull
    private static String texts(@NotNull List<? extends SQLQueryCompletionProposal> proposals) {
        return String.join(", ", proposals.stream().map(SQLQueryCompletionProposal::getReplacementString).toList());
    }
}
