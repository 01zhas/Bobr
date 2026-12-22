//! Compares the catalog's size estimate with the memory the process really takes.
//! Linux only. Usage: `catalog_footprint [tables] [columns per table]`.

use std::hint::black_box;
use std::time::Instant;

use bobr_catalog::{Answer, Catalog, ConnectionId, Key, Object, ObjectKind, Request, Segment};

fn resident_bytes() -> usize {
    let status = std::fs::read_to_string("/proc/self/status").expect("Linux only");
    let line = status
        .lines()
        .find(|line| line.starts_with("VmRSS:"))
        .unwrap();
    line.split_whitespace()
        .nth(1)
        .unwrap()
        .parse::<usize>()
        .unwrap()
        * 1024
}

fn main() {
    let mut args = std::env::args()
        .skip(1)
        .map(|arg| arg.parse().expect("a number"));
    let tables: usize = args.next().unwrap_or(5_000);
    let columns: usize = args.next().unwrap_or(20);
    let key = |table: usize| Key {
        connection: ConnectionId(1),
        access: "reader".into(),
        path: vec![
            Segment::new(ObjectKind::Schema, "public"),
            Segment::new(ObjectKind::Table, format!("table_{table:06}")),
        ],
        request: Request::List(ObjectKind::Column),
    };

    let catalog = Catalog::new(usize::MAX);
    let before = resident_bytes();
    let start = Instant::now();
    for table in 0..tables {
        let objects = (0..columns)
            .map(|column| Object {
                kind: ObjectKind::Column,
                name: format!("column_{column:03}").into(),
                properties: vec![
                    ("type".into(), "character varying".into()),
                    ("nullable".into(), "true".into()),
                ],
            })
            .collect();
        let (_, load) = catalog.request(key(table));
        load.unwrap().finish(Answer::Complete(objects));
    }
    let fill = start.elapsed();
    let grown = resident_bytes() - before;

    let start = Instant::now();
    for table in 0..tables {
        black_box(catalog.request(key(table)).0.get().unwrap());
    }
    println!(
        "columns {}, estimate {} MiB, resident +{} MiB, fill {:?}, read per key {:?}",
        tables * columns,
        catalog.cached_bytes() >> 20,
        grown >> 20,
        fill,
        start.elapsed() / u32::try_from(tables).unwrap(),
    );
}
