//! The supervisor with the real worker and real drivers. Needs Java and the SQLite driver, so it
//! runs only through `jdbc-worker/test.sh`. With `BOBR_JDBC_PG_URL` it checks PostgreSQL too.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use bobr_data::Value;
use bobr_jdbc::protocol::{ErrorKind, Hidden, Message, Metadata, Outcome};
use bobr_jdbc::supervisor::{Gone, Launch, Request, Session, Supervisor};

fn env(name: &str) -> String {
    std::env::var(name).expect(name)
}

fn supervisor() -> Supervisor {
    Supervisor::new(Launch {
        java: "java".into(),
        classpath: env("BOBR_JDBC_WORKER_CLASSES").into(),
        options: vec!["-Xmx256m".to_owned()],
        start_timeout: Duration::from_secs(60),
    })
}

struct Database {
    driver: &'static str,
    jar: String,
    url: String,
    properties: Vec<(String, String)>,
}

impl Database {
    fn connect(&self, worker: &Supervisor, auto_commit: bool) -> Session {
        let mut request = worker
            .open(|request| Message::Connect {
                request,
                driver: self.driver.to_owned(),
                jars: vec![self.jar.clone()],
                url: Hidden(self.url.clone()),
                properties: Hidden(self.properties.clone()),
                auto_commit,
            })
            .expect("connect");
        let reply = next(&mut request);
        request
            .session(&reply)
            .unwrap_or_else(|| panic!("{reply:?}"))
    }
}

/// A new SQLite file for one test.
fn sqlite(name: &str) -> (Database, PathBuf) {
    let file = std::env::temp_dir().join(format!("bobr-jdbc-{name}-{}.db", std::process::id()));
    let _ = std::fs::remove_file(&file);
    let database = Database {
        driver: "org.sqlite.JDBC",
        jar: env("BOBR_JDBC_SQLITE_JAR"),
        url: format!("jdbc:sqlite:{}", file.display()),
        properties: Vec::new(),
    };
    (database, file)
}

fn next(request: &mut Request) -> Message {
    request
        .next_timeout(Duration::from_secs(60))
        .expect("a reply in time")
        .unwrap_or_else(|gone| panic!("{gone:?}"))
}

fn execute(
    worker: &Supervisor,
    session: Session,
    sql: &str,
    max_rows: u64,
) -> Result<Request, Gone> {
    worker.on(session, |request, session| Message::Execute {
        request,
        session,
        sql: Hidden(sql.to_owned()),
        max_rows,
        max_bytes: 1 << 20,
    })
}

/// All rows of a statement, or its reply without rows.
fn read(request: &mut Request) -> (Vec<Vec<Value>>, Message) {
    let mut all = Vec::new();
    loop {
        match next(request) {
            Message::Columns { .. } => {}
            Message::Page {
                page,
                more,
                rows,
                request: id,
            } => {
                all.extend(rows.0);
                if !more {
                    let last = Message::Page {
                        page,
                        more,
                        rows: Hidden(Vec::new()),
                        request: id,
                    };
                    return (all, last);
                }
                request.fetch(2, 1 << 20).expect("fetch");
            }
            reply => return (all, reply),
        }
    }
}

fn run(worker: &Supervisor, session: Session, sql: &str) -> (Vec<Vec<Value>>, Message) {
    read(&mut execute(worker, session, sql, 2).expect("send"))
}

fn done(reply: (Vec<Vec<Value>>, Message)) {
    assert!(matches!(reply.1, Message::Done { .. }), "{:?}", reply.1);
}

#[test]
#[ignore = "needs Java"]
fn sqlite_works_and_java_starts_only_for_it() {
    let worker = supervisor();
    assert!(!worker.is_running());
    let (database, file) = sqlite("basic");
    let session = database.connect(&worker, true);
    assert!(worker.is_running());
    done(run(
        &worker,
        session,
        "create table t(id integer primary key, name text, data blob)",
    ));
    let insert =
        "insert into t values (1,'a',x'00ff'),(2,null,null),(3,'ы',null),(4,'d',null),(5,'e',null)";
    assert!(matches!(
        run(&worker, session, insert).1,
        Message::Done {
            updated: Some(5),
            ..
        }
    ));
    let (rows, _) = run(&worker, session, "select id, name, data from t order by id");
    assert_eq!(rows.len(), 5);
    assert_eq!(rows[1][1], Value::Null);
    assert_eq!(rows[2][1], Value::Text("ы".to_owned()));

    for what in [Metadata::Tables, Metadata::Columns] {
        let mut request = worker
            .on(session, |request, session| Message::Metadata {
                request,
                session,
                what,
                catalog: None,
                schema: None,
                table: Some("t".to_owned()),
                max_rows: 100,
                max_bytes: 1 << 20,
            })
            .expect("metadata");
        let (rows, _) = read(&mut request);
        assert_eq!(rows.len(), if what == Metadata::Tables { 1 } else { 3 });
    }

    // a result which is left before its end, then another statement
    let mut request = execute(&worker, session, "select id from t", 1).expect("send");
    assert!(matches!(next(&mut request), Message::Columns { .. }));
    assert!(matches!(
        next(&mut request),
        Message::Page { more: true, .. }
    ));
    request.close().expect("close");
    assert!(matches!(next(&mut request), Message::Done { .. }));
    assert_eq!(run(&worker, session, "select count(*) from t").0.len(), 1);

    let mut request = worker
        .on(session, |request, session| Message::Disconnect {
            request,
            session,
        })
        .expect("disconnect");
    assert!(matches!(next(&mut request), Message::Done { .. }));
    let mut request = execute(&worker, session, "select 1", 1).expect("send");
    assert!(matches!(next(&mut request), Message::Failed(_)));
    worker.stop(Duration::from_secs(10));
    assert!(!worker.is_running());
    std::fs::remove_file(file).expect("remove");
}

