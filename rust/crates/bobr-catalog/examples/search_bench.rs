//! Time and memory of the search on 100 000 synthetic objects.
//! `cargo run --release --locked -p bobr-catalog --example search_bench [names.txt]`
//! Figures: experiments/object-search/README.md

use std::fmt::Write as _;
use std::time::Instant;

use bobr_catalog::search::Index;
use bobr_catalog::{Answer, ConnectionId, Key, Object, ObjectKind, Request, Segment};

const SCHEMAS: usize = 10;
const TABLES: usize = 1000;
const COLUMNS: usize = 9;
const RUNS: usize = 200;
const WORDS: [&str; 12] = [
    "order", "customer", "invoice", "report", "payment", "stock", "user", "audit", "price", "rhub",
    "log", "history",
];

fn name(prefix: &str, n: usize) -> String {
    let word = |i: usize| WORDS[i % WORDS.len()];
    format!("{prefix}_{}_{}_{n}", word(n), word(n / WORDS.len() + 3))
}

fn memory(field: &str) -> u64 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    status
        .lines()
        .find_map(|line| line.strip_prefix(field))
        .and_then(|rest| rest.split_whitespace().next()?.parse().ok())
        .unwrap_or(0)
}

fn listing(
    index: &mut Index,
    all: &mut String,
    path: &[Segment],
    kind: ObjectKind,
    names: Vec<String>,
) {
    let objects = names
        .into_iter()
        .map(|name| {
            let _ = writeln!(all, "{name}");
            Object {
                kind,
                name: name.into(),
                properties: vec![],
            }
        })
        .collect();
    index.apply(&key(path, Request::List(kind)), &Answer::Complete(objects));
}

fn key(path: &[Segment], request: Request) -> Key {
    Key {
        connection: ConnectionId(1),
        access: "reader".into(),
        path: path.to_vec(),
        request,
    }
}

fn percentiles(mut run: impl FnMut()) -> (f64, f64) {
    let mut times: Vec<f64> = (0..RUNS)
        .map(|_| {
            let start = Instant::now();
            run();
            start.elapsed().as_secs_f64() * 1000.0
        })
        .collect();
    times.sort_by(f64::total_cmp);
    (times[RUNS / 2], times[RUNS * 95 / 100])
}

fn main() {
    let before = memory("VmRSS:");
    let mut all = String::new();
    let mut index = Index::new();
    let start = Instant::now();
    let schemas: Vec<String> = (0..SCHEMAS).map(|s| format!("schema_{s}")).collect();
    listing(
        &mut index,
        &mut all,
        &[],
        ObjectKind::Schema,
        schemas.clone(),
    );
    for (s, schema) in schemas.iter().enumerate() {
        let mut path = vec![Segment::new(ObjectKind::Schema, schema.as_str())];
        let tables: Vec<String> = (0..TABLES).map(|t| name("T", s * TABLES + t)).collect();
        listing(
            &mut index,
            &mut all,
            &path,
            ObjectKind::Table,
            tables.clone(),
        );
        for (t, table) in tables.iter().enumerate() {
            path.push(Segment::new(ObjectKind::Table, table.as_str()));
            let columns = (0..COLUMNS).map(|c| name("c", t * COLUMNS + c)).collect();
            listing(&mut index, &mut all, &path, ObjectKind::Column, columns);
            path.pop();
        }
    }
    let built = start.elapsed().as_secs_f64() * 1000.0;
    let objects = all.lines().count();
    let dump = std::env::args().nth(1);
    if let Some(file) = &dump {
        std::fs::write(file, &all).expect("write the names");
    }
    drop(all);
    println!(
        "objects {objects}, build {built:.0} ms, RSS +{} KiB, peak {} KiB",
        memory("VmRSS:").saturating_sub(before),
        memory("VmHWM:"),
    );

    for query in [
        "t_rhub_report_9",
        "rhub",
        "report_4",
        "r",
        "schema_3.rhub",
        "absent",
    ] {
        let total = index.search(query, &[], 50).total;
        let (p50, p95) = percentiles(|| {
            std::hint::black_box(index.search(query, &[], 50));
        });
        println!("search {query:?}: {total} matches, p50 {p50:.2} ms, p95 {p95:.2} ms");
    }

    let schema = [Segment::new(ObjectKind::Schema, "schema_5")];
    let named = key(&schema, Request::Named(ObjectKind::Table, "T_new".into()));
    let new = Answer::Complete(vec![Object {
        kind: ObjectKind::Table,
        name: "T_new".into(),
        properties: vec![],
    }]);
    let gone = Answer::Complete(vec![]);
    let (p50, p95) = percentiles(|| index.apply(&named, &new));
    println!("add one table (kept after the first run): p50 {p50:.4} ms, p95 {p95:.4} ms");
    let (p50, p95) = percentiles(|| {
        index.apply(&named, &gone);
        index.apply(&named, &new);
    });
    println!("remove and add one table: p50 {p50:.3} ms, p95 {p95:.3} ms");
}
