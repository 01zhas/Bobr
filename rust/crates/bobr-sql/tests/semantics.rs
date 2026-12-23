//! Unknown tables and columns, with the messages of the semantic analysis of the Java editor.

use std::sync::Arc;

use bobr_catalog::{Answer, Catalog, ConnectionId, Load, Object, ObjectKind, Request, Segment};
use bobr_sql::analysis::Document;
use bobr_sql::completion::Session;
use bobr_sql::semantics::Check;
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

fn run(sql: &str, dialect: Dialect, catalog: &Catalog) -> Vec<String> {
    let mut document = Document::new(dialect, Options::default());
    document.update(sql);
    let mut check = Check::new(session(Some("s1")), catalog);
    for _ in 0..10 {
        let (found, loads) = check.run(&document);
        if loads.is_empty() {
            let units: Vec<u16> = sql.encode_utf16().collect();
            return found
                .into_iter()
                .map(|d| {
                    let word = &units[d.offset..d.offset + d.length];
                    format!("{}: {}", String::from_utf16_lossy(word), d.message)
                })
                .collect();
        }
        loads.into_iter().for_each(finish);
    }
    panic!("the check keeps loading");
}

#[test]
fn known_names_are_not_reported() {
    let catalog = Catalog::new(1 << 20);
    for sql in [
        "SELECT id, o.customer, orders.total FROM orders, s1.orders o WHERE o.id > 0",
        "SELECT ID FROM Orders",
        "SELECT ctid, o.xmin, true, current_date, id::text, CURRENT_TIMESTAMP FROM orders o",
        "SELECT total AS t, count(*) c FROM orders GROUP BY t HAVING count(*) > 1 ORDER BY c",
        "SELECT EXTRACT(year FROM total), CAST(id AS int) FROM orders",
        "SELECT o FROM orders o",
        "SELECT x.a, b FROM (SELECT id AS a, sku AS b FROM orders, items) x",
        "SELECT v.id, total FROM (SELECT * FROM s1.orders) v",
        "SELECT v.anything, nothing FROM (SELECT upper(customer) FROM orders) v",
        "SELECT a, b FROM orders t(a, b)",
        "SELECT anything FROM generate_series(1, 2) g",
        "SELECT g, anything FROM orders, generate_series(1, 2) g",
        "WITH c AS (SELECT id, customer AS who FROM orders) SELECT who, c.id FROM c",
        "WITH c (k) AS (SELECT id FROM orders) SELECT k FROM c",
        "WITH RECURSIVE r AS (SELECT 1 AS n UNION ALL SELECT n + 1 FROM r) SELECT n FROM r",
        "SELECT id FROM orders o WHERE EXISTS (SELECT 1 FROM items WHERE order_id = o.id)",
        "SELECT id FROM orders o, LATERAL (SELECT sku FROM items WHERE order_id = o.id) i",
        "SELECT id, sku FROM orders JOIN items ON order_id = id",
        "SELECT :p, ${q} FROM orders WHERE id = :p",
        "SELECT * FROM pg_class",
        "SELECT relname FROM pg_class",
        "SELECT * FROM information_schema.tables",
        "SELECT * FROM public.anything",
        "UPDATE orders SET total = total + 1 WHERE customer = 'x' RETURNING id",
        "UPDATE orders o SET total = i.sku FROM items i WHERE i.order_id = o.id",
        "DELETE FROM items USING orders o WHERE o.id = order_id",
        "INSERT INTO orders (id, total) SELECT order_id, sku FROM items",
        "INSERT INTO items (sku) VALUES ('a') ON CONFLICT (sku) DO UPDATE SET sku = excluded.sku",
        "CREATE TABLE later (a int); SELECT * FROM later",
        "SELECT \"Odd Name\", plain FROM s2.\"Mixed Case\"",
        "SELECT customer, count(*) FROM orders GROUP BY 1 ORDER BY count",
        "SELECT id AS k FROM orders ORDER BY k, customer, total + 1, 2",
        "SELECT case when id > 0 then 1 end FROM orders ORDER BY \"case\"",
        "SELECT id + 1 FROM orders ORDER BY anything",
        "SELECT id FROM orders UNION SELECT sku FROM items ORDER BY anything",
        "MERGE INTO orders o USING items i ON o.id = i.order_id \
         WHEN MATCHED THEN UPDATE SET total = i.sku \
         WHEN NOT MATCHED THEN INSERT (id, total) VALUES (i.order_id, i.sku)",
        "ALTER TABLE orders ADD COLUMN note text, DROP COLUMN note",
        "ALTER TABLE IF EXISTS missing DROP COLUMN x",
        "DROP TABLE IF EXISTS missing",
        "CREATE INDEX i ON orders (id, lower(customer))",
        "this is not sql",
        "INSERT INTO items AS i (sku) VALUES ('a') ON CONFLICT (sku) \
         DO UPDATE SET sku = (SELECT i.sku FROM orders WHERE order_id = i.order_id)",
        "ALTER TABLE orders ADD COLUMN note text; SELECT note FROM orders",
        "SET search_path TO s2; SELECT vendor FROM orders",
        "CREATE TABLE s1.orders2 (a int) PARTITION BY nonsense ???; SELECT * FROM orders2",
        "CREATE POLICY p ON orders USING (EXISTS (SELECT 1 FROM items WHERE order_id = orders.id))",
        "SELECT * FROM (WITH w AS (SELECT sku FROM items) SELECT * FROM w) x",
    ] {
        assert_eq!(run(sql, Dialect::PostgreSql, &catalog), [""; 0], "{sql}");
    }
}

