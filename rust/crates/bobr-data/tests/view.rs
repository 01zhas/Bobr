//! The reference is Java: `tests/fixtures/view.tsv` is recorded from its classes, and the table
//! tests repeat `ResultSetLocalOperationsTest` (BOBR-58).

use bobr_data::{Date, DateTime, Filter, NumberKind, RowId, SortKey, SortRule, Table, Time, Value};

fn text(value: &str) -> Value {
    Value::Text(value.into())
}

fn unhex(hex: &str) -> String {
    let bytes = (0..hex.len())
        .step_by(2)
        .map(|at| u8::from_str_radix(&hex[at..at + 2], 16).unwrap())
        .collect();
    String::from_utf8(bytes).unwrap()
}

/// How a table orders two values, told by sorting them both ways round.
fn order(a: &Value, b: &Value, rule: SortRule) -> i32 {
    match (swaps(a, b, rule), swaps(b, a, rule)) {
        (false, false) => 0,
        (false, true) => -1,
        (true, false) => 1,
        (true, true) => panic!("{a:?} and {b:?} are each before the other"),
    }
}

/// Whether sorting `[first, second]` puts the second one first.
fn swaps(first: &Value, second: &Value, rule: SortRule) -> bool {
    let mut table = Table::new(1, 1 << 20);
    table
        .append(vec![vec![first.clone()], vec![second.clone()]])
        .unwrap();
    let before = table.order()[0];
    let key = SortKey {
        column: 0,
        descending: false,
    };
    table.sort(&[key], rule, || false).unwrap();
    table.order()[0] != before
}

fn number(text: &str) -> Value {
    match text.split_at(1) {
        ("d", decimal) => Value::Decimal(decimal.parse().unwrap()),
        ("f", double) => Value::Double(double.parse().unwrap()),
        _ => Value::Int(text.parse().unwrap()),
    }
}

#[test]
fn filter_order_and_intervals_are_as_in_java() {
    let (mut same, mut refused, mut failed) = (0, 0, Vec::new());
    for line in include_str!("fixtures/view.tsv").lines() {
        let fields: Vec<_> = line.split('\t').collect();
        match fields[0] {
            "filter" => {
                let flag = |at: usize| fields[at] == "1";
                let needle = unhex(fields[4]);
                match Filter::new(&needle, flag(1), flag(2), flag(3)) {
                    Ok(filter) => {
                        if filter.matches(&unhex(fields[5])) == flag(6) {
                            same += 1;
                        } else {
                            failed.push(format!("{line} {needle:?} {:?}", unhex(fields[5])));
                        }
                    }
                    Err(_) => {
                        assert!(flag(2), "only an expression may be refused: {line}");
                        refused += 1;
                    }
                }
            }
            kind => {
                let (a, b, rule) = match kind {
                    "number" => (number(fields[1]), number(fields[2]), SortRule::Default),
                    "text" => (
                        text(&unhex(fields[1])),
                        text(&unhex(fields[2])),
                        SortRule::Default,
                    ),
                    "interval" => (
                        text(&unhex(fields[1])),
                        text(&unhex(fields[2])),
                        SortRule::PostgresInterval,
                    ),
                    _ => panic!("unknown line: {line}"),
                };
                let expected: i32 = fields[3].parse().unwrap();
                if order(&a, &b, rule) == expected {
                    same += 1;
                } else {
                    failed.push(line.to_owned());
                }
            }
        }
    }
    assert!(
        failed.is_empty(),
        "{} differ, first: {:#?}",
        failed.len(),
        &failed[..failed.len().min(15)]
    );
    println!("{same} as in Java, {refused} expressions refused");
    // Guards against an empty fixture or a filter which refuses too much
    assert!(same > 8_000 && refused < 350, "{same} {refused}");
}

fn day(month: u8, day: u8, second: u8, nano: u32) -> Value {
    Value::Timestamp(DateTime {
        date: Date::new(2026, month, day).unwrap(),
        time: Time::new(0, 0, second, nano).unwrap(),
    })
}

fn decimal(value: &str) -> Value {
    Value::parse_number(value, NumberKind::Decimal).unwrap()
}

