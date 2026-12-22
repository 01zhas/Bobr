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
package org.jkiss.dbeaver.tools.transfer;

import org.jkiss.code.NotNull;
import org.jkiss.code.Nullable;
import org.jkiss.dbeaver.DBException;
import org.jkiss.dbeaver.model.DBPDataKind;
import org.jkiss.dbeaver.model.data.DBDAttributeBinding;
import org.jkiss.dbeaver.model.data.DBDContent;
import org.jkiss.dbeaver.model.data.DBDContentStorage;
import org.jkiss.dbeaver.model.data.DBDDataFormatter;
import org.jkiss.dbeaver.model.data.DBDDataFormatterProfile;
import org.jkiss.dbeaver.model.data.DBDDisplayFormat;
import org.jkiss.dbeaver.model.data.DBDFormatSettings;
import org.jkiss.dbeaver.model.data.DBDValueHandler;
import org.jkiss.dbeaver.model.exec.DBCException;
import org.jkiss.dbeaver.model.exec.DBCExecutionContext;
import org.jkiss.dbeaver.model.exec.DBCResultSet;
import org.jkiss.dbeaver.model.exec.DBCSession;
import org.jkiss.dbeaver.model.impl.data.formatters.NumberDataFormatter;
import org.jkiss.dbeaver.model.impl.data.formatters.NumberFormatSample;
import org.jkiss.dbeaver.model.impl.jdbc.data.JDBCCollection;
import org.jkiss.dbeaver.model.impl.jdbc.data.JDBCContentCLOB;
import org.jkiss.dbeaver.model.impl.jdbc.data.JDBCContentChars;
import org.jkiss.dbeaver.model.impl.jdbc.data.handlers.JDBCArrayValueHandler;
import org.jkiss.dbeaver.model.impl.jdbc.data.handlers.JDBCNumberValueHandler;
import org.jkiss.dbeaver.model.impl.jdbc.data.handlers.JDBCStringValueHandler;
import org.jkiss.dbeaver.model.runtime.VoidProgressMonitor;
import org.jkiss.dbeaver.model.struct.DBSDataType;
import org.jkiss.dbeaver.model.struct.DBSTypedObject;
import org.jkiss.dbeaver.tools.transfer.stream.IStreamDataExporterSite;
import org.jkiss.dbeaver.tools.transfer.stream.StreamConsumerSettings;
import org.jkiss.dbeaver.tools.transfer.stream.exporter.DataExporterCSV;
import org.jkiss.junit.DBeaverUnitTest;
import org.jkiss.util.ParametrizedTestsUtil;
import org.jkiss.utils.ArrayUtils;
import org.junit.jupiter.api.BeforeEach;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.extension.ExtensionContext;
import org.junit.jupiter.params.ParameterizedTest;
import org.junit.jupiter.params.provider.Arguments;
import org.junit.jupiter.params.provider.ArgumentsProvider;
import org.junit.jupiter.params.provider.ArgumentsSource;
import org.junit.jupiter.params.provider.MethodSource;
import org.junit.jupiter.params.provider.ValueSource;
import org.junit.jupiter.params.support.ParameterDeclarations;
import org.mockito.Mock;

import java.io.*;
import java.math.BigDecimal;
import java.util.*;
import java.util.stream.Stream;

import static org.junit.jupiter.api.Assertions.*;
import static org.mockito.ArgumentMatchers.any;
import static org.mockito.Mockito.doAnswer;
import static org.mockito.Mockito.mock;
import static org.mockito.Mockito.when;

public class DataExporterCSVTest extends DBeaverUnitTest {
    // must be used in expectedTemplate as separator
    private static final String DEFAULT_VALUE_SEPARATOR = ",";
    // must be used in expectedTemplate as quote
    private static final String DEFAULT_QUOTE = "\"";

    private static final String ALTERNATIVE_VALUE_SEPARATOR = ";";
    private static final String ALTERNATIVE_QUOTE = "~";

    private DataExporterCSV dataExporterCSV;
    private StringWriter stringWriter;

    @Mock
    private IStreamDataExporterSite site;

    @Mock
    private DBCSession dbcSession;

    @Mock
    private DBCResultSet resultSetMock;

    private Map<String, Object> properties;

    private String rowsSeparator;

    private DBDAttributeBinding[] columns;

    @BeforeEach
    public void setUp() {
        properties = new HashMap<>();

        columns = new DBDAttributeBinding[]{};
        rowsSeparator = "\n";

        when(site.getProperties()).thenReturn(properties);
        when(site.getAttributes()).thenReturn(columns);
        writerReset();
    }

    private void writerReset() {
        stringWriter = new StringWriter();
        PrintWriter printWriter = new PrintWriter(stringWriter);
        when(site.getWriter()).thenReturn(printWriter);
    }

    @Test
    public void testExportHeader() throws DBException, IOException {
        // given
        addColumn("ID", "Identifier", JDBCStringValueHandler.INSTANCE);
        addColumn("NAME", "Name", JDBCStringValueHandler.INSTANCE);
        addColumn("AGE", "Age", JDBCStringValueHandler.INSTANCE);
        // when
        initExporter();
        dataExporterCSV.exportHeader(dbcSession);
        // then
        String expectedHeader = "\"IDENTIFIER\",\"NAME\",\"AGE\"" + rowsSeparator;
        assertEquals(expectedHeader, stringWriter.toString());
    }

    @Test
    public void testHeaderQuotingWhenNecessary() throws DBException, IOException {
        properties.put("headerQuoting", "when necessary");
        addColumn("DEVICE1", "DEVICE1", JDBCStringValueHandler.INSTANCE);
        addColumn("DEVICE2", "DEVICE2", JDBCStringValueHandler.INSTANCE);
        initExporter();

        dataExporterCSV.exportHeader(dbcSession);
        dataExporterCSV.exportRow(dbcSession, resultSetMock, new Object[]{"hi, there", "dear john"});
        dataExporterCSV.exportFooter(new VoidProgressMonitor());

        assertEquals("DEVICE1,DEVICE2\n\"hi, there\",dear john\n", stringWriter.toString());
    }

