use bobr_data::{
    Distinct, Held, Lob, LobPreview, Metric, Profile, Profiler, Table, Value, source_query,
};

const ALL: [Metric; 5] = [
    Metric::Distinct,
    Metric::Min,
    Metric::Max,
    Metric::Sum,
    Metric::Average,
];

fn profile(values: &[Value]) -> Profile {
    let mut profiler = Profiler::new(&ALL, 1 << 20);
    for value in values {
        profiler.add(value).unwrap();
    }
    profiler.finish()
}

fn text(value: &str) -> Value {
    Value::Text(value.into())
}

fn decimal(value: &str) -> Value {
    Value::Decimal(value.parse().unwrap())
}

#[test]
fn counts_nulls_and_numbers() {
    let found = profile(&[Value::Null, Value::Int(2), Value::Int(2), Value::Int(4)]);
    assert_eq!((found.rows, found.nulls), (4, 1));
    assert_eq!(found.distinct, Some(Distinct::Exact(2)));
    assert_eq!(found.min, Some(Value::Int(2)));
    assert_eq!(found.max, Some(Value::Int(4)));
    assert_eq!(found.sum, Some(Value::Int(8)));
    assert_eq!(found.average, Some(8.0 / 3.0));
}

#[test]
fn empty_and_all_null_have_no_invented_values() {
    for values in [&[][..], &[Value::Null]] {
        let found = profile(values);
        assert_eq!(found.distinct, Some(Distinct::Exact(0)));
        assert_eq!((found.min, found.max), (None, None));
        assert_eq!((found.sum, found.average), (None, None));
    }
}

#[test]
fn only_asked_metrics_are_computed() {
    let mut profiler = Profiler::new(&[Metric::Distinct], 1 << 20);
    profiler.add(&Value::Int(1)).unwrap();
    let found = profiler.finish();
    assert_eq!((found.rows, found.distinct), (1, Some(Distinct::Exact(1))));
    assert_eq!((found.min, found.max), (None, None));
    assert_eq!((found.sum, found.average), (None, None));
}

#[test]
fn sums_keep_their_precision() {
    let big = profile(&[Value::Int(i64::MAX), Value::Int(i64::MAX)]);
    assert_eq!(big.sum, Some(decimal("18446744073709551614")));
    let money = profile(&[decimal("0.10"), decimal("0.2"), Value::Int(1)]);
    assert_eq!(money.sum, Some(decimal("1.30")));
    let mixed = profile(&[Value::Int(1), Value::Double(0.5), text("2"), text("x")]);
    assert_eq!(mixed.sum, Some(Value::Double(3.5)));
    assert_eq!(mixed.average, Some(3.5 / 3.0));
    // Padding the other number to this scale would need gigabytes
    let tiny = profile(&[decimal("1E-2000000000"), Value::Int(1)]);
    assert!(matches!(tiny.sum, Some(Value::Double(_))));
}

#[test]
fn orders_as_the_panel() {
    let numbers = profile(&[text("10"), text("9")]);
    assert_eq!(numbers.min, Some(Value::Double(9.0)));
    assert_eq!(numbers.max, Some(Value::Double(10.0)));
    let words = profile(&[text("b"), text("B"), text("a")]);
    assert_eq!((words.min, words.max), (Some(text("B")), Some(text("b"))));
    // A text and a number have no order, the first one stays
    let mixed = profile(&[text("x"), Value::Int(1)]);
    assert_eq!((mixed.min, mixed.max), (Some(text("x")), Some(text("x"))));
}

#[test]
fn distinct_stops_at_its_limit() {
    let mut profiler = Profiler::new(&[Metric::Distinct], 200);
    for number in 0..1000 {
        profiler.add(&Value::Int(number % 100)).unwrap();
    }
    let found = profiler.finish();
    assert_eq!(found.rows, 1000);
    assert!(
        matches!(found.distinct, Some(Distinct::AtLeast(2..=100))),
        "{found:?}"
    );
    let lob = Value::Lob(Lob {
        id: 1,
        length: None,
        preview: LobPreview::Text("a".into()),
    });
    assert_eq!(profile(&[lob]).distinct, Some(Distinct::Unknown));
}

#[test]
fn profiles_selection_and_shown_column_of_a_table() {
    let mut table = Table::new(2, 1 << 20);
    table
        .append(vec![
            vec![Value::Int(1), text("a")],
            vec![Value::Int(2), text("b")],
        ])
        .unwrap();
    table.append(vec![vec![Value::Int(3), text("c")]]).unwrap();
    let rows = table.order().to_vec();
    table.set(rows[0], 0, Value::Int(10)).unwrap();

    let column = table.profile_column(0, &ALL, || false).unwrap().unwrap();
    assert_eq!(column.sum, Some(Value::Int(15)));
    let cells = [(rows[0], 0), (rows[1], 1)];
    let selected = table.profile_selection(&cells, &ALL, || false).unwrap();
    assert_eq!(selected.unwrap().sum, Some(Value::Int(10)));

    assert_eq!(table.profile_column(0, &ALL, || true).unwrap(), None);
    assert!(table.profile_column(2, &ALL, || false).is_err());
    table.unload(1);
    assert!(table.profile_column(0, &ALL, || false).is_err());
}

#[test]
fn writes_the_query_of_the_whole_source() {
    assert_eq!(
        source_query(
            "SELECT a FROM t -- all",
            "\"a\"",
            &[Metric::Distinct, Metric::Sum]
        ),
        "SELECT COUNT(*), COUNT(*) - COUNT(\"a\"), COUNT(DISTINCT \"a\"), SUM(\"a\")\n\
         FROM (\nSELECT a FROM t -- all\n) profiled"
    );
}

/// `tests/fixtures/RecordAggregates.java` wrote these from the Java functions.
#[test]
fn median_and_mode_are_those_of_java() {
    let value = |written: &str| match written.split_once(':') {
        Some(("i", text)) => Value::Int(text.parse().unwrap()),
        Some(("n", text)) => decimal(text),
        Some(("d", text)) => Value::Double(text.parse().unwrap()),
        Some(("b", text)) => Value::Bool(text == "true"),
        Some(("s", text)) => Value::Text(text.to_owned()),
        _ => Value::Null,
    };
    for line in include_str!("fixtures/aggregates.tsv").lines() {
        let mut parts = line.split('\t');
        let (values, median, mode) = (
            parts.next().unwrap(),
            parts.next().unwrap(),
            parts.next().unwrap(),
        );
        let mut profiler = Profiler::new(&[Metric::Median, Metric::Mode], 1 << 20);
        for written in values.split(',').filter(|v| !v.is_empty()) {
            profiler.add(&value(written)).unwrap();
        }
        let found = profiler.finish();
        let expected = |written: &str| (written != "-").then(|| Held::Value(value(written)));
        assert_eq!(found.median, expected(median), "median of {values}");
        assert_eq!(found.mode, expected(mode), "mode of {values}");
    }
}

#[test]
fn median_and_mode_stop_at_their_limit() {
    let mut profiler = Profiler::new(&[Metric::Median, Metric::Mode], 1000);
    for number in 0..1000 {
        profiler.add(&Value::Int(number)).unwrap();
    }
    let found = profiler.finish();
    assert_eq!(
        (found.median, found.mode),
        (Some(Held::TooLarge), Some(Held::TooLarge))
    );
}
