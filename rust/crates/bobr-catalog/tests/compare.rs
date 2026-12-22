//! The rules which need no database. `compare_postgres.rs` applies plans to a real one.

use bobr_catalog::compare::{Column, Constraint, Name, Schema, Table, View, plan, postgres};

fn column(name: &str, data_type: &str) -> Column {
    Column {
        name: name.into(),
        data_type: data_type.into(),
        ..Column::default()
    }
}

fn schema(tables: &[(&str, &[(&str, &str)])]) -> Schema {
    let mut schema = Schema::default();
    for (name, columns) in tables {
        let table = Table {
            columns: columns.iter().map(|(n, t)| column(n, t)).collect(),
            ..Table::default()
        };
        schema.tables.insert(Name::new("app", *name), table);
    }
    schema
}

#[test]
fn a_destructive_script_needs_confirmation() {
    let old = schema(&[("t", &[("a", "int")])]);
    let plan = plan(&old, &Schema::default());
    assert_eq!(plan.destructive().count(), 1);
    assert_eq!(plan.script(false), None);
    assert_eq!(
        plan.script(true).unwrap(),
        "BEGIN;\nDROP TABLE IF EXISTS \"app\".\"t\";\nCOMMIT;\n"
    );
}

#[test]
fn an_incomplete_snapshot_drops_nothing() {
    let old = schema(&[("t", &[("a", "int")]), ("u", &[("a", "int")])]);
    let wanted = Schema {
        incomplete: true,
        ..Schema::default()
    };
    let plan = plan(&old, &wanted);
    assert_eq!(plan.operations, []);
    assert!(plan.warnings[0].contains("incomplete"));
}

#[test]
fn possible_renames_are_reported_not_guessed() {
    let old = schema(&[("t", &[("a", "int")]), ("u", &[("x", "text")])]);
    let new = schema(&[("t", &[("b", "int")]), ("v", &[("x", "text")])]);
    let plan = plan(&old, &new);
    let renames = plan
        .warnings
        .iter()
        .filter(|w| w.contains("may be a rename"));
    assert_eq!(renames.count(), 2);
    assert!(plan.operations.iter().all(|o| !o.sql.contains("RENAME")));
}

#[test]
fn dependents_of_a_table() {
    let mut schema = schema(&[("t", &[]), ("u", &[])]);
    let t = Name::new("app", "t");
    let foreign = Constraint {
        definition: "FOREIGN KEY (a) REFERENCES app.t(a)".into(),
        references: Some(t.clone()),
        unique: false,
    };
    let u = Name::new("app", "u");
    let table = schema.tables.get_mut(&u).unwrap();
    table.constraints.insert("u_t".into(), foreign);
    let mut view = View::default();
    view.depends_on.insert(t.clone());
    schema.views.insert(Name::new("app", "v"), view);
    let dependents: Vec<&str> = schema
        .dependents(&t)
        .into_iter()
        .map(|n| n.name.as_str())
        .collect();
    assert_eq!(dependents, ["u", "v"]);
}

#[test]
fn rows_which_the_query_does_not_give_are_refused() {
    assert!(postgres::schema(&[vec!["table"]]).is_none());
    let orphan = ["column", "app", "missing", "a", "int", "f", "", ""];
    assert!(postgres::schema(&[orphan.to_vec()]).is_none());
    let trigger = ["unsupported", "app", "tg on t", "trigger", "", "", "", ""];
    let schema = postgres::schema(&[trigger.to_vec()]).unwrap();
    assert_eq!(plan(&Schema::default(), &schema).operations, []);
    assert_eq!(schema.unsupported.len(), 1);
}