    @Test
    public void testHeaderQuotingWhenNecessaryWithSpecialCharacters() throws DBException, IOException {
        properties.put("headerQuoting", "when necessary");
        properties.put("quoteAlways", "all");
        addColumn("PLAIN", "PLAIN", JDBCStringValueHandler.INSTANCE);
        addColumn("COMMA", "A,B", JDBCStringValueHandler.INSTANCE);
        addColumn("QUOTE", "A\"B", JDBCStringValueHandler.INSTANCE);
        addColumn("NEWLINE", "A\nB", JDBCStringValueHandler.INSTANCE);
        initExporter();

        dataExporterCSV.exportHeader(dbcSession);

        assertEquals("PLAIN,\"A,B\",\"A\"\"B\",\"A\nB\"\n", stringWriter.toString());
    }

    @Test
    public void testHeaderQuotingNever() throws DBException, IOException {
        properties.put("headerQuoting", "never");
        addColumn("COMMA", "A,B", JDBCStringValueHandler.INSTANCE);
        addColumn("QUOTE", "A\"B", JDBCStringValueHandler.INSTANCE);
        initExporter();

        dataExporterCSV.exportHeader(dbcSession);
        dataExporterCSV.exportRow(dbcSession, resultSetMock, new Object[]{"hi, there", "dear john"});
        dataExporterCSV.exportFooter(new VoidProgressMonitor());

        assertEquals("A,B,A\"B\n\"hi, there\",dear john\n", stringWriter.toString());
    }

    @Test
    public void testQuoteNeverOverridesHeaderQuoting() throws DBException, IOException {
        properties.put(DataExporterCSV.PROP_QUOTE_NEVER, true);
        addColumn("COMMA", "A,B", JDBCStringValueHandler.INSTANCE);
        initExporter();

        dataExporterCSV.exportHeader(dbcSession);

        assertEquals("A,B\n", stringWriter.toString());
    }

    @Test
    public void testNotThrowsIfQuoteAndSeparatorAreSameCharAndQuoteNever() throws DBException {
        // given
        properties.put(DataExporterCSV.PROP_DELIMITER, ALTERNATIVE_VALUE_SEPARATOR);
        properties.put(DataExporterCSV.PROP_QUOTE_CHAR, ALTERNATIVE_VALUE_SEPARATOR);
        properties.put(DataExporterCSV.PROP_QUOTE_NEVER, true);
        dataExporterCSV = new DataExporterCSV();

        // then
        assertDoesNotThrow(() -> dataExporterCSV.init(site));
    }

    @Test
    public void testThrowsIfQuoteAndSeparatorAreSameChar() {
        // given
        properties.put(DataExporterCSV.PROP_DELIMITER, ALTERNATIVE_VALUE_SEPARATOR);
        properties.put(DataExporterCSV.PROP_QUOTE_CHAR, ALTERNATIVE_VALUE_SEPARATOR);
        // then
        dataExporterCSV = new DataExporterCSV();
        assertThrows(DBException.class, () -> dataExporterCSV.init(site));
    }

    @Test
    public void testThrowsIfQuoteAndSeparatorStartsWithQuote() {
        // given
        properties.put(DataExporterCSV.PROP_DELIMITER, ALTERNATIVE_QUOTE.repeat(2));
        properties.put(DataExporterCSV.PROP_QUOTE_CHAR, ALTERNATIVE_QUOTE);
        // then
        dataExporterCSV = new DataExporterCSV();
        assertThrows(DBException.class, () -> dataExporterCSV.init(site));
    }


    @ParameterizedTest
    @ArgumentsSource(SeparatorsAndContentCreatorProvider.class)
    public void testOneRowExport(
        @NotNull String valueSeparator,
        @NotNull String quoteSeparator,
        @NotNull RowContentCreator rowContentCreator
    )
    throws DBException, IOException {
        // given
        String[][] rows = {{"a", "b", "c"}};
        // then
        assertRowsEquals("a,b,c", valueSeparator, quoteSeparator, rowContentCreator, rows);
    }

    @ParameterizedTest
    @ArgumentsSource(SeparatorsAndContentCreatorProvider.class)
    public void testMultipleRowsExport(
        @NotNull String valueSeparator, @NotNull String quoteSeparator,
        @NotNull RowContentCreator rowContentCreator
    ) throws DBException, IOException {
        String[][] rows = {
            {"a", "b", "c"},
            {"d", "e", "f"},
            {"g", "h", "i"}
        };

        assertRowsEquals(
            """
                a,b,c
                d,e,f
                g,h,i""", valueSeparator, quoteSeparator, rowContentCreator, rows
        );
    }

    @ParameterizedTest
    @ArgumentsSource(SeparatorsAndContentCreatorProvider.class)
    public void testEmptyFields(
        @NotNull String valueSeparator, @NotNull String quoteSeparator,
        @NotNull RowContentCreator rowContentCreator
    ) throws DBException, IOException {
        String[][] rows = {
            {"", "", ""}
        };

        assertRowsEquals(
            "\"\",\"\",\"\"", valueSeparator, quoteSeparator, rowContentCreator, rows
        );
    }

    @ParameterizedTest
    @ArgumentsSource(SeparatorsAndContentCreatorProvider.class)
    public void testQuotedComma(
        @NotNull String valueSeparator, @NotNull String quoteSeparator,
        @NotNull RowContentCreator rowContentCreator
    ) throws DBException, IOException {
        String[][] rows = {
            {"a,b", "c", "d"}
        };

        assertRowsEquals("\"a,b\",c,d", valueSeparator, quoteSeparator, rowContentCreator, rows);
    }

    @ParameterizedTest
    @ArgumentsSource(SeparatorsAndContentCreatorProvider.class)
    public void testQuotedQuote(
        @NotNull String valueSeparator, @NotNull String quoteSeparator,
        @NotNull RowContentCreator rowContentCreator
    ) throws DBException, IOException {
        String[][] rows = {
            {"a\"b", "c", "d"}
        };

        assertRowsEquals("\"a\"\"b\",c,d", valueSeparator, quoteSeparator, rowContentCreator, rows);
    }

