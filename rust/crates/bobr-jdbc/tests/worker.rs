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
        whole: false,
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
    // money is its text below and above a thousand, never a number cut at the separator
    for (value, shown) in [("12.34", "$12.34"), ("1234.5", "$1,234.50")] {
        let (rows, _) = run(&worker, session, &format!("select '{value}'::money"));
        assert!(
            matches!(&rows[0][0], Value::Opaque(money) if money.text.as_deref() == Some(shown)),
            "{rows:?}"
        );
    }
    let mut request = execute(&worker, session, "select pg_sleep(60)", 1).expect("send");
    assert!(request.next_timeout(Duration::from_millis(500)).is_none());
    request.cancel().expect("cancel");
    assert!(matches!(next(&mut request), Message::Cancelled { .. }));
    let (_, reply) = run(&worker, session, "select 1");
    // the canceled statement aborted the transaction: nothing was committed behind the user's back
    assert!(matches!(reply, Message::Failed(_)), "{reply:?}");
}

mod statements {
    use bobr_data::Table;
    use bobr_data::changes::{ColumnTarget, Dialect, Target, plan};
    use bobr_jdbc::apply::{Reason, Saved, save};
    use bobr_jdbc::execution::{End, Event, Execution, Statement, Transaction, transaction};
    use bobr_jdbc::script::Connection;
    use bobr_sql::analysis::{Danger, Grammar};

    use super::*;

    const WAIT: Duration = Duration::from_secs(30);

    fn statement(sql: &str, grammar: Grammar, page_rows: u64, confirmed: bool) -> Statement {
        Statement {
            whole: false,
            sql: Hidden(sql.to_owned()),
            grammar,
            page_rows,
            confirmed,
        }
    }

    fn start(worker: &Supervisor, session: Session, sql: &str, grammar: Grammar) -> Execution {
        let (execution, events) =
            Execution::start(worker, session, 1, 1, statement(sql, grammar, 2, true))
                .expect("confirmed");
        assert!(events.is_empty(), "{events:?}");
        execution
    }

    /// Events until the page or the statement ends.
    fn finish(execution: &mut Execution) -> (Vec<Vec<Value>>, Vec<Event>) {
        let (mut rows, mut rest) = (Vec::new(), Vec::new());
        let start = Instant::now();
        while !rest
            .iter()
            .any(|e| matches!(e, Event::More | Event::Ended { .. }))
        {
            assert!(start.elapsed() < WAIT, "no end: {rest:?}");
            for event in execution.poll(Duration::from_secs(1)) {
                match event {
                    Event::Rows(page) => rows.extend(page),
                    event => rest.push(event),
                }
            }
        }
        (rows, rest)
    }

    fn completed(events: &[Event]) -> bool {
        matches!(
            events.last(),
            Some(Event::Ended {
                end: End::Completed,
                ..
            })
        )
    }

    fn count(worker: &Supervisor, session: Session, grammar: Grammar) -> Value {
        let mut execution = start(worker, session, "select count(*) from bobr_t", grammar);
        finish(&mut execution).0[0][0].clone()
    }

