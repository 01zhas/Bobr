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
import org.jkiss.dbeaver.DBException;
import org.jkiss.dbeaver.model.DBPDataKind;
import org.jkiss.dbeaver.model.DBPDataSource;
import org.jkiss.dbeaver.model.DBPDataSourceContainer;
import org.jkiss.dbeaver.model.DBPDataSourceInfo;
import org.jkiss.dbeaver.model.data.DBDContent;
import org.jkiss.dbeaver.model.data.DBDContentStorage;
import org.jkiss.dbeaver.model.data.DBDValueHandler;
import org.jkiss.dbeaver.model.data.DBDValueHandlerProvider;
import org.jkiss.dbeaver.model.exec.DBCAttributeMetaData;
import org.jkiss.dbeaver.model.exec.DBCException;
import org.jkiss.dbeaver.model.exec.DBCResultSet;
import org.jkiss.dbeaver.model.exec.DBCResultSetMetaData;
import org.jkiss.dbeaver.model.exec.DBCSession;
import org.jkiss.dbeaver.model.fs.DBFAbortableOutputStream;
import org.jkiss.dbeaver.model.runtime.DBRProgressMonitor;
import org.jkiss.dbeaver.model.struct.DBSDataContainer;
import org.jkiss.dbeaver.runtime.DBInterruptedException;
import org.jkiss.dbeaver.tools.transfer.stream.StreamConsumerSettings;
import org.jkiss.dbeaver.tools.transfer.stream.StreamTransferConsumer;
import org.jkiss.dbeaver.tools.transfer.stream.exporter.DataExporterCSV;
import org.jkiss.junit.DBeaverUnitTest;
import org.junit.jupiter.api.BeforeEach;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.io.TempDir;
import org.junit.jupiter.params.ParameterizedTest;
import org.junit.jupiter.params.provider.EnumSource;

import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.io.OutputStream;
import java.io.Reader;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.Arrays;
import java.util.List;
import java.util.Map;

import static org.junit.jupiter.api.Assertions.*;
import static org.mockito.ArgumentMatchers.any;
import static org.mockito.ArgumentMatchers.anyInt;
import static org.mockito.ArgumentMatchers.eq;
import static org.mockito.Mockito.mock;
import static org.mockito.Mockito.verify;
import static org.mockito.Mockito.when;
import static org.mockito.Mockito.withSettings;

/**
 * What is left in the destination when a CSV export is canceled or fails. The exporter, the consumer and the
 * rows are real, only the destination stream is controlled. The same tests must pass with bobr.csv.mode=rust.
 */
public class CSVExportFailureTest extends DBeaverUnitTest {
    private static final String ORIGINAL = "previous export";
    private static final String HEADER = "\"id\",\"text\"\n";
    // Enough for several buffers of the consumer and several blocks of the Rust encoder
    private static final int ROWS = 5000;
    private static final String TEXT = "say \"hi\" \u20AC " + "x".repeat(100);
    private static final String COMPLETE = HEADER + rows(ROWS) + HEADER;

    private final StreamConsumerSettings settings = new StreamConsumerSettings();
    private final StreamTransferConsumer consumer = new StreamTransferConsumer();
    private final DBRProgressMonitor monitor = mock(DBRProgressMonitor.class);
    private final DBSDataContainer source = mock(DBSDataContainer.class);
    private final DBCSession session = mock(DBCSession.class);
    private final DBCResultSet resultSet = mock(DBCResultSet.class);

    @TempDir
    private Path directory;
    private Path file;
    private Object[] row;

    /**
     * Where the destination stops accepting bytes.
     */
    private enum FailurePoint {
        FIRST_BYTE,
        INSIDE_OF_ROW,
        LAST_BYTE;

        int getPosition() {
            return switch (this) {
                case FIRST_BYTE -> 0;
                case INSIDE_OF_ROW -> bytes(HEADER + rows(ROWS / 2)).length + 10;
                case LAST_BYTE -> bytes(COMPLETE).length - 1;
            };
        }
    }

    @BeforeEach
    void setUp() throws Exception {
        file = Files.writeString(directory.resolve("export.csv"), ORIGINAL);
        settings.setOutputEncoding(StandardCharsets.UTF_8.name());

        DBCAttributeMetaData id = attribute("id", 0);
        DBCAttributeMetaData text = attribute("text", 1);
        DBCResultSetMetaData metaData = mock(DBCResultSetMetaData.class);
        when(metaData.getAttributes()).thenAnswer(invocation -> List.of(id, text));
        when(resultSet.getMeta()).thenReturn(metaData);

        DBDValueHandler handler = mock(DBDValueHandler.class);
        when(handler.fetchValueObject(eq(session), eq(resultSet), any(), eq(0))).thenAnswer(invocation -> row[0]);
        when(handler.fetchValueObject(eq(session), eq(resultSet), any(), eq(1))).thenAnswer(invocation -> row[1]);
        when(handler.getValueDisplayString(any(), any(), any())).thenAnswer(invocation -> invocation.getArgument(1).toString());
        DBPDataSource dataSource = mock(DBPDataSource.class, withSettings().extraInterfaces(DBDValueHandlerProvider.class));
        when(((DBDValueHandlerProvider) dataSource).getValueHandler(any(), any(), any())).thenReturn(handler);
        DBPDataSourceContainer container = mock(DBPDataSourceContainer.class);
        when(dataSource.getContainer()).thenReturn(container);
        DBPDataSourceInfo info = mock(DBPDataSourceInfo.class);
        when(dataSource.getInfo()).thenReturn(info);
        when(session.getDataSource()).thenReturn(dataSource);
        when(session.getProgressMonitor()).thenReturn(monitor);
        when(source.getName()).thenReturn("source");
    }