    @ParameterizedTest
    @ArgumentsSource(SeparatorsAndContentCreatorProvider.class)
    public void testQuotedNewLine(
        @NotNull String valueSeparator, @NotNull String quoteSeparator,
        @NotNull RowContentCreator rowContentCreator
    ) throws DBException, IOException {
        // middle new line
        assertRowsEquals(
            """
                "a
                b",c,d""", valueSeparator, quoteSeparator, rowContentCreator, new String[][]{
                {"a\nb", "c", "d"}
            }
        );
        // trailing new line
        assertRowsEquals(
            "\"'\nab\n\",c,d", valueSeparator, quoteSeparator, rowContentCreator, new String[][]{
                {"\nab\n", "c", "d"}
            }
        );

        // middle cr line
        assertRowsEquals(
            """
                "a\rb",c,d""", valueSeparator, quoteSeparator, rowContentCreator, new String[][]{
                {"a\rb", "c", "d"}
            }
        );

        // trailing cr
        assertRowsEquals(
            """
                "'\rab\r",c,d""", valueSeparator, quoteSeparator, rowContentCreator, new String[][]{
                {"\rab\r", "c", "d"}
            }
        );

        // all new line
        assertRowsEquals(
            "\"'\n\",c,d", valueSeparator, quoteSeparator, rowContentCreator, new String[][]{
                {"\n", "c", "d"}
            }
        );
        assertRowsEquals(
            "\"'\n\n\n\",c,d", valueSeparator, quoteSeparator, rowContentCreator, new String[][]{
                {"\n\n\n", "c", "d"}
            }
        );
    }

    @ParameterizedTest
    @ArgumentsSource(SeparatorsAndContentCreatorProvider.class)
    public void testQuotedNewLineNotEmptyLineFeedSeparator(
        @NotNull String valueSeparator, @NotNull String quoteSeparator,
        @NotNull RowContentCreator rowContentCreator
    ) throws DBException, IOException {
        String lineFeedSeparator = "\t";
        properties.put(DataExporterCSV.PROP_LINE_FEED_ESCAPE_STRING, lineFeedSeparator);
        // middle new line
        assertRowsEquals(
            """
                "a\tb",c,d""", valueSeparator, quoteSeparator, rowContentCreator, new String[][]{
                {"a\nb", "c", "d"}
            }
        );
        // trailing new line
        assertRowsEquals(
            "\"'\tab\t\",c,d", valueSeparator, quoteSeparator, rowContentCreator, new String[][]{
                {"\nab\n", "c", "d"}
            }
        );
    }


    @ParameterizedTest
    @ArgumentsSource(SeparatorsAndContentCreatorProvider.class)
    public void testQuoteAndComma(
        @NotNull String valueSeparator, @NotNull String quoteSeparator,
        @NotNull RowContentCreator rowContentCreator
    ) throws DBException, IOException {
        String[][] rows = {
            {"a,\"b", "c", "d"}
        };

        assertRowsEquals("\"a,\"\"b\",c,d", valueSeparator, quoteSeparator, rowContentCreator, rows);
    }

    @ParameterizedTest
    @ArgumentsSource(SeparatorsAndContentCreatorProvider.class)
    public void testOnlyQuote(
        @NotNull String valueSeparator, @NotNull String quoteSeparator,
        @NotNull RowContentCreator rowContentCreator
    ) throws DBException, IOException {
        String[][] rows = {
            {"\""}
        };

        assertRowsEquals("\"\"\"\"", valueSeparator, quoteSeparator, rowContentCreator, rows);
    }

    @ParameterizedTest
    @ArgumentsSource(SeparatorsAndContentCreatorProvider.class)
    public void testOnlyComma(
        @NotNull String valueSeparator, @NotNull String quoteSeparator,
        @NotNull RowContentCreator rowContentCreator
    ) throws DBException, IOException {
        String[][] rows = {
            {","}
        };

        assertRowsEquals("\",\"", valueSeparator, quoteSeparator, rowContentCreator, rows);
    }

    @ParameterizedTest
    @ArgumentsSource(SeparatorsAndContentCreatorProvider.class)
    public void testQuoteNever(
        @NotNull String valueSeparator,
        @NotNull String quoteSeparator,
        @NotNull RowContentCreator rowContentCreator
    ) throws DBException, IOException {
        // given
        properties.put(DataExporterCSV.PROP_QUOTE_NEVER, true);
        // then
        assertRowsEquals(
            "a,b,c", valueSeparator, quoteSeparator, rowContentCreator,
            new String[][] {{"a", "b", "c"}}
        );
    }

    @ParameterizedTest
    @ArgumentsSource(SeparatorsAndContentCreatorProvider.class)
    public void testQuoteNeverComma(
        @NotNull String valueSeparator,
        @NotNull String quoteSeparator,
        @NotNull RowContentCreator rowContentCreator
    ) throws DBException, IOException {
        // given
        properties.put(DataExporterCSV.PROP_QUOTE_NEVER, true);

        // then
        assertRowsEquals(
            "a,b,c",
            valueSeparator,
            quoteSeparator,
            rowContentCreator,
            new String[][] {{"a,b", "c"}}
        );
    }

    @ParameterizedTest
    @ArgumentsSource(SeparatorsAndContentCreatorProvider.class)
    public void testQuoteNeverQuote(
        @NotNull String valueSeparator,
        @NotNull String quoteSeparator,
        @NotNull RowContentCreator rowContentCreator
    ) throws DBException, IOException {
        // given
        properties.put(DataExporterCSV.PROP_QUOTE_NEVER, true);

        // then
        assertRowsEquals(
            "a\"b,c",
            valueSeparator,
            quoteSeparator,
            rowContentCreator,
            new String[][] {{"a\"b", "c"}}
        );
    }

    @ParameterizedTest
    @ArgumentsSource(SeparatorsAndContentCreatorProvider.class)
    public void testQuoteNeverNewLine(
        @NotNull String valueSeparator,
        @NotNull String quoteSeparator,
        @NotNull RowContentCreator rowContentCreator
    ) throws DBException, IOException {
        // given
        properties.put(DataExporterCSV.PROP_QUOTE_NEVER, true);

        // then
        assertRowsEquals(
            """
                a
                b,c""",
            valueSeparator,
            quoteSeparator,
            rowContentCreator,
            new String[][] {{"a\nb", "c"}}
        );
    }

    @ParameterizedTest
    @ArgumentsSource(SeparatorsAndContentCreatorProvider.class)
    public void testQuoteNeverMultipleRows(
        @NotNull String valueSeparator,
        @NotNull String quoteSeparator,
        @NotNull RowContentCreator rowContentCreator
    ) throws DBException, IOException {
        // given
        properties.put(DataExporterCSV.PROP_QUOTE_NEVER, true);

        // then
        assertRowsEquals(
            """
                a,b,c
                d,e,f""",
            valueSeparator,
            quoteSeparator,
            rowContentCreator,
            new String[][] {
                {"a", "b", "c"},
                {"d", "e", "f"}
            }
        );
    }