    /// Two results, a change rolled back and one committed.
    fn transactions(worker: &Supervisor, session: Session, grammar: Grammar) {
        let run = |sql: &str| {
            let mut execution = start(worker, session, sql, grammar);
            let found = finish(&mut execution);
            assert!(completed(&found.1), "{sql}: {:?}", found.1);
            found
        };
        run("create table bobr_t(id integer)");
        transaction(worker, session, Transaction::Commit, WAIT).expect("commit");
        let (_, events) = run("insert into bobr_t values (1), (2), (3)");
        assert!(matches!(events[0], Event::Updated(3)), "{events:?}");
        transaction(worker, session, Transaction::Rollback, WAIT).expect("rollback");
        assert!(matches!(count(worker, session, grammar), Value::Int(0)));
        run("insert into bobr_t values (1), (2), (3)");
        transaction(worker, session, Transaction::Commit, WAIT).expect("commit");
        run("savepoint s");
        run("delete from bobr_t where id > 0");
        run("rollback to savepoint s");

        // two results open at once, the first read page by page
        let mut first = start(
            worker,
            session,
            "select id from bobr_t order by id",
            grammar,
        );
        let (rows, events) = finish(&mut first);
        assert_eq!(rows.len(), 2);
        assert!(matches!(events.last(), Some(Event::More)));
        let (second, _) = run("select id from bobr_t where id = 3");
        assert_eq!(second.len(), 1);
        assert!(first.next_page().is_empty());
        let (rows, events) = finish(&mut first);
        assert_eq!(rows.len(), 1);
        assert!(completed(&events));

        // switching auto commit on commits, and a later rollback finds nothing
        run("insert into bobr_t values (4)");
        transaction(worker, session, Transaction::AutoCommit(true), WAIT).expect("auto commit");
        transaction(worker, session, Transaction::AutoCommit(false), WAIT).expect("manual");
        transaction(worker, session, Transaction::Rollback, WAIT).expect("rollback");
        assert!(matches!(count(worker, session, grammar), Value::Int(4)));

        let unconfirmed = statement("delete from bobr_t", grammar, 2, false);
        let refused = Execution::start(worker, session, 1, 2, unconfirmed);
        assert_eq!(refused.err(), Some(Danger::AllRows));
        assert!(matches!(count(worker, session, grammar), Value::Int(4)));
    }

    fn canceled(worker: &Supervisor, session: Session, sql: &str, grammar: Grammar) {
        let mut execution = start(worker, session, sql, grammar);
        assert!(execution.poll(Duration::from_millis(500)).is_empty());
        assert!(execution.cancel().is_empty());
        let (rows, events) = finish(&mut execution);
        assert!(rows.is_empty());
        assert!(
            matches!(
                events.last(),
                Some(Event::Ended {
                    end: End::Canceled { .. },
                    ..
                })
            ),
            "{events:?}"
        );
        assert!(execution.close().is_empty());
    }

    /// Changes of a result are written all or none, and another user's change is noticed.
    fn saving(worker: &Supervisor, session: Session, other: Session, dialect: Dialect) {
        let grammar = match dialect {
            Dialect::Postgres => Grammar::PostgreSql,
            Dialect::Sqlite => Grammar::Sqlite,
        };
        let mut connection = Connection {
            worker,
            session,
            generation: 1,
            operation: 100,
            grammar,
            page_rows: 100,
        };
        let run_on = |session: Session, sql: &str| {
            let whole = statement(sql, grammar, 100, true);
            let (mut execution, _) =
                Execution::start(worker, session, 1, 1, whole).expect("confirmed");
            let found = finish(&mut execution);
            assert!(completed(&found.1), "{sql}: {:?}", found.1);
            found.0
        };
        run_on(session, "drop table if exists bobr_s");
        run_on(
            session,
            "create table bobr_s(id integer primary key, name text unique)",
        );
        run_on(session, "insert into bobr_s values (1, 'a'), (2, 'b')");
        transaction(worker, session, Transaction::AutoCommit(true), WAIT).expect("auto commit");
        let names = |session| {
            let rows = run_on(session, "select name from bobr_s order by id");
            let names = rows
                .into_iter()
                .map(|row| row[0].text().unwrap_or_default());
            names.collect::<Vec<_>>().join(",")
        };
        let load = || {
            let mut table = Table::new(2, usize::MAX);
            let rows = run_on(session, "select id, name from bobr_s order by id");
            assert!(table.append(rows).is_ok());
            table
        };
        let column = |name: &str| ColumnTarget {
            name: name.to_owned(),
            comparable: true,
        };
        let target = Target {
            schema: None,
            table: "bobr_s".to_owned(),
            columns: vec![column("id"), column("name")],
            key: vec![0],
        };
        let text = |text: &str| Value::Text(text.to_owned());
        let mut save_all = |table: &Table, manual| {
            let statements = plan(table, &target, dialect).expect("plan");
            save(&mut connection, &statements, manual, &|| false)
        };

        let mut table = load();
        let (first, second) = (table.order()[0], table.order()[1]);
        table.set(first, 1, text("it's")).unwrap();
        table.remove(second).unwrap();
        table.add(2, vec![Value::Int(3), text("c")]).unwrap();
        assert_eq!(save_all(&table, false), Saved::All);
        assert_eq!(names(session), "it's,c");

        // the second change fails, so the first is not written either
        let mut table = load();
        let second = table.order()[1];
        table.set(second, 1, text("d")).unwrap();
        table.add(2, vec![Value::Int(9), text("it's")]).unwrap();
        let saved = save_all(&table, false);
        assert!(
            matches!(
                saved,
                Saved::Nothing {
                    index: 1,
                    reason: Reason::Failed(_)
                }
            ),
            "{saved:?}"
        );
        assert_eq!(names(session), "it's,c");

        // another editor was first
        let mut table = load();
        let first = table.order()[0];
        table.set(first, 1, text("mine")).unwrap();
        run_on(other, "update bobr_s set name = 'theirs' where id = 1");
        transaction(worker, other, Transaction::Commit, WAIT).expect("commit");
        let lost = Saved::Nothing {
            index: 0,
            reason: Reason::Rows(Some(0)),
        };
        assert_eq!(save_all(&table, false), lost);
        assert_eq!(names(session), "theirs,c");

        // with manual commit the changes stay in the user's transaction
        transaction(worker, session, Transaction::AutoCommit(false), WAIT).expect("manual");
        run_on(session, "insert into bobr_s values (4, 'before')");
        let mut table = load();
        let first = table.order()[0];
        table.set(first, 1, text("kept")).unwrap();
        assert_eq!(save_all(&table, true), Saved::All);
        assert_eq!(names(session), "kept,c,before");
        let mut table = load();
        table.add(3, vec![Value::Int(3), text("twice")]).unwrap();
        assert!(matches!(save_all(&table, true), Saved::Nothing { .. }));
        assert_eq!(names(session), "kept,c,before", "the earlier work stays");
        transaction(worker, session, Transaction::Rollback, WAIT).expect("rollback");
        assert_eq!(names(session), "theirs,c");
    }

