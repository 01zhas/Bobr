//! The cases of `BobrCompletionContextTest`, which records the Java engine, on a cold and a warm
//! catalog. Keywords and functions are left out of the compared lists: Java filters them by the
//! grammar position, which is not ported.

use std::sync::Arc;

use bobr_catalog::{Answer, Catalog, ConnectionId, Load, Object, ObjectKind, Request, Segment};
use bobr_sql::analysis::Document;
use bobr_sql::completion::{Completion, List, ProposalKind, Session};
use bobr_sql::{Dialect, Options};

#[allow(clippy::type_complexity)]
const SCHEMAS: &[(&str, &[(&str, &[&str])])] = &[
    (
        "s1",
        &[
            ("orders", &["id", "customer", "total"]),
            ("items", &["order_id", "sku"]),
        ],
    ),
    (
        "s2",
        &[
            ("orders", &["id", "vendor"]),
            ("Mixed Case", &["Odd Name", "plain"]),
        ],
    ),
];

fn object(kind: ObjectKind, name: &str, properties: &[(&str, &str)]) -> Object {
    Object {
        kind,
        name: name.into(),
        properties: properties
            .iter()
            .map(|(k, v)| ((*k).into(), (*v).into()))
            .collect(),
    }
}

fn finish(load: Load) {
    let key = load.key();
    let path: Vec<&str> = key.path.iter().map(|s| &*s.name).collect();
    let Request::List(kind) = key.request else {
        panic!("only lists are read");
    };
    let tables = |schema: &str| {
        SCHEMAS
            .iter()
            .find(|s| s.0 == schema)
            .map_or(&[][..], |s| s.1)
    };
    let objects = match (kind, &path[..]) {
        (ObjectKind::Schema, []) => SCHEMAS.iter().map(|s| object(kind, s.0, &[])).collect(),
        (ObjectKind::Table, [schema]) => tables(schema)
            .iter()
            .map(|t| object(kind, t.0, &[]))
            .collect(),
        (ObjectKind::Column, [schema, table]) => tables(schema)
            .iter()
            .filter(|t| t.0 == *table)
            .flat_map(|t| t.1)
            .map(|c| object(kind, c, &[("type", "text")]))
            .collect(),
        (ObjectKind::Procedure, ["s1"]) => vec![object(
            kind,
            "total_of",
            &[
                ("arguments", "order_id int, currency text"),
                ("comment", "Sum of an order"),
            ],
        )],
        (ObjectKind::Key, ["s1", "items"]) => vec![
            object(kind, "items_pkey", &[("definition", "PRIMARY KEY (sku)")]),
            object(
                kind,
                "items_order",
                &[(
                    "definition",
                    "FOREIGN KEY (order_id) REFERENCES orders(id) ON DELETE CASCADE",
                )],
            ),
        ],
        (ObjectKind::Key, ["s2", "orders"]) => vec![object(
            kind,
            "orders_first",
            &[(
                "definition",
                "FOREIGN KEY (id, vendor) REFERENCES s1.orders(id, \"customer\")",
            )],
        )],
        _ => Vec::new(),
    };
    load.finish(Answer::Complete(objects));
}

fn session(schema: Option<&str>) -> Session {
    Session {
        connection: ConnectionId(1),
        access: Arc::from("owner"),
        root: Vec::<Segment>::new(),
        namespace: ObjectKind::Schema,
        schema: schema.map(str::to_owned),
    }
}

/// The text without `|` and the position of `|` in UTF-16 code units.
fn caret(sql: &str) -> (String, usize) {
    let at = sql.find('|').expect("a caret");
    (sql.replacen('|', "", 1), sql[..at].encode_utf16().count())
}

fn start(sql: &str, schema: Option<&str>, catalog: &Catalog) -> Option<(Completion, String)> {
    let (text, cursor) = caret(sql);
    let mut document = Document::new(Dialect::PostgreSql, Options::default());
    document.update(&text);
    let completion = Completion::new(
        &document,
        Dialect::PostgreSql,
        &text,
        cursor,
        1,
        session(schema),
        catalog,
    )?;
    Some((completion, text))
}