    @ParameterizedTest
    @ArgumentsSource(SeparatorsAndContentCreatorProvider.class)
    public void testLeadingAndTrailingSpaces(
        @NotNull String valueSeparator, @NotNull String quoteSeparator,
        @NotNull RowContentCreator rowContentCreator
    )
    throws DBException, IOException {
        String[][] rows = {
            {" a ", "b ", " c"}
        };

        assertRowsEquals(" a ,b , c", valueSeparator, quoteSeparator, rowContentCreator, rows);
    }

    @ParameterizedTest
    @ArgumentsSource(SeparatorsAndContentCreatorProvider.class)
    public void testEscapeFormulas(
        @NotNull String valueSeparator, @NotNull String quoteSeparator,
        @NotNull RowContentCreator rowContentCreator
    ) throws DBException, IOException {
        String[][] formulaCases = {
            {"=1+1", "'=1+1"},
            {"=\"cmd\"", "\"'=\"\"cmd\"\"\""},
            {"\"=1+1\"", "\"\"\"=1+1\"\"\""},
            {"+1+1", "'+1+1"},
            {"-1+1", "'-1+1"},
            {"@SUM(A1)", "'@SUM(A1)"},
            {"\t=1+1", "'\t=1+1"},
            {"\r=1+1", "\"'\r=1+1\""},
            {"\uFF1D1+1", "'\uFF1D1+1"},
            {"\uFF0B1+1", "'\uFF0B1+1"},
            {"\uFF0D1+1", "'\uFF0D1+1"},
            {"\uFF20SUM(A1)", "'\uFF20SUM(A1)"},
            {"safe \"quoted\"", "\"safe \"\"quoted\"\"\""},
            {"safe", "safe"}
        };
        for (String[] formulaCase : formulaCases) {
            assertRowsEquals(
                formulaCase[1], valueSeparator, quoteSeparator, rowContentCreator, new String[][]{{formulaCase[0]}}
            );
        }
    }

    @ParameterizedTest
    @ArgumentsSource(SeparatorsAndContentCreatorProvider.class)
    public void testEscapeFormulasWithQuotes(
        @NotNull String valueSeparator, @NotNull String quoteSeparator,
        @NotNull RowContentCreator rowContentCreator
    ) throws DBException, IOException {
        properties.put("quoteAlways", "all");

        String[][] formulaCases = {
            {"=1+1", "\"'=1+1\""},
            {"=\"cmd\"", "\"'=\"\"cmd\"\"\""},
            {"\"=1+1\"", "\"\"\"=1+1\"\"\""},
            {"+1+1", "\"'+1+1\""},
            {"-1+1", "\"'-1+1\""},
            {"@SUM(A1)", "\"'@SUM(A1)\""},
            {"\t=1+1", "\"'\t=1+1\""},
            {"\r=1+1", "\"'\r=1+1\""},
            {"\uFF1D1+1", "\"'\uFF1D1+1\""},
            {"\uFF0B1+1", "\"'\uFF0B1+1\""},
            {"\uFF0D1+1", "\"'\uFF0D1+1\""},
            {"\uFF20SUM(A1)", "\"'\uFF20SUM(A1)\""},
            {"safe \"quoted\"", "\"safe \"\"quoted\"\"\""},
            {"safe", "\"safe\""}
        };
        for (String[] formulaCase : formulaCases) {
            assertRowsEquals(
                formulaCase[1], valueSeparator, quoteSeparator, rowContentCreator, new String[][]{{formulaCase[0]}}
            );
        }
    }

    @ParameterizedTest
    @ArgumentsSource(SeparatorsAndContentCreatorProvider.class)
    public void testDisableFormulaEscaping(
        @NotNull String valueSeparator, @NotNull String quoteSeparator,
        @NotNull RowContentCreator rowContentCreator
    ) throws DBException, IOException {
        properties.put(DataExporterCSV.PROP_ESCAPE_FORMULAS, false);

        assertRowsEquals("=1+1", valueSeparator, quoteSeparator, rowContentCreator, new String[][]{{"=1+1"}});
    }

    @Test
    public void testNegativeNumberIsNotEscaped() throws DBException, IOException {
        addColumn("VALUE", "Value", JDBCStringValueHandler.INSTANCE);
        initExporter();
        dataExporterCSV.exportHeader(dbcSession);

        dataExporterCSV.exportRow(dbcSession, resultSetMock, new Object[]{-42});
        dataExporterCSV.exportFooter(new VoidProgressMonitor());

        assertEquals("-42" + rowsSeparator, stringWriter.toString().replaceFirst(".*" + rowsSeparator, ""));
    }

    @ParameterizedTest
    @ArgumentsSource(SeparatorsAndContentCreatorProvider.class)
    public void testUnicode(
        @NotNull String valueSeparator, @NotNull String quoteSeparator,
        @NotNull RowContentCreator rowContentCreator
    ) throws DBException, IOException {
        String[][] rows = {
            {"Привет", "こんにちは", "😀"}
        };

        assertRowsEquals("Привет,こんにちは,😀", valueSeparator, quoteSeparator, rowContentCreator, rows);
    }

    @ParameterizedTest
    @MethodSource("nullCases")
    public void testNullEmptyAndNullText(
        @Nullable String quoteAlways,
        @Nullable String nullString,
        @NotNull DBDDisplayFormat valueFormat,
        @NotNull String expectedRow
    ) throws DBException, IOException {
        properties.put("header", "none");
        putIfNotNull("quoteAlways", quoteAlways);
        putIfNotNull("nullString", nullString);
        when(site.getExportFormat()).thenReturn(valueFormat);
        addStringColumns(3);

        assertEquals(expectedRow + "\n", exportAll(new Object[]{null, "", "NULL"}));
    }

