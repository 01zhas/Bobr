//! The script runner against temporary databases. Runs only through `jdbc-worker/test.sh`; with
//! `BOBR_JDBC_PG_URL` and `BOBR_JDBC_PG_USER` it runs on PostgreSQL too.

use std::time::{Duration, Instant};

use bobr_data::Value;
use bobr_jdbc::execution::Event;
use bobr_jdbc::protocol::{Hidden, Message};
use bobr_jdbc::script::Connection;
use bobr_jdbc::supervisor::{Launch, Session, Supervisor};
use bobr_sql::analysis::Grammar;
use bobr_sql::script::{
    Host, Outcome, Report, Risk, Runner, Settings, Status, Stop, Target, Values, Variables,
};
use bobr_sql::{Dialect, Options, Splitter};

fn env(name: &str) -> String {
    std::env::var(name).expect(name)
}

struct Editor<'a> {
    connection: Connection<'a>,
    agree: bool,
    sent: usize,
    rows: Vec<Vec<Value>>,
}

impl Host for Editor<'_> {
    fn confirm(&mut self, _risks: &[Risk]) -> bool {
        self.agree
    }

    fn values(&mut self, names: &[&str]) -> Values {
        Values::Given(vec!["2".to_owned(); names.len()])
    }

    fn execute(&mut self, sql: &str) -> Outcome {
        self.sent += 1;
        let rows = &mut self.rows;
        self.connection.execute(sql, &|| false, &mut |event| {
            if let Event::Rows(next) = event {
                rows.extend(next);
            }
        })
    }

    fn echo(&mut self, _text: &str) {}
}

fn run(editor: &mut Editor, dialect: Dialect, text: &str) -> Report {
    let splitter = Splitter::new(dialect, Options::default());
    Runner {
        splitter: &splitter,
        dialect,
        settings: Settings::default(),
    }
    .run(text, &Target::Script, &mut Variables::default(), editor)
}

fn connect(worker: &Supervisor, driver: &str, jar: String, url: String, user: &str) -> Session {
    let mut request = worker
        .open(|request| Message::Connect {
            request,
            driver: driver.to_owned(),
            jars: vec![jar],
            url: Hidden(url),
            properties: Hidden(vec![("user".to_owned(), user.to_owned())]),
            auto_commit: true,
        })
        .expect("connect");
    let reply = request
        .next_timeout(Duration::from_secs(60))
        .expect("a reply in time")
        .expect("connected");
    request.session(&reply).expect("a session")
}

/// Consent, parameters, an error with its place and the statements which must not be sent.
fn scenario(worker: &Supervisor, session: Session, dialect: Dialect) {
    let mut editor = Editor {
        connection: Connection {
            worker,
            session,
            generation: 1,
            operation: 0,
            grammar: Grammar::from(dialect),
            page_rows: 2,
        },
        agree: true,
        sent: 0,
        rows: Vec::new(),
    };
    let report = run(
        &mut editor,
        dialect,
        "drop table if exists bobr_script;\n\
         create table bobr_script (a int);\n\
         insert into bobr_script values (1), (:b), (3);",
    );
    assert_eq!(report.stopped, None, "{report:?}");

    let count = "select count(*) from bobr_script";
    for dangerous in [
        "delete from bobr_script",
        "update bobr_script set a = 0",
        "drop table bobr_script",
    ] {
        editor.agree = false;
        editor.sent = 0;
        let report = run(&mut editor, dialect, &format!("{count};\n{dangerous};"));
        assert_eq!(report.stopped, Some(Stop::Declined), "{dangerous}");
        assert_eq!(editor.sent, 0, "{dangerous}");
    }
    editor.rows.clear();
    run(&mut editor, dialect, count);
    assert_eq!(editor.rows.len(), 1);
    assert!(
        format!("{:?}", editor.rows[0][0]).contains('3'),
        "{:?}",
        editor.rows
    );

    // more rows than a page: the result is closed and the script goes on
    editor.rows.clear();
    let text = "with t as (select a from bobr_script) select * from t;\n\
                select missing from bobr_script;\n\
                select 1;";
    let report = run(&mut editor, dialect, text);
    assert_eq!(editor.rows.len(), 2);
    assert_eq!(report.stopped, Some(Stop::Error));
    assert_eq!(report.steps.len(), 2);
    let Status::Failed(failure) = &report.steps[1].status else {
        panic!("{report:?}");
    };
    if dialect == Dialect::PostgreSql {
        assert_eq!(failure.position, text.find("missing"), "{failure:?}");
    }

    editor.agree = true;
    let report = run(&mut editor, dialect, "drop table bobr_script;");
    assert_eq!(report.stopped, None, "{report:?}");
}

/// A cancel reaches the running statement; that nothing follows it is checked with the runner.
fn cancel_stops_the_script(worker: &Supervisor, session: Session) {
    let mut connection = Connection {
        worker,
        session,
        generation: 2,
        operation: 100,
        grammar: Grammar::PostgreSql,
        page_rows: 2,
    };
    let started = Instant::now();
    let asked = || started.elapsed() > Duration::from_millis(500);
    let outcome = connection.execute("select pg_sleep(60)", &asked, &mut |_| {});
    assert_eq!(outcome, Outcome::Canceled);
    assert!(started.elapsed() < Duration::from_secs(30));
}

#[test]
#[ignore = "needs Java and the drivers: jdbc-worker/test.sh"]
fn script_on_temporary_databases() {
    let worker = Supervisor::new(Launch {
        java: "java".into(),
        classpath: env("BOBR_JDBC_WORKER_CLASSES").into(),
        options: vec!["-Xmx256m".to_owned()],
        start_timeout: Duration::from_secs(60),
    });
    let file = std::env::temp_dir().join(format!("bobr-jdbc-script-{}.db", std::process::id()));
    let _ = std::fs::remove_file(&file);
    let session = connect(
        &worker,
        "org.sqlite.JDBC",
        env("BOBR_JDBC_SQLITE_JAR"),
        format!("jdbc:sqlite:{}", file.display()),
        "",
    );
    scenario(&worker, session, Dialect::Sqlite);
    let _ = std::fs::remove_file(&file);

    if let Ok(url) = std::env::var("BOBR_JDBC_PG_URL") {
        let session = connect(
            &worker,
            "org.postgresql.Driver",
            env("BOBR_JDBC_PG_JAR"),
            url,
            &env("BOBR_JDBC_PG_USER"),
        );
        scenario(&worker, session, Dialect::PostgreSql);
        cancel_stops_the_script(&worker, session);
    }
}