/// The rows of `ResultSetLocalOperationsTest`: id, name, amount, created.
fn rows() -> Vec<Vec<Value>> {
    let id = Value::Int;
    vec![
        vec![id(1), text("Алматы"), decimal("10"), day(1, 2, 0, 0)],
        vec![id(2), text("алматы"), decimal("2"), day(1, 1, 0, 0)],
        vec![id(3), Value::Null, decimal("10.0"), Value::Null],
        vec![id(4), text(""), Value::Null, day(1, 2, 0, 0)],
        vec![id(5), text("10"), decimal("2.50"), day(1, 2, 0, 1)],
        vec![id(6), text("2"), decimal("-1"), day(1, 1, 0, 0)],
        vec![
            id(7),
            text("almaty"),
            decimal("9007199254740993"),
            Value::Null,
        ],
        vec![
            id(8),
            text("Astana"),
            decimal("9007199254740992"),
            day(3, 1, 0, 0),
        ],
    ]
}

const NAME: usize = 1;
const AMOUNT: usize = 2;
const CREATED: usize = 3;

fn loaded(rows: Vec<Vec<Value>>) -> Table {
    let mut table = Table::new(4, 1 << 20);
    table.append(rows).unwrap();
    table
}

fn sort(table: &mut Table, keys: &[(usize, bool)]) {
    let keys: Vec<_> = keys
        .iter()
        .map(|&(column, descending)| SortKey { column, descending })
        .collect();
    assert!(table.sort(&keys, SortRule::Default, || false).unwrap());
}

fn filter(table: &mut Table, needle: Option<&str>, case_sensitive: bool) {
    let filter = needle.map(|n| Filter::new(n, case_sensitive, false, false).unwrap());
    assert!(table.set_filter(filter, || false).unwrap());
}

/// The first column of the shown rows.
fn shown(table: &Table) -> Vec<i64> {
    table
        .order()
        .iter()
        .map(|row| match table.row(*row).unwrap()[0] {
            Value::Int(id) => id,
            _ => panic!("no id"),
        })
        .collect()
}

#[test]
fn strings_ignore_case_and_null_is_the_greatest() {
    let mut table = loaded(rows());
    sort(&mut table, &[(NAME, false)]);
    assert_eq!(shown(&table), [4, 5, 6, 7, 8, 1, 2, 3]);
    // Descending order turns the comparison, not the list: 1 is still before 2
    sort(&mut table, &[(NAME, true)]);
    assert_eq!(shown(&table), [3, 1, 2, 8, 7, 6, 5, 4]);
}

#[test]
fn decimals_dates_and_two_keys() {
    let mut table = loaded(rows());
    sort(&mut table, &[(AMOUNT, false)]);
    assert_eq!(shown(&table), [6, 2, 5, 1, 3, 8, 7, 4]);
    sort(&mut table, &[(NAME, false), (AMOUNT, false)]);
    assert_eq!(shown(&table), [4, 5, 6, 7, 8, 2, 1, 3]);
    sort(&mut table, &[(AMOUNT, false), (NAME, true)]);
    assert_eq!(shown(&table), [6, 2, 5, 3, 1, 8, 7, 4]);
    // No keys restore the loaded order
    sort(&mut table, &[]);
    assert_eq!(shown(&table), [1, 2, 3, 4, 5, 6, 7, 8]);
    let mut dates = rows();
    dates[4][CREATED] = day(1, 2, 0, 1);
    let mut table = loaded(dates);
    sort(&mut table, &[(CREATED, false)]);
    assert_eq!(shown(&table), [2, 6, 1, 4, 5, 8, 3, 7]);
}

#[test]
fn filter_looks_for_text_in_any_column() {
    let mut table = loaded(rows());
    filter(&mut table, Some("алматы"), false);
    assert_eq!(shown(&table), [1, 2]);
    filter(&mut table, Some("алматы"), true);
    assert_eq!(shown(&table), [2]);
    // 5 has it in the string, 1 and 3 in the number
    filter(&mut table, Some("10"), false);
    assert_eq!(shown(&table), [1, 3, 5]);
    filter(&mut table, Some("2026-01-02"), false);
    assert_eq!(shown(&table), [1, 4, 5]);
    filter(&mut table, Some("nothing"), false);
    assert!(shown(&table).is_empty());
    filter(&mut table, None, false);
    assert_eq!(shown(&table), [1, 2, 3, 4, 5, 6, 7, 8]);
}