    @NotNull
    private static Stream<Arguments> nullCases() {
        return Stream.of(
            Arguments.of(null, null, DBDDisplayFormat.UI, ",\"\",NULL"),
            Arguments.of("disabled", null, DBDDisplayFormat.UI, ",\"\",NULL"),
            Arguments.of("disabled", "", DBDDisplayFormat.UI, ",\"\",NULL"),
            Arguments.of("disabled", "\\N", DBDDisplayFormat.UI, "\\N,\"\",NULL"),
            // NULL and the text "NULL" can't be told apart
            Arguments.of("disabled", "NULL", DBDDisplayFormat.UI, "NULL,\"\",NULL"),
            // nullString is not escaped as a formula, but it is quoted when it contains a delimiter
            Arguments.of("disabled", "-", DBDDisplayFormat.UI, "-,\"\",NULL"),
            Arguments.of("disabled", "n,a", DBDDisplayFormat.UI, "\"n,a\",\"\",NULL"),
            Arguments.of("all", null, DBDDisplayFormat.UI, ",\"\",\"NULL\""),
            Arguments.of("all", "NULL", DBDDisplayFormat.UI, "\"NULL\",\"\",\"NULL\""),
            Arguments.of("strings", null, DBDDisplayFormat.UI, ",\"\",\"NULL\""),
            // The value format decides if nullString is quoted: NULL is displayed as "[NULL]" in UI and as "" in others
            Arguments.of("strings", "NULL", DBDDisplayFormat.UI, "\"NULL\",\"\",\"NULL\""),
            Arguments.of("strings", "NULL", DBDDisplayFormat.EDIT, "NULL,\"\",\"NULL\""),
            Arguments.of("strings", "NULL", DBDDisplayFormat.NATIVE, "NULL,\"\",\"NULL\""),
            Arguments.of("all but numbers", null, DBDDisplayFormat.UI, ",\"\",\"NULL\""),
            Arguments.of("all but numbers", "NULL", DBDDisplayFormat.UI, "\"NULL\",\"\",\"NULL\""),
            Arguments.of("all including nulls", null, DBDDisplayFormat.UI, "\"\",\"\",\"NULL\""),
            Arguments.of("all including nulls", "NULL", DBDDisplayFormat.UI, "\"NULL\",\"\",\"NULL\""),
            // Values of the old boolean setting
            Arguments.of("true", null, DBDDisplayFormat.UI, ",\"\",\"NULL\""),
            Arguments.of("false", null, DBDDisplayFormat.UI, ",\"\",NULL"),
            // Constant names are not setting values
            Arguments.of("ALL_INCLUDING_NULLS", null, DBDDisplayFormat.UI, ",\"\",NULL")
        );
    }

    @ParameterizedTest
    @MethodSource("nullQuoteNeverCases")
    public void testNullQuoteNever(
        @NotNull String quoteAlways,
        @Nullable String nullString,
        @NotNull String expectedRow
    ) throws DBException, IOException {
        properties.put("header", "none");
        properties.put(DataExporterCSV.PROP_QUOTE_NEVER, true);
        properties.put("quoteAlways", quoteAlways);
        putIfNotNull("nullString", nullString);
        addStringColumns(3);

        assertEquals(expectedRow + "\n", exportAll(new Object[]{null, "", "NULL"}));
    }

    @NotNull
    private static Stream<Arguments> nullQuoteNeverCases() {
        return Stream.of(
            Arguments.of("disabled", null, ",,NULL"),
            Arguments.of("disabled", "\\N", "\\N,,NULL"),
            Arguments.of("all", "\\N", "\\N,,NULL"),
            Arguments.of("all including nulls", null, ",,NULL")
        );
    }

    /**
     * Current behavior: nullString is ignored for LOBs, and the result depends on the LOB implementation.
     */
    @Test
    public void testNullContentIgnoresNullString() throws DBException, IOException {
        properties.put("header", "none");
        properties.put("nullString", "\\N");
        addStringColumns(3);
        DBCExecutionContext context = mock(DBCExecutionContext.class);

        assertEquals("[NULL],\"\",\\N\n", exportAll(
            new Object[]{new JDBCContentCLOB(context, null), new JDBCContentChars(context, null), null}));
    }

    @ParameterizedTest
    @MethodSource("quoteStrategyCases")
    public void testNumbersAndNumericText(
        @NotNull String quoteAlways,
        @NotNull String expectedRow
    ) throws DBException, IOException {
        properties.put("header", "none");
        properties.put("quoteAlways", quoteAlways);
        addNumberColumn(Locale.US);
        addStringColumns(3);

        assertEquals(expectedRow + "\n", exportAll(new Object[]{-12, "-12", "12", "text"}));
    }

    @NotNull
    private static Stream<Arguments> quoteStrategyCases() {
        return Stream.of(
            Arguments.of("disabled", "-12,'-12,\"12\",text"),
            Arguments.of("strings", "-12,\"'-12\",\"12\",\"text\""),
            Arguments.of("all but numbers", "-12,\"'-12\",\"12\",\"text\""),
            Arguments.of("all", "\"-12\",\"'-12\",\"12\",\"text\""),
            Arguments.of("all including nulls", "\"-12\",\"'-12\",\"12\",\"text\"")
        );
    }

    @ParameterizedTest
    @MethodSource("formatNumbersCases")
    public void testFormatNumbers(
        boolean formatNumbers,
        @NotNull Locale locale,
        @NotNull String delimiter,
        @NotNull String expected
    ) throws DBException, IOException {
        properties.put("header", "none");
        properties.put("formatNumbers", formatNumbers);
        properties.put(DataExporterCSV.PROP_DELIMITER, delimiter);
        when(site.getExportFormat()).thenReturn(DBDDisplayFormat.UI);
        addNumberColumn(locale);
        addNumberColumn(locale);

        assertEquals(expected, exportAll(
            new Object[]{new BigDecimal("1234567.500"), -12},
            new Object[]{new BigDecimal("1E+3"), null}
        ));
    }

    @NotNull
    private static Stream<Arguments> formatNumbersCases() {
        return Stream.of(
            Arguments.of(false, Locale.US, ",", "1234567.500,-12\n1000,\n"),
            Arguments.of(false, Locale.GERMANY, ",", "1234567.500,-12\n1000,\n"),
            Arguments.of(true, Locale.US, ",", "\"1,234,567.5\",-12\n\"1,000\",\n"),
            Arguments.of(true, Locale.US, ";", "1,234,567.5;-12\n1,000;\n"),
            Arguments.of(true, Locale.GERMANY, ",", "\"1.234.567,5\",-12\n1.000,\n"),
            Arguments.of(true, Locale.GERMANY, ";", "1.234.567,5;-12\n1.000;\n")
        );
    }