#[test]
fn unknown_names_are_reported_where_they_stand() {
    let cases: [(&str, &[&str]); 19] = [
        (
            "SELECT * FROM missing",
            &["missing: Table missing not found"],
        ),
        (
            "EXPLAIN SELECT * FROM missing",
            &["missing: Table missing not found"],
        ),
        (
            "WITH c AS (SELECT 1 AS a) UPDATE orders SET total = nope FROM c",
            &["nope: Column nope not found"],
        ),
        ("SELECT * FROM s2.items", &["items: Table items not found"]),
        ("SELECT nope FROM orders", &["nope: Column nope not found"]),
        (
            "SELECT '😀', o.nope\nFROM orders o WHERE x.id = 1",
            &["nope: Column nope not found", "x: Table x not found"],
        ),
        (
            "SELECT 1;\n  SELECT \"Id\" FROM orders",
            &["\"Id\": Column Id not found"],
        ),
        (
            "SELECT c.total FROM (SELECT id FROM orders) c",
            &["total: Column total not found"],
        ),
        (
            "WITH c AS (SELECT nope FROM orders) SELECT id FROM c",
            &["nope: Column nope not found", "id: Column id not found"],
        ),
        (
            "SELECT id FROM orders WHERE id IN (SELECT bad FROM items)",
            &["bad: Column bad not found"],
        ),
        (
            "UPDATE orders SET nope = 1",
            &["nope: Column nope not found"],
        ),
        (
            "SELECT id FROM orders ORDER BY nope",
            &["nope: Column nope not found"],
        ),
        (
            "MERGE INTO orders o USING items i ON o.id = i.nope \
             WHEN MATCHED THEN UPDATE SET bad = 1",
            &["bad: Column bad not found", "nope: Column nope not found"],
        ),
        (
            "ALTER TABLE orders DROP COLUMN nope; SELECT * FROM missing",
            &["nope: Column nope not found"],
        ),
        ("DROP TABLE missing", &["missing: Table missing not found"]),
        (
            "CREATE INDEX i ON orders (nope)",
            &["nope: Column nope not found"],
        ),
        ("TRUNCATE missing", &["missing: Table missing not found"]),
        (
            "DELETE FROM orders WHERE sku = 1",
            &["sku: Column sku not found"],
        ),
        (
            "INSERT INTO orders (id, sku) VALUES (1, 2)",
            &["sku: Column sku not found"],
        ),
    ];
    let catalog = Catalog::new(1 << 20);
    for (sql, expected) in cases {
        assert_eq!(run(sql, Dialect::PostgreSql, &catalog), expected, "{sql}");
    }
}

#[test]
fn other_dialects_read_names_their_way() {
    let catalog = Catalog::new(1 << 20);
    for sql in [
        "SELECT ID, \"a string\" FROM ORDERS",
        "SELECT DATEDIFF(day, id, id) FROM orders",
        "SELECT @@version, rowid FROM orders",
    ] {
        assert_eq!(run(sql, Dialect::Sqlite, &catalog), [""; 0], "{sql}");
    }
}