#[test]
#[ignore = "needs Java"]
fn a_transaction_which_was_not_committed_is_rolled_back() {
    let (database, file) = sqlite("rollback");
    let worker = supervisor();
    let session = database.connect(&worker, true);
    done(run(&worker, session, "create table t(id integer)"));
    worker.stop(Duration::from_secs(10));
    // the worker ends with the transaction open, as it does when the client goes away
    let session = database.connect(&worker, false);
    run(&worker, session, "insert into t values (1)");
    worker.stop(Duration::from_secs(10));
    let session = database.connect(&worker, true);
    let (rows, _) = run(&worker, session, "select count(*) from t");
    assert!(matches!(rows[0][0], Value::Int(0)), "{:?}", rows[0][0]);
    std::fs::remove_file(file).expect("remove");
}

#[test]
#[ignore = "needs Java"]
fn a_missing_driver_is_said_and_the_worker_stays() {
    let (mut database, file) = sqlite("driver");
    let jar = std::mem::replace(&mut database.jar, "/no/such/driver.jar".to_owned());
    let worker = supervisor();
    for driver in ["org.sqlite.JDBC", "org.example.Missing"] {
        let mut request = worker
            .open(|request| Message::Connect {
                request,
                driver: driver.to_owned(),
                jars: vec![database.jar.clone()],
                url: Hidden(database.url.clone()),
                properties: Hidden::default(),
                auto_commit: true,
            })
            .expect("connect");
        match next(&mut request) {
            Message::Failed(failure) => {
                assert_eq!(failure.kind, ErrorKind::ConnectFailed);
                assert!(!failure.message.0.is_empty());
            }
            reply => panic!("{reply:?}"),
        }
        database.jar.clone_from(&jar);
    }
    let mut info = worker
        .open(|request| Message::DriverInfo {
            request,
            driver: database.driver.to_owned(),
            jars: vec![jar.clone()],
            url: Hidden(database.url.clone()),
        })
        .expect("driver info");
    assert!(!read(&mut info).0.is_empty());
    database.connect(&worker, true);
    let _ = std::fs::remove_file(file);
}

const ENDLESS: &str = "with recursive c(x) as (select 1 union all select x+1 from c) \
                       select count(*) from c";

#[test]
#[ignore = "needs Java"]
fn a_statement_is_canceled_and_a_dead_worker_repeats_nothing() {
    let (database, file) = sqlite("cancel");
    let worker = supervisor();
    let session = database.connect(&worker, true);
    let mut request = execute(&worker, session, ENDLESS, 1).expect("send");
    assert!(request.next_timeout(Duration::from_millis(500)).is_none());
    request.cancel().expect("cancel");
    assert!(matches!(next(&mut request), Message::Cancelled { .. }));

    let mut request = execute(&worker, session, ENDLESS, 1).expect("send");
    assert!(request.next_timeout(Duration::from_millis(500)).is_none());
    worker.kill();
    let start = Instant::now();
    let gone = request.receive().expect_err("the worker is dead");
    assert_eq!(gone.outcome, Outcome::Unknown);
    assert!(start.elapsed() < Duration::from_secs(10));
    assert!(!worker.is_running());
    let stale = execute(&worker, session, "select 1", 1)
        .err()
        .expect("stale");
    assert_eq!(stale.outcome, Outcome::NotSent);
    assert!(!worker.is_running());
    // a new connection is a new process, and the old session stays stale
    let fresh = database.connect(&worker, true);
    assert!(execute(&worker, session, "select 1", 1).is_err());
    assert_eq!(run(&worker, fresh, "select 1").0.len(), 1);
    let _ = std::fs::remove_file(file);
}

#[test]
#[ignore = "needs Java and PostgreSQL"]
fn postgresql_pages_types_and_cancel() {
    let Ok(url) = std::env::var("BOBR_JDBC_PG_URL") else {
        return;
    };
    let database = Database {
        driver: "org.postgresql.Driver",
        jar: env("BOBR_JDBC_PG_JAR"),
        url,
        properties: vec![("user".to_owned(), env("BOBR_JDBC_PG_USER"))],
    };
    let worker = supervisor();
    // without auto commit the driver reads a cursor and not the whole result
    let session = database.connect(&worker, false);
    let (rows, _) = run(&worker, session, "select generate_series(1, 7)");
    assert_eq!(rows.len(), 7);
    let types = "select 1.50::numeric, now(), localtimestamp, current_date, '1 day'::interval, \
                 '12.34'::money, gen_random_uuid(), array[1,2], '{}'::jsonb, 'infinity'::timestamptz, \
                 true, 'a'::bytea, repeat('x', 100000)";
    let (rows, last) = run(&worker, session, types);
    assert_eq!(rows.len(), 1, "{last:?}");
    assert!(matches!(rows[0][12], Value::Lob(_)));
    let mut request = execute(&worker, session, "select pg_sleep(60)", 1).expect("send");
    assert!(request.next_timeout(Duration::from_millis(500)).is_none());
    request.cancel().expect("cancel");
    assert!(matches!(next(&mut request), Message::Cancelled { .. }));
    let (_, reply) = run(&worker, session, "select 1");
    // the canceled statement aborted the transaction: nothing was committed behind the user's back
    assert!(matches!(reply, Message::Failed(_)), "{reply:?}");
}