    @ParameterizedTest
    @MethodSource("arrayCases")
    public void testFormatArray(@Nullable String formatArray, @NotNull String expected) throws DBException, IOException {
        properties.put("header", "none");
        properties.put(DataExporterCSV.PROP_DELIMITER, ";");
        putIfNotNull("formatArray", formatArray);
        for (int i = 0; i < 4; i++) {
            when(addColumn("A" + i, "A" + i, JDBCArrayValueHandler.INSTANCE).getDataKind()).thenReturn(DBPDataKind.ARRAY);
        }

        assertEquals(expected + "\n", exportAll(new Object[]{
            array(DBPDataKind.NUMERIC, 1, 2),
            array(DBPDataKind.NUMERIC),
            array(DBPDataKind.ARRAY, array(DBPDataKind.NUMERIC, 1, 2), array(DBPDataKind.NUMERIC, 3)),
            null
        }));
    }

    @NotNull
    private static Stream<Arguments> arrayCases() {
        return Stream.of(
            Arguments.of(null, "{1,2};{};{'{1,2}','{3}'};"),
            Arguments.of("", "{1,2};{};{'{1,2}','{3}'};"),
            Arguments.of("{ }", "{1,2};{};{'{1,2}','{3}'};"),
            Arguments.of("[ ]", "[1,2];[];['[1,2]','[3]'];"),
            Arguments.of("( )", "(1,2);();('(1,2)','(3)');")
        );
    }

    /**
     * Current behavior: only double quotes protect brackets inside of an element. JDBC arrays wrap strings
     * into single quotes, so their brackets are changed, and an unpaired double quote stops the replacement.
     */
    @ParameterizedTest
    @MethodSource("arrayElementCases")
    public void testFormatArrayWithBracketsInsideElement(
        @NotNull String element,
        @NotNull String expected
    ) throws DBException, IOException {
        properties.put("header", "none");
        properties.put("formatArray", "[ ]");
        when(addColumn("A", "A", JDBCArrayValueHandler.INSTANCE).getDataKind()).thenReturn(DBPDataKind.ARRAY);

        assertEquals(expected + "\n", exportAll(new Object[]{array(DBPDataKind.STRING, element)}));
    }

    @NotNull
    private static Stream<Arguments> arrayElementCases() {
        return Stream.of(
            Arguments.of("a(b)", "['a(b)']"),
            Arguments.of("a{b}", "['a[b]']"),
            Arguments.of("\"a{b}\"", "\"['\"\"a{b}\"\"']\""),
            Arguments.of("5\"", "\"['5\"\"'}\"")
        );
    }

    @ParameterizedTest
    @MethodSource("headerCases")
    public void testHeaderPositionAndCase(
        @NotNull String position,
        @Nullable String headerCase,
        @NotNull String expectedEmpty,
        @NotNull String expectedTwoRows
    ) throws DBException, IOException {
        properties.put("header", position);
        putIfNotNull("headerCase", headerCase);
        addColumn("COL_ID", "Id", JDBCStringValueHandler.INSTANCE);
        addColumn("COL_NAME", "Name", JDBCStringValueHandler.INSTANCE);

        assertEquals(expectedEmpty, exportAll());
        writerReset();
        assertEquals(expectedTwoRows, exportAll(new Object[]{"a", "b"}, new Object[]{"c", "d"}));
    }

    @NotNull
    private static Stream<Arguments> headerCases() {
        String asIs = "\"Id\",\"Name\"\n";
        String lower = "\"id\",\"name\"\n";
        String upper = "\"ID\",\"NAME\"\n";
        String rows = "a,b\nc,d\n";
        return Stream.of(
            Arguments.of("none", "as is", "", rows),
            Arguments.of("top", "as is", asIs, asIs + rows),
            Arguments.of("bottom", "as is", asIs, rows + asIs),
            Arguments.of("both", "as is", asIs + asIs, asIs + rows + asIs),
            Arguments.of("both", "lower", lower + lower, lower + rows + lower),
            Arguments.of("both", "upper", upper + upper, upper + rows + upper),
            // Exporter default, the default in plugin.xml is "as is"
            Arguments.of("top", null, upper, upper + rows)
        );
    }

    @ParameterizedTest
    @MethodSource("rowDelimiterCases")
    public void testRowDelimiter(@NotNull String rowDelimiter, @NotNull String expected) throws DBException, IOException {
        rowsSeparator = rowDelimiter;
        properties.put("header", "both");
        properties.put("headerCase", "as is");
        addColumn("ID", "Id", JDBCStringValueHandler.INSTANCE);

        assertEquals(expected, exportAll(new Object[]{"say \"hi\"\nbye"}, new Object[]{"x"}));
    }

    @NotNull
    private static Stream<Arguments> rowDelimiterCases() {
        // The setting holds escape sequences. A line break inside of a value is kept as is
        return Stream.of(
            Arguments.of("\\n", "\"Id\"\n\"say \"\"hi\"\"\nbye\"\nx\n\"Id\"\n"),
            Arguments.of("\\r\\n", "\"Id\"\r\n\"say \"\"hi\"\"\nbye\"\r\nx\r\n\"Id\"\r\n")
        );
    }

    /**
     * The Rust encoder gets blocks of 32768 cells. The limit must not be visible in the output.
     */
    @ParameterizedTest
    @ValueSource(ints = {0, 1, 32767, 32768, 32769, 65537})
    public void testManyRows(int rowCount) throws DBException, IOException {
        properties.put("header", "bottom");
        addStringColumns(1);
        Object[][] rows = new Object[rowCount][];
        StringBuilder expected = new StringBuilder();
        for (int i = 0; i < rowCount; i++) {
            rows[i] = new Object[]{i % 3 == 0 ? null : "=" + i};
            expected.append(i % 3 == 0 ? "" : "'=" + i).append('\n');
        }

        assertEquals(expected + "\"S0\"\n", exportAll(rows));
    }

    @Test
    public void testBlockEndsInsideOfRow() throws DBException, IOException {
        properties.put("header", "none");
        addStringColumns(5);
        Object[][] rows = new Object[20000][];
        Arrays.fill(rows, new Object[]{"a", null, "b,c", "", "\"\uD83D\uDE00"});

        assertEquals("a,,\"b,c\",\"\",\"\"\"\uD83D\uDE00\"\n".repeat(rows.length), exportAll(rows));
    }