    @Test
    public void completeExportIsPublishedOnce() throws Exception {
        Destination plain = new Destination();
        start(plain);
        fetchRows(0, ROWS);
        consumer.finishTransfer(monitor, false);

        assertArrayEquals(bytes(COMPLETE), plain.received.toByteArray());
        assertEquals(1, plain.closeCalls);

        StagedFile staged = new StagedFile(file);
        start(staged);
        fetchRows(0, ROWS);
        assertEquals(ORIGINAL, Files.readString(file));
        consumer.finishTransfer(monitor, false);

        assertEquals(COMPLETE, Files.readString(file));
        assertEquals(1, staged.closeCalls);
        assertEquals(0, staged.abortCalls);
    }

    @ParameterizedTest
    @EnumSource(FailurePoint.class)
    public void writeFailureKeepsStagedFile(@NotNull FailurePoint point) throws Exception {
        // The staged path must notice a failure even if later writes work again
        for (int maxFailures : new int[]{1, Integer.MAX_VALUE}) {
            StagedFile destination = new StagedFile(file);
            destination.fail(point.getPosition(), maxFailures);
            start(destination);
            fetchRows(0, ROWS);

            DBException error = assertThrows(DBException.class, () -> consumer.finishTransfer(monitor, false));

            // PrintWriter keeps only the fact of the failure, not its reason
            assertEquals("Error writing export data", error.getSuppressed()[0].getMessage());
            assertAborted(destination);
        }
    }

    @ParameterizedTest
    @EnumSource(FailurePoint.class)
    public void lastingWriteFailureIsReportedForPlainStream(@NotNull FailurePoint point) throws Exception {
        Destination destination = new Destination();
        destination.fail(point.getPosition(), Integer.MAX_VALUE);
        start(destination);
        fetchRows(0, ROWS);

        DBException error = assertThrows(DBException.class, () -> consumer.finishTransfer(monitor, false));

        assertEquals("Disk is full", error.getSuppressed()[0].getMessage());
        assertArrayEquals(Arrays.copyOf(bytes(COMPLETE), point.getPosition()), destination.received.toByteArray());
        // The job calls the consumer again with the error. Current behavior, a defect: the stream stays open, BOBR-168
        consumer.finishTransfer(monitor, error, null, false);
        assertEquals(0, destination.closeCalls);
    }

    /**
     * Current behavior, a defect: the file is damaged, but the export succeeds, BOBR-167.
     */
    @ParameterizedTest
    @EnumSource(FailurePoint.class)
    public void temporaryWriteFailureIsNotReportedForPlainStream(@NotNull FailurePoint point) throws Exception {
        Destination destination = new Destination();
        destination.fail(point.getPosition(), 1);
        start(destination);
        fetchRows(0, ROWS);

        consumer.finishTransfer(monitor, false);

        assertEquals(1, destination.failures);
        assertEquals(1, destination.closeCalls);
        int mismatch = Arrays.mismatch(bytes(COMPLETE), destination.received.toByteArray());
        assertTrue(mismatch >= point.getPosition(), "Written bytes are changed at " + mismatch);
    }

    @Test
    public void cancellationBetweenRowsKeepsStagedFile() throws Exception {
        StagedFile destination = new StagedFile(file);
        start(destination);
        fetchRows(0, ROWS / 2);
        when(monitor.isCanceled()).thenReturn(true);

        assertThrows(DBInterruptedException.class, () -> consumer.finishTransfer(monitor, false));

        assertAborted(destination);
    }

    @Test
    public void cancellationBetweenRowsLeavesCompleteRowsInPlainStream() throws Exception {
        Destination destination = new Destination();
        start(destination);
        fetchRows(0, ROWS / 2);

        consumer.finishTransfer(monitor, new DBInterruptedException("Canceled"), null, false);

        // No footer
        assertEquals(HEADER + rows(ROWS / 2), destination.received.toString(StandardCharsets.UTF_8));
        assertEquals(1, destination.closeCalls);
    }