/// Runs loads until the list asks for no more.
fn filled(completion: &mut Completion) -> List {
    for _ in 0..10 {
        let (list, loads) = completion.list();
        if loads.is_empty() {
            assert!(list.complete);
            return list;
        }
        loads.into_iter().for_each(finish);
    }
    panic!("the list keeps loading");
}

fn names(list: &List) -> String {
    list.proposals
        .iter()
        .filter(|p| !matches!(p.kind, ProposalKind::Keyword | ProposalKind::Function))
        .filter(|p| !matches!(p.kind, ProposalKind::Alias | ProposalKind::Procedure))
        .map(|p| p.text.as_str())
        .collect::<Vec<_>>()
        .join(", ")
}

fn list(sql: &str, schema: Option<&str>, catalog: &Catalog) -> (List, String) {
    let (mut completion, text) = start(sql, schema, catalog).expect("a list");
    (filled(&mut completion), text)
}

#[test]
fn proposals_of_the_java_reference() {
    let cases = [
        ("SELECT o.| FROM s1.orders o", "id, customer, total"),
        ("SELECT o.| FROM s2.orders o", "id, vendor"),
        ("SELECT o.cu| FROM s1.orders o", "customer"),
        (
            "SELECT o.| FROM s1.orders o WHERE o.id = '😀'",
            "id, customer, total",
        ),
        ("SELECT 'яя東', o.cu| FROM s1.orders o", "customer"),
        (
            "WITH c AS (SELECT id, customer AS who FROM s1.orders) SELECT c.| FROM c",
            "id, who",
        ),
        (
            "WITH orders AS (SELECT sku FROM s1.items) SELECT o.| FROM orders o",
            "sku",
        ),
        ("SELECT m.| FROM s2.\"Mixed Case\" m", "\"Odd Name\", plain"),
        ("SELECT m.\"Od|\" FROM s2.\"Mixed Case\" m", "\"Odd Name\""),
        (
            "SELECT * FROM s1.orders o JOIN s1.items i ON i.|",
            "order_id, sku",
        ),
        (
            "SELECT * FROM s1.orders o JOIN s1.items i ON o.|",
            "id, customer, total",
        ),
        ("SELECT * FROM s1.|", "orders o, items i"),
        ("SELECT * FROM s1.ord|", "orders o"),
        ("SELECT id| FROM s1.orders a, s2.orders b", "a.id, b.id"),
        (
            "SELECT id| FROM s1.orders, s2.orders",
            "s1.orders.id, s2.orders.id",
        ),
        ("SELECT orders.| FROM s1.orders, s2.orders", "id, vendor"),
        (
            "SELECT * FROM s1.orders o JOIN s2.orders o ON o.|",
            "id, vendor",
        ),
    ];
    let warm = Catalog::new(1 << 20);
    for (sql, expected) in cases {
        let cold = Catalog::new(1 << 20);
        assert_eq!(names(&list(sql, None, &cold).0), expected, "cold: {sql}");
        list(sql, None, &warm);
        let (mut completion, _) = start(sql, None, &warm).expect("a list");
        let (at_once, loads) = completion.list();
        assert!(loads.is_empty() && at_once.complete, "warm: {sql}");
        assert_eq!(names(&at_once), expected, "warm: {sql}");
    }
}

