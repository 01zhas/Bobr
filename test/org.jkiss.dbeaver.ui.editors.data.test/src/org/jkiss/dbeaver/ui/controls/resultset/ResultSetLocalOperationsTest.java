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
package org.jkiss.dbeaver.ui.controls.resultset;

import org.jkiss.code.NotNull;
import org.jkiss.code.Nullable;
import org.jkiss.dbeaver.model.DBPDataKind;
import org.jkiss.dbeaver.model.DBPDataSource;
import org.jkiss.dbeaver.model.data.DBDAttributeBinding;
import org.jkiss.dbeaver.model.data.DBDAttributeConstraint;
import org.jkiss.dbeaver.model.data.DBDValueHandler;
import org.jkiss.dbeaver.model.exec.DBCResultSet;
import org.jkiss.dbeaver.model.runtime.VoidProgressMonitor;
import org.jkiss.dbeaver.ui.controls.findandreplace.SearchQuickFilterInfo;
import org.junit.jupiter.api.AfterEach;
import org.junit.jupiter.api.Assertions;
import org.junit.jupiter.api.BeforeEach;
import org.junit.jupiter.api.Test;
import org.mockito.Mockito;

import java.math.BigDecimal;
import java.sql.Timestamp;
import java.util.Arrays;
import java.util.Comparator;
import java.util.List;
import java.util.Locale;
import java.util.TimeZone;

/**
 * Fixes the order and the numbers of loaded rows that any other implementation of local filtering and sorting must keep.
 * Rows are identified by the value of the first column, it never changes. Expected lists are written by hand.
 */
public class ResultSetLocalOperationsTest {

    private static final Object[][] ROWS = {
        {1, "Алматы", new BigDecimal("10"), Timestamp.valueOf("2026-01-02 00:00:00")},
        {2, "алматы", new BigDecimal("2"), Timestamp.valueOf("2026-01-01 00:00:00")},
        {3, null, new BigDecimal("10.0"), null},
        {4, "", null, Timestamp.valueOf("2026-01-02 00:00:00")},
        {5, "10", new BigDecimal("2.50"), Timestamp.valueOf("2026-01-02 00:00:00.000000001")},
        {6, "2", new BigDecimal("-1"), Timestamp.valueOf("2025-12-31 23:59:59")},
        // Equal as double
        {7, "almaty", new BigDecimal("9007199254740993"), null},
        {8, "Astana", new BigDecimal("9007199254740992"), Timestamp.valueOf("2026-03-01 00:00:00")},
    };

    private final Locale defaultLocale = Locale.getDefault();
    private final TimeZone defaultTimeZone = TimeZone.getDefault();

    private final DBPDataSource dataSource = Mockito.mock(DBPDataSource.class, Mockito.RETURNS_DEEP_STUBS);
    private final DBCResultSet resultSet = Mockito.mock(DBCResultSet.class);
    private final DBDAttributeBinding id = attribute(0, "id", DBPDataKind.NUMERIC);
    private final DBDAttributeBinding name = attribute(1, "name", DBPDataKind.STRING);
    private final DBDAttributeBinding amount = attribute(2, "amount", DBPDataKind.NUMERIC);
    private final DBDAttributeBinding created = attribute(3, "created", DBPDataKind.DATETIME);
    private final ResultSetModel model = new ResultSetModel();

    @BeforeEach
    public void loadRows() {
        Locale.setDefault(Locale.ROOT);
        TimeZone.setDefault(TimeZone.getTimeZone("UTC"));
        load(ROWS);
        Mockito.clearInvocations(resultSet, dataSource);
    }

    @AfterEach
    public void checkThatServerWasNotUsed() throws Exception {
        Locale.setDefault(defaultLocale);
        TimeZone.setDefault(defaultTimeZone);
        Mockito.verify(resultSet, Mockito.never()).nextRow();
        Mockito.verify(dataSource, Mockito.never()).getDefaultInstance();
    }

    @Test
    public void loadedRowsKeepTheirOrder() {
        assertRows(1, 2, 3, 4, 5, 6, 7, 8);
        assertRowNumbers(0, 1, 2, 3, 4, 5, 6, 7);
        Assertions.assertEquals(8, model.getFetchedRowCount());
    }

    @Test
    public void stringsIgnoreCaseAndNullIsTheGreatest() {
        sort(name);
        // Numbers in strings are compared as text, equal keys keep the loaded order
        assertRows(4, 5, 6, 7, 8, 1, 2, 3);
        assertRowNumbers(3, 4, 5, 6, 7, 0, 1, 2);

        order(name, 1, true);
        model.resetOrdering(name);
        // Descending order turns the comparison, not the list: 1 is still before 2
        assertRows(3, 1, 2, 8, 7, 6, 5, 4);
    }