    @Test
    public void unreadableContentStopsExportAndIsReleased() throws Exception {
        for (Destination destination : List.of(new Destination(), new StagedFile(file))) {
            DBDContent content = mock(DBDContent.class);
            DBDContentStorage storage = mock(DBDContentStorage.class);
            Reader reader = mock(Reader.class);
            IOException failure = new IOException("Connection is lost");
            when(content.getContentType()).thenReturn("text/plain");
            when(content.getContents(monitor)).thenReturn(storage);
            when(storage.getContentReader()).thenReturn(reader);
            when(reader.read(any(char[].class))).thenReturn(5).thenThrow(failure);
            when(reader.read(any(char[].class), anyInt(), anyInt())).thenReturn(5).thenThrow(failure);
            start(destination);
            fetchRows(0, ROWS / 2);
            row = new Object[]{"last", content};

            DBCException error = assertThrows(DBCException.class, () -> consumer.fetchRow(session, resultSet));
            consumer.finishTransfer(monitor, error, null, false);

            assertSame(failure, error.getCause());
            verify(reader).close();
            verify(content).release();
            if (destination instanceof StagedFile staged) {
                assertAborted(staged);
            } else {
                // Nothing of the unfinished value and no footer
                assertEquals(HEADER + rows(ROWS / 2) + "last,", destination.received.toString(StandardCharsets.UTF_8));
                assertEquals(1, destination.closeCalls);
            }
        }
    }

    @Test
    public void cleanupFailureDoesNotHideOriginalError() throws Exception {
        StagedFile destination = new StagedFile(file);
        destination.abortFailure = new IOException("Can't delete temporary file");
        start(destination);
        fetchRows(0, 1);
        DBException error = new DBException("Read failed");

        consumer.finishTransfer(monitor, error, null, false);

        assertArrayEquals(new Throwable[]{destination.abortFailure}, error.getSuppressed());
        assertAborted(destination);
    }

    private void assertAborted(@NotNull StagedFile destination) throws IOException {
        assertEquals(1, destination.abortCalls);
        assertEquals(0, destination.closeCalls);
        assertEquals(ORIGINAL, Files.readString(file));
    }

    private void start(@NotNull OutputStream destination) throws DBException {
        consumer.initTransfer(
            source, settings, new IDataTransferConsumer.TransferParameters(false, false, destination), new DataExporterCSV(),
            Map.of("header", "both", "headerCase", "as is", "rowDelimiter", "\\n"), null);
        consumer.fetchStart(session, resultSet, 0, 0);
    }

    private void fetchRows(int from, int to) throws DBCException {
        for (int i = from; i < to; i++) {
            row = new Object[]{i, TEXT};
            consumer.fetchRow(session, resultSet);
        }
    }

    @NotNull
    private static String rows(int count) {
        StringBuilder result = new StringBuilder();
        for (int i = 0; i < count; i++) {
            result.append(i).append(",\"").append(TEXT.replace("\"", "\"\"")).append("\"\n");
        }
        return result.toString();
    }

    @NotNull
    private static byte[] bytes(@NotNull String text) {
        return text.getBytes(StandardCharsets.UTF_8);
    }

    @NotNull
    private static DBCAttributeMetaData attribute(@NotNull String name, int position) {
        DBCAttributeMetaData attribute = mock(DBCAttributeMetaData.class);
        when(attribute.getName()).thenReturn(name);
        when(attribute.getLabel()).thenReturn(name);
        when(attribute.getOrdinalPosition()).thenReturn(position);
        when(attribute.getDataKind()).thenReturn(DBPDataKind.STRING);
        return attribute;
    }

    /**
     * A stream that can't take anything back. Like a full disk, it accepts a part of an array before it fails.
     */
    private static class Destination extends OutputStream {
        protected final ByteArrayOutputStream received = new ByteArrayOutputStream();
        private int failurePosition;
        private int maxFailures;
        protected int failures;
        protected int closeCalls;

        void fail(int position, int maxFailures) {
            this.failurePosition = position;
            this.maxFailures = maxFailures;
        }

        @Override
        public void write(int value) throws IOException {
            if (received.size() >= failurePosition && failures < maxFailures) {
                failures++;
                throw new IOException("Disk is full");
            }
            received.write(value);
        }

        @Override
        public void close() throws IOException {
            closeCalls++;
        }
    }

    /**
     * Replaces the file only when it is closed without an error.
     */
    private static class StagedFile extends Destination implements DBFAbortableOutputStream {
        private final Path file;
        private int abortCalls;
        private IOException abortFailure;

        StagedFile(@NotNull Path file) {
            this.file = file;
        }

        @Override
        public void close() throws IOException {
            super.close();
            if (abortCalls == 0) {
                Files.write(file, received.toByteArray());
            }
        }

        @Override
        public void abort() throws IOException {
            abortCalls++;
            if (abortFailure != null) {
                throw abortFailure;
            }
        }
    }
}