#[test]
fn inserted_text_of_the_java_reference() {
    let cases = [
        (
            "SELECT o.cu| FROM s1.orders o",
            "SELECT o.customer FROM s1.orders o",
        ),
        (
            "SELECT 'яя東', o.cu| FROM s1.orders o",
            "SELECT 'яя東', o.customer FROM s1.orders o",
        ),
        ("SELECT * FROM s1.ord|", "SELECT * FROM s1.orders o"),
        (
            "SELECT id| FROM s1.orders a, s2.orders b",
            "SELECT a.id FROM s1.orders a, s2.orders b",
        ),
        // As in Java, the closing quote after the cursor stays and is doubled.
        (
            "SELECT m.\"Od|\" FROM s2.\"Mixed Case\" m",
            "SELECT m.\"Odd Name\"\" FROM s2.\"Mixed Case\" m",
        ),
    ];
    let catalog = Catalog::new(1 << 20);
    for (sql, expected) in cases {
        let (list, text) = list(sql, None, &catalog);
        let mut units: Vec<u16> = text.encode_utf16().collect();
        units.splice(list.replace.clone(), list.proposals[0].text.encode_utf16());
        assert_eq!(String::from_utf16_lossy(&units), expected);
    }
}

#[test]
fn the_active_schema_resolves_unqualified_names() {
    let catalog = Catalog::new(1 << 20);
    let columns = "SELECT o.| FROM orders o";
    let tables = "SELECT * FROM ord|";
    assert_eq!(names(&list(columns, None, &catalog).0), "");
    assert_eq!(names(&list(tables, None, &catalog).0), "");
    assert_eq!(
        names(&list(columns, Some("s1"), &catalog).0),
        "id, customer, total"
    );
    assert_eq!(names(&list(tables, Some("s1"), &catalog).0), "orders o");
    assert_eq!(names(&list(columns, Some("s2"), &catalog).0), "id, vendor");
    let qualified = "SELECT o.| FROM s1.orders o";
    assert_eq!(
        names(&list(qualified, Some("s2"), &catalog).0),
        "id, customer, total"
    );
}

#[test]
fn a_previous_statement_does_not_affect_an_alias() {
    let catalog = Catalog::new(1 << 20);
    let script = "SELECT '😀', o.id FROM s1.orders o;\nSELECT o.| FROM s2.orders o;";
    let (found, _) = list(script, None, &catalog);
    assert_eq!(names(&found), "id, vendor");
    assert_eq!(found.replace.start, caret(script).1);
    let missing = "SELECT '😀', o.id FROM s1.orders o;\nSELECT o.| FROM missing;";
    assert_eq!(names(&list(missing, None, &catalog).0), "");
}

#[test]
fn a_late_answer_stays_with_its_connection_and_revision() {
    let catalog = Catalog::new(1 << 20);
    let (mut completion, _) = start("SELECT o.| FROM s1.orders o", None, &catalog).unwrap();
    let (first, loads) = completion.list();
    assert!(!first.complete && first.proposals.is_empty());
    assert!(completion.is_current(1));
    assert!(!completion.is_current(2), "the text changed");
    // A second request joins the running load.
    let (mut second, _) = start("SELECT o.| FROM s1.orders o", None, &catalog).unwrap();
    assert!(second.list().1.is_empty());
    catalog.invalidate(ConnectionId(1), &[]);
    assert!(!completion.is_current(1), "the metadata changed");
    loads.into_iter().for_each(finish);
    assert!(!completion.list().0.complete, "a stale answer is not shown");
}

#[test]
fn derived_tables_keywords_signatures_and_inline_hints() {
    let catalog = Catalog::new(1 << 20);
    let derived = "SELECT d.| FROM (SELECT *, sku AS code FROM s1.items) d";
    assert_eq!(
        names(&list(derived, None, &catalog).0),
        "order_id, sku, code"
    );
    let listed = "WITH c(a, b) AS (SELECT 1, 2) SELECT c.| FROM c";
    assert_eq!(names(&list(listed, None, &catalog).0), "a, b");

    let (typed, _) = list("sel|", None, &catalog);
    assert!(typed.proposals.iter().any(|p| p.text == "select"));
    assert_eq!(typed.inline("sel"), Some("ect"));

    let (call, _) = list("SELECT total_of(1, |) FROM s1.orders", Some("s1"), &catalog);
    let signature = call.signature.expect("a signature");
    assert_eq!(signature.active, 1);
    assert_eq!(signature.parameters, ["order_id int", "currency text"]);
    assert_eq!(signature.documentation.as_deref(), Some("Sum of an order"));

    for sql in ["SELECT 'a|", "SELECT 1 -- o.|", "SELECT /* o.|"] {
        assert!(start(sql, None, &catalog).is_none(), "{sql}");
    }
}

