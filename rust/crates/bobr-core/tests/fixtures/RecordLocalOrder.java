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
import org.jkiss.dbeaver.model.data.DBDAttributeBindingMeta;
import org.jkiss.dbeaver.model.data.DBDAttributeConstraint;
import org.jkiss.dbeaver.model.exec.DBCResultSet;
import org.jkiss.dbeaver.model.exec.DBCSession;
import org.jkiss.dbeaver.model.impl.data.DefaultValueHandler;
import org.jkiss.dbeaver.model.impl.local.LocalResultSetColumn;
import org.jkiss.dbeaver.model.runtime.VoidProgressMonitor;

import java.lang.reflect.Proxy;
import java.util.ArrayList;
import java.util.List;
import java.util.Random;

/**
 * Records how ResultSetModel orders rows by integer columns. Prints lines of tab separated fields: row numbers in the new order,
 * then one field for each ordering column in its priority: "+" or "-" for the direction and the values, "n" for NULL.
 * Arguments: number of tables, seed. See rust/README.md.
 */
public class RecordLocalOrder {

    private static final DBPDataSource SOURCE = (DBPDataSource) stub(DBPDataSource.class);

    public static void main(String[] args) {
        Random random = new Random(Long.parseLong(args[1]));
        long[] edges = {Long.MIN_VALUE, Long.MAX_VALUE, Integer.MIN_VALUE, Integer.MAX_VALUE, -1, 0, 1, 2};
        for (int table = Integer.parseInt(args[0]); table > 0; table--) {
            int columns = 1 + random.nextInt(3);
            int rows = random.nextInt(table % 40 == 0 ? 300 : 12);
            List<Object[]> data = new ArrayList<>();
            for (int row = 0; row < rows; row++) {
                Object[] values = new Object[columns];
                for (int column = 0; column < columns; column++) {
                    // A column may hold values of different classes, as after rows are added on the client
                    values[column] = switch (random.nextInt(6)) {
                        case 0 -> null;
                        case 1 -> edges[random.nextInt(edges.length)];
                        case 2 -> (long) random.nextInt(3);
                        default -> random.nextInt(3);
                    };
                }
                data.add(values);
            }
            ResultSetModel model = load(columns, data);
            StringBuilder keys = new StringBuilder();
            // Priorities go from the last column to the first one, so both orders are not the same
            DBDAttributeBinding last = null;
            for (int column = columns - 1, position = 1; column >= 0; column--, position++) {
                boolean descending = random.nextBoolean();
                last = order(model, column, position, descending);
                keys.append('\t').append(descending ? '-' : '+');
                for (int row = 0; row < rows; row++) {
                    Object value = data.get(row)[column];
                    keys.append(row == 0 ? "" : ",").append(value == null ? "n" : value.toString());
                }
            }
            model.resetOrdering(last);
            StringBuilder result = new StringBuilder();
            for (ResultSetRow row : model.getAllRows()) {
                result.append(result.isEmpty() ? "" : ",").append(row.getRowNumber());
            }
            System.out.print(result.toString() + keys + '\n');
        }
    }

    @NotNull
    static DBDAttributeBinding order(@NotNull ResultSetModel model, int column, int position, boolean descending) {
        DBDAttributeBinding binding = model.getAttributes()[column];
        DBDAttributeConstraint constraint = model.getDataFilter().getConstraint(binding);
        constraint.setOrderPosition(position);
        constraint.setOrderDescending(descending);
        return binding;
    }

    @NotNull
    static ResultSetModel load(int columns, @NotNull List<Object[]> data) {
        DBDAttributeBinding[] bindings = new DBDAttributeBinding[columns];
        DBCSession session = (DBCSession) stub(DBCSession.class);
        DBCResultSet resultSet = (DBCResultSet) stub(DBCResultSet.class);
        for (int i = 0; i < columns; i++) {
            bindings[i] = new DBDAttributeBindingMeta(
                null, session, new LocalResultSetColumn(resultSet, i, "c" + i, DBPDataKind.NUMERIC)
            ) {
                @Override
                public DBPDataSource getDataSource() {
                    return SOURCE;
                }
            };
            bindings[i].setTransformHandler(DefaultValueHandler.INSTANCE);
        }
        ResultSetModel model = new ResultSetModel();
        model.setMetaData(resultSet, bindings);
        model.setData(new VoidProgressMonitor(), data);
        return model;
    }

    // Used only while rows are loaded, the ordering does not call it
    @Nullable
    private static Object stub(@NotNull Class<?> type) {
        return Proxy.newProxyInstance(RecordLocalOrder.class.getClassLoader(), new Class<?>[]{type}, (proxy, method, arguments) -> {
            Class<?> result = method.getReturnType();
            return switch (method.getName()) {
                case "equals" -> proxy == arguments[0];
                case "hashCode" -> System.identityHashCode(proxy);
                case "getDataSource", "getParentObject" -> null;
                default -> result == boolean.class ? (Object) false
                    : result == int.class ? (Object) 0
                    : result == long.class ? (Object) 0L
                    : result == String.class ? "stub"
                    : result.isInterface() && result.getName().startsWith("org.jkiss") ? stub(result) : null;
            };
        });
    }
}
