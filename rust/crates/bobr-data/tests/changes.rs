//! The statements which save the changes of a table.

use bobr_data::changes::{ColumnTarget, Dialect, Kind, Refusal, Target, literal, plan};
use bobr_data::{RowId, Table, Value};

fn text(text: &str) -> Value {
    Value::Text(text.into())
}

fn table() -> Table {
    let mut table = Table::new(3, usize::MAX);
    let rows = vec![
        vec![Value::Int(1), text("one"), Value::Null],
        vec![Value::Int(2), text("two"), Value::Int(5)],
    ];
    assert!(table.append(rows).is_ok());
    table
}

/// The id of a received row.
fn id(table: &Table, index: usize) -> RowId {
    table.page_rows(0).nth(index).unwrap()
}

fn target(key: Vec<usize>) -> Target {
    let column = |name: &str| ColumnTarget {
        name: name.into(),
        comparable: true,
    };
    Target {
        schema: Some("s".into()),
        table: "a\"b".into(),
        columns: vec![column("id"), column("name"), column("n")],
        key,
    }
}

fn sql(table: &Table) -> Vec<String> {
    let statements = plan(table, &target(vec![0]), Dialect::Postgres).unwrap();
    statements.into_iter().map(|s| s.sql).collect()
}

#[test]
fn deletes_updates_and_inserts_name_one_row_each() {
    let mut table = table();
    table.set(id(&table, 0), 1, text("uno")).unwrap();
    table.set(id(&table, 0), 2, Value::Int(3)).unwrap();
    table.remove(id(&table, 1)).unwrap();
    table
        .add(2, vec![Value::Null, text("it's"), Value::Null])
        .unwrap();
    table.add(3, vec![Value::Null; 3]).unwrap();
    assert_eq!(
        sql(&table),
        [
            r#"DELETE FROM "s"."a""b" WHERE "id" = 2"#,
            r#"UPDATE "s"."a""b" SET "name" = 'uno', "n" = 3 WHERE "id" = 1 AND "name" = 'one' AND "n" IS NULL"#,
            r#"INSERT INTO "s"."a""b" ("name") VALUES ('it''s')"#,
            r#"INSERT INTO "s"."a""b" DEFAULT VALUES"#,
        ]
    );
    let kinds: Vec<_> = plan(&table, &target(vec![0]), Dialect::Sqlite)
        .unwrap()
        .iter()
        .map(|s| s.kind)
        .collect();
    assert_eq!(
        kinds,
        [Kind::Delete, Kind::Update, Kind::Insert, Kind::Insert]
    );
}

#[test]
fn a_changed_key_is_found_by_its_old_value() {
    let mut table = table();
    table.set(id(&table, 1), 0, Value::Int(20)).unwrap();
    assert_eq!(
        sql(&table),
        [r#"UPDATE "s"."a""b" SET "id" = 20 WHERE "id" = 2"#]
    );
}

#[test]
fn no_row_is_written_without_a_sure_key_and_value() {
    let refused = |table: &Table, key| plan(table, &target(key), Dialect::Postgres).unwrap_err();
    let mut edited = table();
    let first = id(&edited, 0);
    edited.set(first, 1, text("x")).unwrap();
    assert_eq!(refused(&edited, vec![]), Refusal::NoKey);
    // The key column holds NULL in the first row
    assert_eq!(refused(&edited, vec![2]), Refusal::NullKey(first));
    edited.set(first, 1, text("a\0b")).unwrap();
    assert_eq!(refused(&edited, vec![0]), Refusal::Unwritable(first, 1));
    edited.set(first, 1, text("x")).unwrap();
    edited
        .refresh_row(first, vec![Value::Int(1), text("other"), Value::Null])
        .unwrap();
    assert_eq!(refused(&edited, vec![0]), Refusal::Conflict(first, 1));
    edited.unload(0);
    edited.reset(first, 1);
    assert!(sql(&edited).is_empty());
}

#[test]
fn literals_are_exact_or_refused() {
    let pg = |value: Value| literal(&value, Dialect::Postgres);
    assert_eq!(pg(text("a'b\\c")).unwrap(), "E'a''b\\\\c'");
    assert_eq!(pg(text("a'b")).unwrap(), "'a''b'");
    assert_eq!(pg(Value::Bytes(vec![0, 255])).unwrap(), "'\\x00ff'::bytea");
    assert_eq!(
        literal(&Value::Bytes(vec![0, 255]), Dialect::Sqlite).unwrap(),
        "X'00ff'"
    );
    assert_eq!(pg(Value::Double(0.1 + 0.2)).unwrap(), "0.30000000000000004");
    assert_eq!(pg(Value::Double(f64::NAN)).unwrap(), "'NaN'");
    assert_eq!(literal(&Value::Double(f64::NAN), Dialect::Sqlite), None);
    assert_eq!(pg(Value::Array(vec![Value::Int(1)])), None);
}