#[test]
fn every_cursor_position_of_broken_text_is_answered() {
    let sql = "WITH c(a AS (SELECT *, x. FROM (SELECT \"q FROM s1.orders o JOIN ON o.😀.\n\n\
               ((( ) SELECT :p, ${v}, 'x\n; @set a=1\nSELECT total_of( FROM s1. , [b].`c` /* d";
    let catalog = Catalog::new(1 << 20);
    let mut document = Document::new(Dialect::PostgreSql, Options::default());
    document.update(sql);
    // Past the end and between the halves of a surrogate pair too.
    for cursor in 0..=sql.encode_utf16().count() + 1 {
        let session = session(Some("s1"));
        let completion = Completion::new(
            &document,
            Dialect::PostgreSql,
            sql,
            cursor,
            1,
            session,
            &catalog,
        );
        if let Some(mut completion) = completion {
            let list = filled(&mut completion);
            assert!(list.replace.start <= list.replace.end);
        }
    }
}

#[test]
fn join_conditions_follow_foreign_keys() {
    let cases = [
        (
            "SELECT * FROM orders o JOIN items i ON |",
            Some("i.order_id = o.id"),
        ),
        (
            "SELECT * FROM s1.items JOIN s1.orders o ON |",
            Some("s1.items.order_id = o.id"),
        ),
        (
            "SELECT * FROM orders o JOIN s2.orders v ON |",
            Some("v.id = o.id AND v.vendor = o.\"customer\""),
        ),
        ("SELECT * FROM s2.orders v JOIN items i ON |", None),
        (
            "SELECT * FROM orders o JOIN items i ON i.order_id = 1 WHERE |",
            None,
        ),
    ];
    let catalog = Catalog::new(1 << 20);
    for (sql, expected) in cases {
        let (list, _) = list(sql, Some("s1"), &catalog);
        let condition = list.proposals.iter().find(|p| p.text.contains(" = "));
        assert_eq!(condition.map(|p| p.text.as_str()), expected, "{sql}");
    }
}

#[test]
fn a_statement_starts_with_the_words_which_may_start_one() {
    let catalog = Catalog::new(1 << 20);
    let words = |sql: &str| -> Vec<String> {
        let list = list(sql, Some("s1"), &catalog).0;
        list.proposals.into_iter().map(|p| p.text).collect()
    };
    let start = words("SELECT 1; |");
    assert!(start.iter().any(|w| w == "SELECT"));
    assert!(!start.iter().any(|w| w == "WHERE"));
    assert!(words("SELECT 1 |").iter().any(|w| w == "FROM"));
}

#[test]
fn keywords_are_those_which_may_stand_at_the_cursor() {
    let catalog = Catalog::new(1 << 20);
    let words = |sql: &str| -> Vec<String> {
        let list = list(sql, Some("s1"), &catalog).0;
        let of = |kind| matches!(kind, ProposalKind::Keyword | ProposalKind::Function);
        let found = list.proposals.into_iter().filter(|p| of(p.kind));
        found.map(|p| p.text).collect()
    };
    let has = |sql: &str, word: &str| words(sql).iter().any(|w| w == word);
    assert!(has("SELECT * FROM orders o |", "WHERE"));
    assert!(has("SELECT * FROM orders o |", "JOIN"));
    assert!(has("select * from orders order |", "BY"));
    assert!(!has("SELECT * FROM orders o |", "INSERT"));
    assert!(!has("SELECT * FROM |", "SELECT"));
    assert!(has("INSERT |", "INTO"));
    assert!(has("DELETE |", "FROM"));
    assert!(has("SELECT cou|", "COUNT") || has("SELECT cou|", "count"));
    assert!(!has(
        "SELECT * FROM orders WHERE id = 1 ORDER BY id LIMIT cou|",
        "count"
    ));
}
