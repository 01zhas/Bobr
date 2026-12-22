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
package org.jkiss.dbeaver.ext.postgresql.model.data;

import org.jkiss.dbeaver.model.data.DBDDisplayFormat;
import org.jkiss.dbeaver.model.data.DBDFormatSettings;
import org.jkiss.dbeaver.model.exec.DBCException;
import org.jkiss.dbeaver.model.exec.DBCSession;
import org.jkiss.dbeaver.model.exec.jdbc.JDBCResultSet;
import org.jkiss.dbeaver.model.struct.DBSTypedObject;
import org.jkiss.junit.DBeaverUnitTest;
import org.junit.jupiter.api.Assertions;
import org.junit.jupiter.api.Test;
import org.mockito.Mockito;

import java.sql.SQLException;
import java.sql.Types;
import java.time.LocalTime;
import java.time.OffsetTime;

public class PostgreDateTimeValueHandlerTest extends DBeaverUnitTest {

    private final PostgreDateTimeValueHandler handler =
        new PostgreDateTimeValueHandler(Mockito.mock(DBDFormatSettings.class));
    private final DBSTypedObject column = Mockito.mock(DBSTypedObject.class);

    @Test
    public void nativeTimeLiteralKeepsFractionAndOffset() {
        Assertions.assertEquals("'03:04:05'", literal(LocalTime.parse("03:04:05")));
        Assertions.assertEquals("'03:04:00'", literal(LocalTime.parse("03:04")));
        Assertions.assertEquals("'03:04:05.123456'", literal(LocalTime.parse("03:04:05.123456")));
        Assertions.assertEquals("'03:04:05.1'", literal(LocalTime.parse("03:04:05.100")));
        Assertions.assertEquals("'03:04:05.123456+02'", literal(OffsetTime.parse("03:04:05.123456+02:00")));
        Assertions.assertEquals("'03:04:05-05:30'", literal(OffsetTime.parse("03:04:05-05:30")));
        Assertions.assertEquals("'03:04:05+00:00'", literal(OffsetTime.parse("03:04:05Z")));
    }

    @Test
    public void timeWithNegativeOffsetIsReadAsOffsetTime() throws SQLException, DBCException {
        OffsetTime expected = OffsetTime.parse("03:04:05.123456-05:00");
        JDBCResultSet resultSet = Mockito.mock(JDBCResultSet.class);
        Mockito.when(column.getTypeID()).thenReturn(Types.TIME);
        Mockito.when(resultSet.getString(1)).thenReturn("03:04:05.123456-05");
        Mockito.when(resultSet.getObject(1, OffsetTime.class)).thenReturn(expected);

        Assertions.assertEquals(expected, handler.fetchValueObject(Mockito.mock(DBCSession.class), resultSet, column, 0));
    }

    private String literal(Object value) {
        return handler.getValueDisplayString(column, value, DBDDisplayFormat.NATIVE);
    }
}