#[test]
fn filter_keeps_the_order_and_appended_rows_wait_for_the_next_sort() {
    let mut table = loaded(rows());
    filter(&mut table, Some("алматы"), false);
    sort(&mut table, &[(AMOUNT, false)]);
    // BOBR-157: the shown rows do not move while the filter is on
    assert_eq!(shown(&table), [1, 2]);
    let more = vec![
        vec![Value::Int(9), text("Алматы"), decimal("3"), Value::Null],
        vec![Value::Int(10), text("Kokshetau"), decimal("0"), Value::Null],
    ];
    table.append(more).unwrap();
    assert_eq!(shown(&table), [1, 2, 9]);
    filter(&mut table, None, false);
    assert_eq!(shown(&table), [6, 2, 5, 1, 3, 8, 7, 4, 9, 10]);
    sort(&mut table, &[(AMOUNT, false)]);
    assert_eq!(shown(&table), [6, 10, 2, 5, 9, 1, 3, 8, 7, 4]);
}

#[test]
fn sorting_and_filtering_keep_ids_and_edits() {
    let mut table = loaded(rows());
    let second: RowId = table.order()[1];
    table.set(second, NAME, text("Zaysan")).unwrap();
    let new = table
        .add(
            0,
            vec![Value::Int(11), text("Aktau"), Value::Null, Value::Null],
        )
        .unwrap();
    sort(&mut table, &[(NAME, false)]);
    // The edited and the new name take part
    assert_eq!(shown(&table), [4, 5, 6, 11, 7, 8, 2, 1, 3]);
    assert_eq!(table.row(second).unwrap()[NAME], text("Zaysan"));
    filter(&mut table, Some("a"), false);
    assert_eq!(shown(&table), [11, 7, 8, 2]);
    table.reset_row(new);
    assert_eq!(shown(&table), [7, 8, 2]);
    assert!(table.is_dirty());
}

#[test]
fn a_stopped_calculation_changes_nothing() {
    let mut table = loaded(rows());
    let key = SortKey {
        column: AMOUNT,
        descending: false,
    };
    assert!(!table.sort(&[key], SortRule::Default, || true).unwrap());
    let wanted = Filter::new("алматы", false, false, false).unwrap();
    assert!(!table.set_filter(Some(wanted), || true).unwrap());
    assert_eq!(shown(&table), [1, 2, 3, 4, 5, 6, 7, 8]);
    table.append(vec![rows().remove(2)]).unwrap();
    assert_eq!(table.order().len(), 9);
}

#[test]
fn unloaded_rows_and_unknown_columns_are_errors() {
    let mut table = loaded(rows());
    let key = SortKey {
        column: 4,
        descending: false,
    };
    assert!(table.sort(&[key], SortRule::Default, || false).is_err());
    table.unload(0);
    let key = SortKey { column: 0, ..key };
    assert!(table.sort(&[key], SortRule::Default, || false).is_err());
    let wanted = Filter::new("a", false, false, false).unwrap();
    assert!(table.set_filter(Some(wanted), || false).is_err());
    assert_eq!(table.order().len(), 8);
}

#[test]
fn expressions_which_java_reads_differently_are_refused() {
    for pattern in [
        r"\bx", r"(x)\1", "(?=x)", "x++", "[a&&b]", r"\p{L}", "x**", "{2}",
    ] {
        assert!(
            Filter::new(pattern, false, true, false).is_err(),
            "{pattern}"
        );
    }
    assert!(Filter::new("x", false, true, true).is_err());
    let filter = Filter::new(r"^ал\w*\s\d+$", false, true, false).unwrap();
    // \w of Java has no Cyrillic letters
    assert!(!filter.matches("алматы 10"));
    assert!(filter.matches("АЛmaty 10\n"));
}
