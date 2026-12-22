use bobr_catalog::compare::{Kind, Snapshot, diff};
use bobr_catalog::ddl::script;

/// Rows as the snapshot query writes them; `|` stands for the field separator.
fn snapshot(rows: &[&str]) -> Snapshot {
    Snapshot::parse(&rows.join("\u{1e}").replace('|', "\u{1f}")).unwrap()
}

const TABLE: &str = "table|s||t|persistence|p";

fn column(name: &str, kind: &str) -> String {
    format!("column|s|t|{name}|type|{kind}|not_null|false|default||position|1")
}

#[test]
fn an_unreadable_schema_is_not_an_absent_one() {
    let target = snapshot(&["schema|s||s", TABLE]);
    let source = snapshot(&["unreadable|s||s"]);
    let diff = diff(&source, &target);
    assert!(diff.is_empty());
    assert_eq!(diff.not_compared, ["schema s: no privilege to read it"]);
    assert!(script(&source, &target, &diff).steps.is_empty());
}

#[test]
fn an_unknown_property_changes_nothing() {
    let id = column("id", "integer");
    let source = snapshot(&[TABLE, &id]);
    let target = snapshot(&["table|s||t", &id]);
    let diff = diff(&source, &target);
    assert!(diff.is_empty());
    assert_eq!(diff.not_compared, ["s.t: persistence is unknown"]);
}

#[test]
fn a_rename_is_flagged_and_its_drop_is_marked_dangerous() {
    let source = snapshot(&[TABLE, &column("New Name", "integer")]);
    let target = snapshot(&[TABLE, &column("old\"name", "integer")]);
    let diff = diff(&source, &target);
    assert_eq!(diff.possible_renames.len(), 1);
    assert_eq!(diff.possible_renames[0].0.kind, Kind::Column);
    let sql = script(&source, &target, &diff).to_sql();
    assert!(
        sql.contains("-- DANGER: drops data\nALTER TABLE \"s\".\"t\" DROP COLUMN \"old\"\"name\";")
    );
    assert!(sql.contains("ADD COLUMN \"New Name\" integer;"));
}

#[test]
fn a_damaged_snapshot_is_refused() {
    assert!(Snapshot::parse("table\u{1f}s").is_err());
    assert!(Snapshot::parse("table\u{1f}s\u{1f}\u{1f}t\u{1f}key").is_err());
    assert!(Snapshot::parse("thing\u{1f}s\u{1f}\u{1f}t").is_err());
}