    @Test
    public void decimalsAreComparedExactlyAndIgnoreScale() {
        sort(amount);
        assertRows(6, 2, 5, 1, 3, 8, 7, 4);
    }

    @Test
    public void numbersOfDifferentClassesAreComparedAsDouble() {
        load(new Object[][]{
            {1, null, 9007199254740993L, null},
            {2, null, new BigDecimal("9007199254740992"), null},
            {3, null, 2, null},
        });
        sort(amount);
        // As exact numbers 2 would be before 1
        assertRows(3, 1, 2);
    }

    @Test
    public void datesAreComparedWithNanoseconds() {
        sort(created);
        assertRows(6, 2, 1, 4, 5, 8, 3, 7);
    }

    @Test
    public void secondColumnOrdersEqualKeysOfTheFirst() {
        order(name, 1, false);
        sort(amount, 2);
        assertRows(4, 5, 6, 7, 8, 2, 1, 3);

        // The order positions decide, not the column positions
        order(amount, 1, false);
        order(name, 2, true);
        model.resetOrdering(name);
        assertRows(6, 2, 5, 3, 1, 8, 7, 4);
    }

    @Test
    public void removedOrderingRestoresLoadedOrder() {
        order(name, 1, false);
        sort(amount, 2);
        order(name, 0, false);
        order(amount, 0, false);
        model.resetOrdering(List.of(name, amount));
        assertRows(1, 2, 3, 4, 5, 6, 7, 8);
        assertRowNumbers(0, 1, 2, 3, 4, 5, 6, 7);
    }

    @Test
    public void customComparatorReplacesDefaultRules() {
        useComparator(name, Comparator.comparing(value -> String.valueOf(value).length()));
        sort(name);
        // Lengths: 4 has 0, 6 has 1, 5 has 2, 3 is "null"
        assertRows(4, 6, 5, 3, 1, 2, 7, 8);
    }

    /**
     * Existing defect, see BOBR-156: the comparator of the clicked column is used for all ordered columns.
     */
    @Test
    public void comparatorOfClickedColumnIsUsedForOtherColumns() {
        useComparator(name, Comparator.comparing(String::valueOf));
        order(amount, 1, false);
        order(name, 2, false);

        model.resetOrdering(amount);
        assertRows(6, 2, 5, 1, 3, 8, 7, 4);
        // The same ordering, but amounts are compared as text now
        model.resetOrdering(name);
        assertRows(6, 1, 3, 2, 5, 8, 7, 4);
    }

    @Test
    public void filterLooksForTextInAnyColumn() {
        filter("алматы", false);
        assertRows(1, 2);
        assertRowNumbers(0, 1);
        Assertions.assertEquals(2, model.getRowCount());
        Assertions.assertEquals(8, model.getFetchedRowCount());

        filter("алматы", true);
        assertRows(2);
        assertRowNumbers(1);

        // 5 has it in the string, 1 and 3 in the number
        filter("10", false);
        assertRows(1, 3, 5);
        assertRowNumbers(0, 2, 4);

        filter("2026-01-02", false);
        assertRows(1, 4, 5);
    }

    @Test
    public void filterWithoutMatchesHidesAllRows() {
        // NULL is skipped, it is not the text "null"
        filter("null", false);
        assertRows();
        Assertions.assertTrue(model.isEmpty());
        Assertions.assertEquals(8, model.getFetchedRowCount());

        model.setQuickFilter(null);
        assertRows(1, 2, 3, 4, 5, 6, 7, 8);
        Assertions.assertFalse(model.isEmpty());
    }

    @Test
    public void emptyResultCanBeFilteredAndSorted() {
        load(new Object[0][]);
        filter("a", false);
        sort(name);
        assertRows();
        Assertions.assertEquals(0, model.getFetchedRowCount());
        model.setQuickFilter(null);
        assertRows();
    }

    @Test
    public void filterKeepsCurrentOrderAndItsRemovalToo() {
        sort(amount);
        filter("а", false);
        assertRows(2, 1);
        assertRowNumbers(1, 0);
        model.setQuickFilter(null);
        assertRows(6, 2, 5, 1, 3, 8, 7, 4);
    }

    @Test
    public void appendedRowsAreNotSortedUntilTheNextOrdering() {
        sort(amount);
        append(new Object[]{9, "Aktau", new BigDecimal("0"), null});
        assertRows(6, 2, 5, 1, 3, 8, 7, 4, 9);
        assertRowNumbers(5, 1, 4, 0, 2, 7, 6, 3, 8);
        model.resetOrdering(amount);
        assertRows(6, 9, 2, 5, 1, 3, 8, 7, 4);
    }

