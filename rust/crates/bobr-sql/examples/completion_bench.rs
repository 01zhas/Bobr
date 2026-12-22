//! Time from an edit to the first and to the final list in a long script.
//!
//! `cargo run --release -p bobr-sql --example completion_bench`

use std::sync::Arc;
use std::time::Instant;

use bobr_catalog::{Answer, Catalog, ConnectionId, Object, ObjectKind, Request};
use bobr_sql::analysis::Document;
use bobr_sql::completion::{Completion, Session};
use bobr_sql::{Dialect, Options};

const COLUMNS: usize = 100;
const RUNS: usize = 20;

fn main() {
    let catalog = Catalog::new(16 << 20);
    for statements in [100, 1000, 10_000] {
        let head: String = (0..statements - 1)
            .map(|i| format!("SELECT a.c{i}, b.c1 FROM s.t a JOIN s.t b ON a.c1 = b.c1;\n"))
            .collect();
        let tail = "SELECT o.c FROM s.t o;";
        let text = format!("{head}{tail}");
        let cursor = head.len() + "SELECT o.c".len();
        let mut document = Document::new(Dialect::PostgreSql, Options::default());
        document.update(&text.replacen("SELECT o.c ", "SELECT o. ", 1));
        let (mut first, mut last) = (Vec::new(), Vec::new());
        for run in 0..RUNS {
            catalog.invalidate(ConnectionId(1), &[]);
            let typed = if run % 2 == 0 {
                text.clone()
            } else {
                text.replacen("FROM s.t o;", "FROM s.t o ;", 1)
            };
            let start = Instant::now();
            document.update(&typed);
            let session = Session {
                connection: ConnectionId(1),
                access: Arc::from("owner"),
                root: Vec::new(),
                namespace: ObjectKind::Schema,
                schema: None,
            };
            let mut completion = Completion::new(
                &document,
                Dialect::PostgreSql,
                &typed,
                cursor,
                run as u64,
                session,
                &catalog,
            )
            .expect("not in a comment");
            let (mut list, mut loads) = completion.list();
            first.push(start.elapsed());
            while !loads.is_empty() {
                for load in loads {
                    let Request::List(kind) = load.key().request else {
                        unreachable!("only lists are read")
                    };
                    let object = |name: String| Object {
                        kind,
                        name: name.into(),
                        properties: Vec::new(),
                    };
                    load.finish(Answer::Complete(match kind {
                        ObjectKind::Schema => vec![object("s".into())],
                        ObjectKind::Table => vec![object("t".into())],
                        ObjectKind::Column => {
                            (0..COLUMNS).map(|i| object(format!("c{i}"))).collect()
                        }
                        _ => Vec::new(),
                    }));
                }
                (list, loads) = completion.list();
            }
            last.push(start.elapsed());
            assert_eq!(list.proposals.len(), COLUMNS);
        }
        first.sort();
        last.sort();
        println!(
            "{statements} statements: first {:?}, final {:?}",
            first[RUNS / 2],
            last[RUNS / 2]
        );
    }
    // The peak resident memory of the process, where the system reports it.
    if let Ok(status) = std::fs::read_to_string("/proc/self/status") {
        for line in status.lines().filter(|l| l.starts_with("VmHWM")) {
            println!("{line}");
        }
    }
}
