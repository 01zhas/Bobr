//! Time and memory of reading a PostgreSQL table through the worker into a `bobr_data::Table`.
//! How to run it and what it gave: experiments/jdbc-worker/README.md.

use std::fs;
use std::time::{Duration, Instant};

use bobr_data::Table;
use bobr_jdbc::protocol::{Hidden, Message};
use bobr_jdbc::supervisor::{Launch, Request, Supervisor};

const PAGE: u64 = 1000;

fn env(name: &str) -> String {
    std::env::var(name).expect(name)
}

fn next(request: &mut Request) -> Message {
    request.receive().expect("reply")
}

/// PSS, RSS and the RSS peak of a process, in MiB.
fn memory(pid: &str) -> [f64; 3] {
    let value = |file: &str, key: &str| {
        let text = fs::read_to_string(format!("/proc/{pid}/{file}")).unwrap_or_default();
        let line = text.lines().find(|l| l.starts_with(key));
        let kib = line.and_then(|l| l.split_whitespace().nth(1));
        kib.and_then(|n| n.parse::<f64>().ok()).unwrap_or(0.0) / 1024.0
    };
    [
        value("smaps_rollup", "Pss:"),
        value("status", "VmRSS:"),
        value("status", "VmHWM:"),
    ]
}

fn children() -> Vec<String> {
    let mut all = Vec::new();
    for task in fs::read_dir("/proc/self/task").expect("tasks").flatten() {
        let text = fs::read_to_string(task.path().join("children")).unwrap_or_default();
        all.extend(text.split_whitespace().map(str::to_owned));
    }
    all
}

fn print(name: &str, [pss, rss, peak]: [f64; 3]) {
    println!("{name}: PSS {pss:.1} MiB, RSS {rss:.1} MiB, peak RSS {peak:.1} MiB");
}

fn main() {
    let worker = Supervisor::new(Launch {
        java: "java".into(),
        classpath: env("BOBR_JDBC_WORKER_CLASSES").into(),
        options: vec!["-Xmx256m".to_owned()],
        start_timeout: Duration::from_secs(60),
    });
    print("client before the first connection", memory("self"));
    let start = Instant::now();
    let mut connect = worker
        .open(|request| Message::Connect {
            request,
            driver: "org.postgresql.Driver".to_owned(),
            jars: vec![env("BOBR_JDBC_PG_JAR")],
            url: Hidden(env("BOBR_JDBC_PG_URL")),
            properties: Hidden(vec![("user".to_owned(), env("BOBR_JDBC_PG_USER"))]),
            auto_commit: false,
        })
        .expect("connect");
    let reply = next(&mut connect);
    let session = connect.session(&reply).expect("connected");
    println!("start and connect: {} ms", start.elapsed().as_millis());

    let start = Instant::now();
    let mut request = worker
        .on(session, |request, session| Message::Execute {
            request,
            session,
            sql: Hidden(env("BOBR_JDBC_SQL")),
            max_rows: PAGE,
            max_bytes: 4 << 20,
            whole: false,
        })
        .expect("execute");
    let mut table = None;
    let mut read = 0;
    loop {
        match next(&mut request) {
            Message::Columns { columns, .. } => {
                table = Some(Table::new(columns.len(), 2 << 30));
            }
            Message::Page { more, rows, .. } => {
                read += rows.0.len();
                let table = table.as_mut().expect("columns first");
                // asked for before this page is stored, so that both processes work at once
                // two pages on the way, as the client reads a result to its end
                if more {
                    let pages = if read == rows.0.len() { 2 } else { 1 };
                    for _ in 0..pages {
                        request.fetch(PAGE, 4 << 20).expect("fetch");
                    }
                }
                table.append(rows.0).expect("the table has room");
                if !more {
                    break;
                }
            }
            reply => panic!("{reply:?}"),
        }
    }
    println!("{read} rows: {} ms", start.elapsed().as_millis());
    print("client", memory("self"));
    for pid in children() {
        print("worker", memory(&pid));
    }
}