    /**
     * The other limit of a block is 131072 characters.
     */
    @ParameterizedTest
    @ValueSource(ints = {131069, 131070, 131071, 131072, 131073, 300000})
    public void testLongValues(int length) throws DBException, IOException {
        properties.put("header", "none");
        addStringColumns(4);
        String quotes = "\"".repeat(length);
        String text = "\u20AC".repeat(length);

        String row = "x,\"" + quotes + quotes + "\"," + text + ",y\n";
        assertEquals(row + row, exportAll(
            new Object[]{"x", quotes, createTextContent(text), "y"},
            new Object[]{"x", quotes, createTextContent(text), "y"}));
    }

    /**
     * Binary content goes to the same writer directly, so the order of values must be kept.
     */
    @Test
    public void testBinaryContentBetweenValues() throws DBException, IOException {
        properties.put("header", "none");
        addStringColumns(3);
        DBDContentStorage storage = mock(DBDContentStorage.class);
        DBDContent content = mock(DBDContent.class);
        when(content.getContents(any())).thenReturn(storage);
        when(content.getContentType()).thenReturn("application/octet-stream");
        doAnswer(invocation -> {
            stringWriter.write("<binary>");
            return null;
        }).when(site).writeBinaryData(storage);

        assertEquals("a,<binary>,b\n<binary>,c,<binary>\n", exportAll(
            new Object[]{"a", content, "b"}, new Object[]{content, "c", content}));
    }

    @Test
    public void testRowAndColumnCountsDiffer() throws DBException, IOException {
        properties.put("header", "none");
        addStringColumns(2);

        assertEquals("a,b,\na\n\n", exportAll(new Object[]{"a", "b", "c"}, new Object[]{"a"}, new Object[]{}));
    }

    /**
     * An error skips the footer, but the file keeps everything that was exported before it.
     */
    @Test
    public void testDisposeWritesRowsBeforeError() throws DBException, IOException {
        properties.put("header", "none");
        addStringColumns(2);
        DBDContent broken = mock(DBDContent.class);
        when(broken.getContents(any())).thenThrow(new DBCException("Connection is lost"));
        initExporter();
        dataExporterCSV.exportHeader(dbcSession);
        dataExporterCSV.exportRow(dbcSession, resultSetMock, new Object[]{"a", "b"});
        assertThrows(
            DBCException.class,
            () -> dataExporterCSV.exportRow(dbcSession, resultSetMock, new Object[]{"c", broken}));

        dataExporterCSV.dispose();
        dataExporterCSV.dispose();

        assertEquals("a,b\nc,", stringWriter.toString());
    }

    @Test
    public void testRowsAreNotWrittenAgainAfterWriterError() throws DBException, IOException {
        properties.put("header", "none");
        addStringColumns(1);
        StringBuilder written = new StringBuilder();
        when(site.getWriter()).thenReturn(new PrintWriter(Writer.nullWriter()) {
            @Override
            public void write(@NotNull String text) {
                write(text.toCharArray(), 0, text.length());
            }

            @Override
            public void write(@NotNull char[] text, int offset, int length) {
                written.append(text, offset, 1);
                throw new IllegalStateException("Disk is full");
            }
        });
        initExporter();
        dataExporterCSV.exportHeader(dbcSession);

        assertThrows(IllegalStateException.class, () -> {
            dataExporterCSV.exportRow(dbcSession, resultSetMock, new Object[]{"abc"});
            dataExporterCSV.exportFooter(new VoidProgressMonitor());
        });
        dataExporterCSV.dispose();

        assertEquals("a", written.toString());
    }

    /**
     * The size of a split file is checked after each row.
     */
    @Test
    public void testSplitFilesGetEachRowAtOnce() throws DBException, IOException {
        properties.put("header", "none");
        properties.put(StreamConsumerSettings.PROP_SPLIT_OUT_FILES, true);
        addStringColumns(1);
        initExporter();
        dataExporterCSV.exportHeader(dbcSession);
        dataExporterCSV.exportRow(dbcSession, resultSetMock, new Object[]{"a"});

        assertEquals("a\n", stringWriter.toString());
    }

    @ParameterizedTest
    @MethodSource("lineBreakCases")
    public void testLineBreakReplacement(@NotNull String replacement, @NotNull String expected) throws DBException, IOException {
        properties.put("header", "none");
        properties.put(DataExporterCSV.PROP_LINE_FEED_ESCAPE_STRING, replacement);
        addStringColumns(1);

        assertEquals(expected + "\n", exportAll(new Object[]{"\na\r\nb\rc\r"}));
    }

    @NotNull
    private static Stream<Arguments> lineBreakCases() {
        return Stream.of(
            Arguments.of("", "\"'\na\r\nb\rc\r\""),
            Arguments.of(" ", "\"' a b\rc\r\""),
            Arguments.of("\"", "\"'\"\"a\"\"b\rc\r\""),
            Arguments.of("\\n", "\"'\na\nb\rc\r\""),
            Arguments.of("0123456789abcdefg", "\"'0123456789abcdefga0123456789abcdefgb\rc\r\""),
            // Current behavior: the setting is a template of a regular expression
            Arguments.of("<$0>", "\"'<\n>a<\r\n>b\rc\r\""),
            Arguments.of("\\$", "\"'$a$b\rc\r\"")
        );
    }

    /**
     * Runs the whole export and returns the output as is, with headers and the last row delimiter.
     */
    @NotNull
    private String exportAll(@NotNull Object[]... rows) throws DBException, IOException {
        initExporter();
        dataExporterCSV.exportHeader(dbcSession);
        for (Object[] row : rows) {
            dataExporterCSV.exportRow(dbcSession, resultSetMock, row);
        }
        dataExporterCSV.exportFooter(new VoidProgressMonitor());
        return stringWriter.toString();
    }

    private void putIfNotNull(@NotNull String property, @Nullable String value) {
        if (value != null) {
            properties.put(property, value);
        }
    }

    private void addStringColumns(int count) {
        for (int i = 0; i < count; i++) {
            addColumn("S" + i, "S" + i, JDBCStringValueHandler.INSTANCE);
        }
    }

