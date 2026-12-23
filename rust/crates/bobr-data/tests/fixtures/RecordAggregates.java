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

import java.math.BigDecimal;
import java.util.List;
import java.util.Arrays;
import org.jkiss.dbeaver.model.data.aggregate.FunctionMedian;
import org.jkiss.dbeaver.model.data.aggregate.FunctionMode;
import org.jkiss.dbeaver.model.data.aggregate.IAggregateFunction;

/**
 * Records the median and the mode of the Java functions for tests/profile.rs. They need only
 * their own sources and a stand-in for the log. Run from the repository root:
 * <pre>
 * a=plugins/org.jkiss.dbeaver.model/src/org/jkiss/dbeaver/model/data/aggregate
 * mkdir -p /tmp/agg/stub/org/jkiss/dbeaver
 * printf 'package org.jkiss.dbeaver; public class Log { public static Log getLog(Class&lt;?&gt; c) {
 *   return new Log(); } public void debug(String s) {} }' &gt; /tmp/agg/stub/org/jkiss/dbeaver/Log.java
 * javac -d /tmp/agg/out /tmp/agg/stub/org/jkiss/dbeaver/Log.java $a/{IAggregateFunction,AggregateUtils,
 *   FunctionNumeric,FunctionMedian,FunctionMode}.java rust/crates/bobr-data/tests/fixtures/RecordAggregates.java
 * java -cp /tmp/agg/out RecordAggregates
 * </pre>
 * A line is the values, the median and the mode. A value is `type:text`, `-` is no result.
 */
public class RecordAggregates {
    public static void main(String[] args) {
        List<List<Object>> cases = List.of(
            of(),
            of((Object) null, null),
            of(3L, 1L, 2L),
            of(4L, 1L, 3L, 2L),
            of(5L, null, 5L, 1L, 1L, null),
            of(new BigDecimal("1.50"), new BigDecimal("1.5"), new BigDecimal("2")),
            of(0.5, 2.5, 2.5),
            of("b", "B", "a"),
            of("b", "a", "d", "c"),
            of("x", "y", "y", "x"),
            of("10", "9", "100"),
            of("1", "1.0", "2", "2", "1"),
            of("", "", "a"),
            of(true, false, true),
            of("abc")
        );
        for (List<Object> values : cases) {
            StringBuilder line = new StringBuilder();
            for (Object value : values) {
                line.append(line.isEmpty() ? "" : ",").append(write(value));
            }
            System.out.println(line + "\t" + run(new FunctionMedian(), values) + "\t" + run(new FunctionMode(), values));
        }
    }

    private static List<Object> of(Object... values) {
        return Arrays.asList(values);
    }

    private static String run(IAggregateFunction function, List<Object> values) {
        boolean taken = false;
        for (Object value : values) {
            taken |= function.accumulate(value, false);
        }
        // the panel does not ask a function which took no value
        return taken ? write(function.getResult(values.size())) : "-";
    }

    private static String write(Object value) {
        if (value == null) {
            return "-";
        }
        String type = value instanceof Long ? "i"
            : value instanceof BigDecimal ? "n"
            : value instanceof Double ? "d"
            : value instanceof Boolean ? "b" : "s";
        return type + ":" + value;
    }
}