    /**
     * Existing defect, see BOBR-157: sorting does not change the visible order while a filter is active.
     */
    @Test
    public void filterThenAppendThenSort() {
        filter("алматы", false);
        append(
            new Object[]{9, "АЛМАТЫ", new BigDecimal("5"), null},
            new Object[]{10, "Aktau", new BigDecimal("0"), null});
        assertRows(1, 2, 9);
        assertRowNumbers(0, 1, 8);
        Assertions.assertEquals(10, model.getFetchedRowCount());

        sort(amount);
        assertRows(1, 2, 9);

        filter("алматы", false);
        assertRows(2, 9, 1);
        assertRowNumbers(1, 8, 0);
        model.setQuickFilter(null);
        assertRows(6, 10, 2, 5, 9, 1, 3, 8, 7, 4);
    }

    @Test
    public void rowOfPreviousResultIsNotTheRowWithTheSameNumber() {
        ResultSetRow selected = model.getRow(0);
        Assertions.assertTrue(model.containsRow(selected));

        load(new Object[][]{{101, "Aktau", null, null}, {102, "Алматы", null, null}});
        ResultSetRow current = model.getRow(0);
        assertRows(101, 102);
        // equals looks only at the numbers, so only the identity tells the rows apart
        Assertions.assertEquals(selected, current);
        Assertions.assertNotSame(selected, current);
        Assertions.assertFalse(model.containsRow(selected));
        Assertions.assertTrue(model.containsRow(current));
        Assertions.assertEquals(1, selected.getValues()[0]);
    }

    @Test
    public void filterStaysForTheNextResultAndHiddenRowsAreStillContained() {
        ResultSetRow hidden = model.getRow(4);
        filter("алматы", false);
        Assertions.assertTrue(model.containsRow(hidden));

        load(new Object[][]{{101, "Aktau", null, null}, {102, "Алматы", null, null}});
        assertRows(102);
        assertRowNumbers(1);
        Assertions.assertEquals(2, model.getFetchedRowCount());
        Assertions.assertFalse(model.containsRow(hidden));
    }

    private void load(@NotNull Object[][] rows) {
        model.setMetaData(resultSet, new DBDAttributeBinding[]{id, name, amount, created});
        model.setData(new VoidProgressMonitor(), Arrays.asList(rows));
    }

    private void append(@NotNull Object[]... rows) {
        model.appendData(new VoidProgressMonitor(), Arrays.asList(rows), false);
    }

    private void filter(@NotNull String text, boolean caseSensitive) {
        model.setQuickFilter(new SearchQuickFilterInfo(text, caseSensitive, false, false));
    }

    private void sort(@NotNull DBDAttributeBinding attribute) {
        sort(attribute, 1);
    }

    private void sort(@NotNull DBDAttributeBinding attribute, int position) {
        order(attribute, position, false);
        model.resetOrdering(attribute);
    }

    private void order(@NotNull DBDAttributeBinding attribute, int position, boolean descending) {
        DBDAttributeConstraint constraint = model.getDataFilter().getConstraint(attribute);
        Assertions.assertNotNull(constraint);
        constraint.setOrderPosition(position);
        constraint.setOrderDescending(descending);
    }

    private void assertRows(@NotNull Integer... ids) {
        List<ResultSetRow> rows = model.getAllRows();
        Assertions.assertEquals(List.of(ids), rows.stream().map(row -> row.getValues()[0]).toList());
        Assertions.assertEquals(ids.length, model.getRowCount());
        for (int i = 0; i < ids.length; i++) {
            Assertions.assertEquals(i, rows.get(i).getVisualNumber());
            Assertions.assertSame(rows.get(i), model.getRow(i));
        }
    }

    private void assertRowNumbers(@NotNull Integer... numbers) {
        Assertions.assertEquals(List.of(numbers), model.getAllRows().stream().map(ResultSetRow::getRowNumber).toList());
    }

    private static void useComparator(@NotNull DBDAttributeBinding attribute, @Nullable Comparator<Object> comparator) {
        Mockito.when(attribute.getValueHandler().getComparator()).thenReturn(comparator);
    }

    @NotNull
    private DBDAttributeBinding attribute(int position, @NotNull String name, @NotNull DBPDataKind kind) {
        DBDAttributeBinding attribute = Mockito.mock(DBDAttributeBinding.class);
        DBDValueHandler handler = Mockito.mock(DBDValueHandler.class);
        Mockito.when(attribute.getOrdinalPosition()).thenReturn(position);
        Mockito.when(attribute.getName()).thenReturn(name);
        Mockito.when(attribute.getDataKind()).thenReturn(kind);
        Mockito.when(attribute.getTopParent()).thenReturn(attribute);
        Mockito.when(attribute.getDataSource()).thenReturn(dataSource);
        Mockito.when(attribute.getValueHandler()).thenReturn(handler);
        Mockito.when(attribute.matches(Mockito.same(attribute), Mockito.anyBoolean())).thenReturn(true);
        return attribute;
    }
}