    private void addNumberColumn(@NotNull Locale locale) throws DBException {
        NumberDataFormatter formatter = new NumberDataFormatter();
        formatter.init(null, locale, new NumberFormatSample().getDefaultProperties(locale));
        DBDDataFormatterProfile profile = mock(DBDDataFormatterProfile.class);
        DBDFormatSettings settings = mock(DBDFormatSettings.class);
        when(settings.getDataFormatterProfile()).thenReturn(profile);
        DBDAttributeBinding column = addColumn("N", "N", new JDBCNumberValueHandler(mock(DBSTypedObject.class), settings));
        when(column.getDataKind()).thenReturn(DBPDataKind.NUMERIC);
        try {
            when(profile.createFormatter(DBDDataFormatter.TYPE_NAME_NUMBER, column)).thenReturn(formatter);
        } catch (ReflectiveOperationException e) {
            throw new DBException("Error creating number formatter", e);
        }
    }

    @NotNull
    private static JDBCCollection array(@NotNull DBPDataKind elementKind, @NotNull Object... elements) {
        DBSDataType elementType = mock(DBSDataType.class);
        when(elementType.getDataKind()).thenReturn(elementKind);
        DBDValueHandler handler = elementKind == DBPDataKind.ARRAY ? JDBCArrayValueHandler.INSTANCE : JDBCStringValueHandler.INSTANCE;
        return new JDBCCollection(new VoidProgressMonitor(), elementType, handler, elements);
    }

    private void assertRowsEquals(
        @NotNull String expectedRowsTemplate,
        @NotNull String customSeparator,
        @NotNull String customQuote,
        @NotNull RowContentCreator rowContentCreator,
        @NotNull String[][] rowsTemplates,
        @NotNull DBDValueHandler... handlers
    )
    throws DBException, IOException {
        // given
        writerReset();
        properties.put(DataExporterCSV.PROP_DELIMITER, customSeparator);
        properties.put(DataExporterCSV.PROP_QUOTE_CHAR, customQuote);

        if (handlers.length == 0) {
            handlers = new DBDValueHandler[rowsTemplates[0].length];
            Arrays.fill(handlers, JDBCStringValueHandler.INSTANCE);
        }
        for (int i = 0; i < handlers.length; i++) {
            addColumn("Col" + i, "Label" + i, handlers[i]);
        }

        String expectedResult = replaceTemplateQuotesAndSeparator(expectedRowsTemplate, customSeparator, customQuote);
        // when
        initExporter();
        dataExporterCSV.exportHeader(dbcSession);
        List<String> preparedRows = new ArrayList<>();
        for (String[] rowsTemplate : rowsTemplates) {
            Object[] row = new Object[rowsTemplate.length];
            for (int i = 0; i < rowsTemplate.length; i++) {
                String preparedRow = replaceTemplateQuotesAndSeparator(rowsTemplate[i], customSeparator, customQuote);
                preparedRows.add(preparedRow);
                if (rowContentCreator == RowContentCreator.TEXT_CONTENT) {
                    row[i] = createTextContent(preparedRow);
                } else {
                    row[i] = preparedRow;
                }
            }

            dataExporterCSV.exportRow(
                dbcSession,
                resultSetMock,
                row
            );
        }
        dataExporterCSV.exportFooter(new VoidProgressMonitor());
        // then
        // strip header and following empty line
        String resultOnlyRows = stringWriter.toString().replaceFirst(".*" + rowsSeparator, "");
        resultOnlyRows = getResultOnlyRows(resultOnlyRows);
        assertEquals(expectedResult, resultOnlyRows, "Prepared rows input: " + preparedRows);
    }

    @NotNull
    private String getResultOnlyRows(@NotNull String resultOnlyRows) {
        return resultOnlyRows.endsWith(rowsSeparator)
            ? resultOnlyRows.substring(0, resultOnlyRows.length() - 1)
            : resultOnlyRows;
    }

    @NotNull
    private DBDContent createTextContent(@NotNull String row) throws IOException, DBCException {
        Reader stringReader = new StringReader(row);
        DBDContentStorage cs = mock(DBDContentStorage.class);
        when(cs.getContentReader()).thenReturn(stringReader);
        DBDContent content = mock(DBDContent.class);
        when(content.getContents(any())).thenReturn(cs);
        when(content.getContentType()).thenReturn("text/text");
        return content;
    }

    @NotNull
    private String replaceTemplateQuotesAndSeparator(
        @NotNull String template,
        @NotNull String customSeparator,
        @NotNull String customQuote
    ) {
        return template.replace(DEFAULT_VALUE_SEPARATOR, customSeparator).replace(DEFAULT_QUOTE, customQuote);
    }

    @NotNull
    private DBDAttributeBinding addColumn(@NotNull String name, @NotNull String label, @NotNull DBDValueHandler handler) {
        DBDAttributeBinding dbdAttributeBinding = mock(DBDAttributeBinding.class);
        when(dbdAttributeBinding.getName()).thenReturn(name);
        when(dbdAttributeBinding.getLabel()).thenReturn(label);
        when(dbdAttributeBinding.getValueHandler()).thenReturn(handler);
        columns = ArrayUtils.add(DBDAttributeBinding.class, columns, dbdAttributeBinding);
        when(site.getAttributes()).thenReturn(columns);
        return dbdAttributeBinding;
    }


    private void initExporter() throws DBException {
        dataExporterCSV = new DataExporterCSV();
        properties.put(DataExporterCSV.PROP_ROW_DELIMITER, rowsSeparator);
        dataExporterCSV.init(site);
    }

    public static class SeparatorsAndContentCreatorProvider implements ArgumentsProvider {

        private final List<? extends Arguments> separators = List.of(
                Arguments.of(DEFAULT_VALUE_SEPARATOR, DEFAULT_QUOTE),
                Arguments.of(ALTERNATIVE_VALUE_SEPARATOR, ALTERNATIVE_QUOTE),
            // multichars separator. Multichar quotes are processed differently
            Arguments.of(DEFAULT_VALUE_SEPARATOR + ALTERNATIVE_VALUE_SEPARATOR, DEFAULT_QUOTE)
            );

        private final List<? extends Arguments> rowContentCreators = Arrays
            .stream(RowContentCreator.values())
            .map(Arguments::of)
            .toList();

        @NotNull
        @Override
        public Stream<? extends Arguments> provideArguments(@Nullable ParameterDeclarations parameters, @Nullable ExtensionContext context)
        throws Exception {
            return ParametrizedTestsUtil.cartesianArguments(separators, rowContentCreators);
        }
    }

    public enum RowContentCreator {
        PLAIN_STRING,
        TEXT_CONTENT
    }
}