    #[test]
    #[ignore = "needs Java"]
    fn sqlite_saves_changes() {
        let (database, file) = sqlite("saving");
        let worker = supervisor();
        let session = database.connect(&worker, false);
        let other = database.connect(&worker, false);
        saving(&worker, session, other, Dialect::Sqlite);
        let _ = std::fs::remove_file(file);
    }

    #[test]
    #[ignore = "needs Java and PostgreSQL"]
    fn postgresql_saves_changes() {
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
        let session = database.connect(&worker, false);
        let other = database.connect(&worker, false);
        saving(&worker, session, other, Dialect::Postgres);
    }

    #[test]
    #[ignore = "needs Java"]
    fn sqlite_runs_statements_and_transactions() {
        let (database, file) = sqlite("execution");
        let worker = supervisor();
        let session = database.connect(&worker, false);
        transactions(&worker, session, Grammar::Sqlite);
        canceled(&worker, session, ENDLESS, Grammar::Sqlite);
        let _ = std::fs::remove_file(file);
    }

    #[test]
    #[ignore = "needs Java and PostgreSQL"]
    fn postgresql_runs_statements_and_transactions() {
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
        let session = database.connect(&worker, false);
        let grammar = Grammar::PostgreSql;
        let mut execution = start(&worker, session, "drop table if exists bobr_t", grammar);
        assert!(completed(&finish(&mut execution).1));
        transactions(&worker, session, grammar);

        let notice = "do $$ begin raise notice 'bobr'; end $$";
        let (_, events) = finish(&mut start(&worker, session, notice, grammar));
        assert!(
            events
                .iter()
                .any(|e| matches!(e, Event::Warnings(w) if w.0[0] == "bobr")),
            "{events:?}"
        );

        canceled(&worker, session, "select pg_sleep(60)", grammar);
        // the canceled statement aborted the transaction
        transaction(&worker, session, Transaction::Rollback, WAIT).expect("rollback");

        // the connection is cut in the middle of a change: the outcome is unknown
        let mut lost = start(
            &worker,
            session,
            "select pg_terminate_backend(pg_backend_pid())",
            grammar,
        );
        let (_, events) = finish(&mut lost);
        assert!(
            matches!(
                events.last(),
                Some(Event::Ended {
                    end: End::Unknown,
                    ..
                })
            ),
            "{events:?}"
        );
        let failed = transaction(&worker, session, Transaction::Commit, WAIT);
        assert!(failed.is_err(), "nothing is committed on a lost connection");
    }
}
