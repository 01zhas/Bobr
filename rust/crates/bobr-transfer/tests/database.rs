//! The import against a recorded connection, and against PostgreSQL through the real worker when
//! `jdbc-worker/test.sh` runs it with `BOBR_JDBC_PG_URL`.

use std::collections::VecDeque;
use std::time::Duration;

use bobr_data::Value;
use bobr_jdbc::execution::{Event, Transaction};
use bobr_jdbc::protocol::{Hidden, Message};
use bobr_jdbc::script::Connection;
use bobr_jdbc::supervisor::{Launch, Session, Supervisor};
use bobr_sql::analysis::Grammar;
use bobr_sql::script::{Failure, Outcome};
use bobr_transfer::csv::{CsvExport, CsvReader, ExportOptions, ImportOptions};
use bobr_transfer::database::{
    Column, Copied, Duplicates, End, Fault, Imported, OnError, Plan, Settings, Target, import,
};
use bobr_transfer::formats::{Context, Kind, create};
use bobr_transfer::{Column as Named, Format};

/// Answers in turn; a statement without an answer writes as many rows as it has.
#[derive(Default)]
struct Recorded {
    log: Vec<String>,
    answers: VecDeque<(&'static str, Outcome)>,
    commit: Option<Fault>,
}

impl Target for Recorded {
    fn execute(&mut self, sql: &str, _: &dyn Fn() -> bool) -> Outcome {
        self.log.push(sql.to_owned());
        if let Some((_, answer)) = self.answers.pop_front_if(|a| sql.contains(a.0)) {
            return answer;
        }
        let rows = sql.matches('(').count().saturating_sub(1);
        Outcome::Completed {
            updated: Some(rows as u64),
        }
    }

    fn transaction(&mut self, action: Transaction) -> Result<(), Fault> {
        self.log.push(format!("{action:?}"));
        match (action, self.commit.take()) {
            (Transaction::Commit, Some(fault)) => Err(fault),
            (_, fault) => {
                self.commit = fault;
                Ok(())
            }
        }
    }
}

fn column(name: &str, type_name: &str, source: usize) -> Column {
    Column {
        name: name.into(),
        type_name: type_name.into(),
        source,
    }
}

fn plan() -> Plan {
    let columns = [column("n", "int4", 0), column("s\"", "text", 1)];
    Plan::new(Some("p"), "t", &columns).unwrap()
}

fn read(csv: &str) -> CsvReader<&[u8]> {
    CsvReader::new(csv.as_bytes(), ImportOptions::default()).unwrap()
}

fn run(csv: &str, settings: &Settings, target: &mut Recorded) -> Imported {
    import(
        &mut read(csv),
        &plan(),
        settings,
        target,
        &|| false,
        &mut |_| {},
    )
}

fn failed(message: &str) -> Outcome {
    Outcome::Failed(Failure {
        message: message.into(),
        position: None,
    })
}

#[test]
fn batches_commits_and_literals() {
    let mut target = Recorded::default();
    let settings = Settings {
        batch_rows: 10,
        commit_rows: Some(2),
        ..Settings::default()
    };
    let report = run("n,s\n1,a'b\n,\"\"\n3,c\n", &settings, &mut target);
    assert_eq!((report.committed, report.end), (3, End::Done));
    let head = "INSERT INTO \"p\".\"t\" (\"n\", \"s\"\"\") VALUES ";
    assert_eq!(
        target.log,
        [
            "AutoCommit(false)".to_owned(),
            format!("{head}('1', 'a''b'), (NULL, '')"),
            "Commit".to_owned(),
            format!("{head}('3', 'c')"),
            "Commit".to_owned(),
            "AutoCommit(true)".to_owned(),
        ]
    );
}

#[test]
fn a_failure_takes_back_what_is_not_committed() {
    let mut target = Recorded {
        answers: [("'3'", failed("duplicate key"))].into(),
        ..Recorded::default()
    };
    let settings = Settings {
        batch_rows: 2,
        commit_rows: Some(2),
        ..Settings::default()
    };
    let report = run("n,s\n1,a\n2,b\n3,c\n4,d\n5,e\n", &settings, &mut target);
    assert_eq!(report.committed, 2);
    assert_eq!(
        report.end,
        End::Stopped {
            first_line: 4,
            last_line: 5,
            message: "duplicate key".into()
        }
    );
    assert_eq!(
        target.log[target.log.len() - 2..],
        ["Rollback", "AutoCommit(true)"]
    );
    // the failed statement is not sent again
    assert_eq!(target.log.iter().filter(|s| s.contains("'3'")).count(), 1);
}

#[test]
fn skipped_rows_are_counted_with_their_lines() {
    let mut target = Recorded {
        answers: [("'2'", failed("bad"))].into(),
        ..Recorded::default()
    };
    let settings = Settings {
        on_error: OnError::Skip,
        cells: Some(2),
        ..Settings::default()
    };
    let report = run("n,s\n1,a\n2,b\nshort\n4,d\n", &settings, &mut target);
    assert_eq!((report.committed, report.skipped), (2, 2));
    assert_eq!(report.errors[0], (3, "bad".to_owned()));
    assert_eq!(report.errors[1].0, 4);
    assert!(
        target
            .log
            .contains(&"ROLLBACK TO SAVEPOINT bobr_import".to_owned())
    );
}

#[test]
fn an_unknown_outcome_ends_the_import_with_nothing_more_sent() {
    let mut target = Recorded {
        answers: [("'2'", Outcome::Unknown("the worker stopped".into()))].into(),
        ..Recorded::default()
    };
    let settings = Settings {
        batch_rows: 1,
        ..Settings::default()
    };
    let report = run("n,s\n1,a\n2,b\n3,c\n", &settings, &mut target);
    assert_eq!(report.committed, 0);
    assert!(matches!(
        report.end,
        End::Unknown {
            first_line: 2,
            last_line: 3,
            ..
        }
    ));
    assert!(target.log.last().unwrap().contains("'2'"));

    let mut target = Recorded {
        commit: Some(Fault::Unknown("lost".into())),
        ..Recorded::default()
    };
    let report = run("n,s\n1,a\n", &Settings::default(), &mut target);
    assert!(
        matches!(report.end, End::Unknown { .. }),
        "{:?}",
        report.end
    );
    assert_eq!(target.log.last().unwrap(), "Commit");
}

#[test]
fn cancel_and_a_broken_file() {
    let mut target = Recorded::default();
    let report = import(
        &mut read("n,s\n1,a\n"),
        &plan(),
        &Settings::default(),
        &mut target,
        &|| true,
        &mut |_| {},
    );
    assert_eq!((report.committed, report.end), (0, End::Canceled));

    let skip = Settings {
        on_error: OnError::Skip,
        ..Settings::default()
    };
    let report = run("n,s\n1,a\n2,\"open\n", &skip, &mut Recorded::default());
    assert!(
        matches!(report.end, End::Stopped { .. }),
        "{:?}",
        report.end
    );
    assert_eq!(report.committed, 0);
}

#[test]
fn what_cannot_be_imported_stops_before_anything_is_sent() {
    assert!(Plan::new(None, "t", &[]).is_err());
    assert!(Plan::new(None, "t", &[column("a", "_text", 0)]).is_err());
    assert!(Plan::new(None, "t\0", &[column("a", "text", 0)]).is_err());
    let binary = Plan::new(None, "t", &[column("b", "bytea", 0)]).unwrap();
    let mut target = Recorded::default();
    let report = import(
        &mut read("b\nnot hex\n"),
        &binary,
        &Settings::default(),
        &mut target,
        &|| false,
        &mut |_| {},
    );
    assert!(
        matches!(report.end, End::Stopped { first_line: 2, .. }),
        "{:?}",
        report.end
    );
    assert!(target.log.iter().all(|sql| !sql.starts_with("INSERT")));
}

fn connect(worker: &Supervisor, url: String) -> Session {
    let properties = vec![(
        "user".to_owned(),
        std::env::var("BOBR_JDBC_PG_USER").unwrap_or_default(),
    )];
    let mut request = worker
        .open(|request| Message::Connect {
            request,
            driver: "org.postgresql.Driver".to_owned(),
            jars: vec![std::env::var("BOBR_JDBC_PG_JAR").expect("BOBR_JDBC_PG_JAR")],
            url: Hidden(url),
            properties: Hidden(properties),
            auto_commit: true,
        })
        .expect("connect");
    let reply = request
        .next_timeout(Duration::from_secs(60))
        .expect("a reply in time")
        .unwrap_or_else(|gone| panic!("{gone:?}"));
    request
        .session(&reply)
        .unwrap_or_else(|| panic!("{reply:?}"))
}

fn query(connection: &mut Connection<'_>, sql: &str) -> Vec<Vec<Value>> {
    let mut all = Vec::new();
    let outcome = connection.execute(sql, &|| false, &mut |event| {
        if let Event::Rows(rows) = event {
            all.extend(rows);
        }
    });
    assert!(
        matches!(outcome, Outcome::Completed { .. }),
        "{sql}: {outcome:?}"
    );
    all
}

#[test]
#[ignore = "needs Java and PostgreSQL"]
fn a_table_exported_to_csv_and_imported_is_the_same() {
    let Ok(url) = std::env::var("BOBR_JDBC_PG_URL") else {
        return;
    };
    let worker = Supervisor::new(Launch {
        java: "java".into(),
        classpath: std::env::var("BOBR_JDBC_WORKER_CLASSES")
            .expect("BOBR_JDBC_WORKER_CLASSES")
            .into(),
        options: vec!["-Xmx256m".to_owned()],
        start_timeout: Duration::from_secs(60),
    });
    let session = connect(&worker, url);
    let mut connection = Connection {
        worker: &worker,
        session,
        generation: 1,
        operation: 0,
        grammar: Grammar::PostgreSql,
        page_rows: 10_000,
    };
    let columns = [
        ("id", "int8"),
        ("amount", "numeric"),
        ("day", "date"),
        ("at", "timestamp"),
        ("instant", "timestamptz"),
        ("flag", "bool"),
        ("note", "text"),
        ("data", "bytea"),
    ];
    let declared: Vec<String> = columns.iter().map(|(n, t)| format!("{n} {t}")).collect();
    let declared = declared.join(", ");
    for sql in [
        format!("CREATE TEMP TABLE source ({declared}, PRIMARY KEY (id))"),
        format!("CREATE TEMP TABLE target ({declared}, PRIMARY KEY (id), made int4 DEFAULT 7)"),
        "INSERT INTO source VALUES \
         (1, 12345678901234567890.000000001, '2026-12-31', '2026-01-02 03:04:05.000006', \
          '2026-01-02 03:04:05+05', true, E'a,\"b\"\\nc \\\\ d''e', '\\x00ff'), \
         (2, -0.10, NULL, NULL, NULL, false, '', NULL), \
         (9223372036854775807, NULL, '0001-01-01', NULL, NULL, NULL, NULL, NULL)"
            .to_owned(),
    ] {
        query(&mut connection, &sql);
    }

    let rows = query(&mut connection, "SELECT * FROM source ORDER BY id");
    let names: Vec<Named> = columns
        .iter()
        .map(|(name, _)| Named {
            name: (*name).into(),
        })
        .collect();
    let mut format = CsvExport::new(ExportOptions {
        null_string: "NULL".into(),
        escape_formulas: false,
        ..ExportOptions::default()
    })
    .unwrap();
    let mut file = Vec::new();
    format.header(&names, &mut file).unwrap();
    for row in &rows {
        format.row(&names, row, &mut NoLobs, &mut file).unwrap();
    }

    let mapped: Vec<Column> = columns
        .iter()
        .enumerate()
        .map(|(source, (name, type_name))| column(name, type_name, source))
        .collect();
    let plan = Plan::new(None, "target", &mapped).unwrap();
    let options = ImportOptions {
        null_string: "NULL".into(),
        escape: String::new(),
        ..ImportOptions::default()
    };
    let mut reader = CsvReader::new(file.as_slice(), options.clone()).unwrap();
    let report = import(
        &mut reader,
        &plan,
        &Settings::default(),
        &mut connection,
        &|| false,
        &mut |_| {},
    );
    assert_eq!((report.committed, &report.end), (3, &End::Done));
    let same = format!(
        "SELECT count(*) FROM (SELECT {0} FROM source EXCEPT SELECT {0} FROM target) d",
        columns.map(|c| c.0).join(", ")
    );
    assert_eq!(query(&mut connection, &same), [[Value::Int(0)]]);
    let defaults = "SELECT count(*) FROM target WHERE made = 7";
    assert_eq!(query(&mut connection, defaults), [[Value::Int(3)]]);

    // the SQL export of the same rows gives them back
    query(
        &mut connection,
        "CREATE TEMP TABLE \"Copy of source\" (LIKE source)",
    );
    let context = Context {
        table: "Copy of source".into(),
        ..Context::default()
    };
    let mut format = create(Kind::Sql, &Default::default(), context).unwrap();
    let mut script = Vec::new();
    for row in &rows {
        format.row(&names, row, &mut NoLobs, &mut script).unwrap();
    }
    format.footer(&names, &mut script).unwrap();
    query(&mut connection, std::str::from_utf8(&script).unwrap());
    let copied = format!(
        "SELECT count(*) FROM (SELECT {0} FROM source EXCEPT SELECT {0} FROM \"Copy of source\") d",
        columns.map(|c| c.0).join(", ")
    );
    assert_eq!(query(&mut connection, &copied), [[Value::Int(0)]]);

    // arrays go out as literals PostgreSQL reads
    let arrays = "SELECT ARRAY['a\"b', 'c\\d', NULL, ''] AS t, ARRAY[[1,2],[3,4]] AS n";
    query(
        &mut connection,
        &format!("CREATE TEMP TABLE arrays AS {arrays}"),
    );
    query(
        &mut connection,
        "CREATE TEMP TABLE arrays_copy (LIKE arrays)",
    );
    let found = query(&mut connection, "SELECT * FROM arrays");
    let context = Context {
        table: "arrays_copy".into(),
        ..Context::default()
    };
    let mut format = create(Kind::Sql, &Default::default(), context).unwrap();
    let array_names = ["t", "n"].map(|name| Named { name: name.into() });
    let mut script = Vec::new();
    format
        .row(&array_names, &found[0], &mut NoLobs, &mut script)
        .unwrap();
    format.footer(&array_names, &mut script).unwrap();
    query(&mut connection, std::str::from_utf8(&script).unwrap());
    let same_arrays = "SELECT count(*) FROM arrays a JOIN arrays_copy b \
                       ON a.t IS NOT DISTINCT FROM b.t AND a.n = b.n";
    assert_eq!(query(&mut connection, same_arrays), [[Value::Int(1)]]);

    // a copy from one connection to another: empty bytes and arrays stay what they are
    let other = connect(&worker, std::env::var("BOBR_JDBC_PG_URL").unwrap());
    let mut target = Connection {
        worker: &worker,
        session: other,
        generation: 1,
        operation: 100,
        grammar: Grammar::PostgreSql,
        page_rows: 10_000,
    };
    query(
        &mut target,
        "CREATE TEMP TABLE copied (id int8 PRIMARY KEY, data bytea, list text[], at timestamptz, \
         amount numeric)",
    );
    let rows = query(
        &mut connection,
        "SELECT g::int8, ''::bytea, ARRAY['a\"b', NULL, ''], '2026-01-02 03:04:05+05'::timestamptz, \
         12345678901234567890.000000001 FROM generate_series(1, 250) g",
    );
    let columns: Vec<Column> = [
        ("id", "int8"),
        ("data", "bytea"),
        ("list", "_text"),
        ("at", "timestamptz"),
        ("amount", "numeric"),
    ]
    .iter()
    .enumerate()
    .map(|(source, (name, type_name))| column(name, type_name, source))
    .collect();
    let plan_copy = Plan::copy(None, "copied", &columns).unwrap();
    let copy = |target: &mut Connection<'_>, canceled: &dyn Fn() -> bool, every: Option<u64>| {
        let mut source = Rows(Some(rows.clone()));
        let settings = Settings {
            commit_rows: every,
            ..Settings::default()
        };
        import(
            &mut Copied::new(&mut source),
            &plan_copy,
            &settings,
            target,
            canceled,
            &mut |_| {},
        )
    };
    // canceled after the first commit: what it committed stays, and is counted
    let asked = std::cell::Cell::new(0);
    let report = copy(
        &mut target,
        &|| {
            asked.set(asked.get() + 1);
            asked.get() > 150
        },
        Some(100),
    );
    assert_eq!((report.committed, &report.end), (100, &End::Canceled));
    let count = "SELECT count(*) FROM copied";
    assert_eq!(query(&mut target, count), [[Value::Int(100)]]);
    // the keys of those rows are taken: the constraint stops the copy and nothing is added
    let report = copy(&mut target, &|| false, None);
    assert_eq!(report.committed, 0);
    assert!(
        matches!(report.end, End::Stopped { .. }),
        "{:?}",
        report.end
    );
    query(&mut target, "TRUNCATE copied");
    let report = copy(&mut target, &|| false, None);
    assert_eq!((report.committed, &report.end), (250, &End::Done));
    let same = "SELECT count(*) FROM copied WHERE data = ''::bytea \
                AND list IS NOT DISTINCT FROM ARRAY['a\"b', NULL, ''] \
                AND at = '2026-01-02 03:04:05+05' AND amount = 12345678901234567890.000000001";
    assert_eq!(query(&mut target, same), [[Value::Int(250)]]);

    // a table which the copy creates goes again when the rows do not go in
    let twice = vec![vec![Value::Int(1)], vec![Value::Int(1)]];
    let create = "CREATE TEMP TABLE made (id int8 PRIMARY KEY)".to_owned();
    let made = Plan::copy(None, "made", &[column("id", "int8", 0)])
        .unwrap()
        .creating(create);
    let report = import(
        &mut Copied::new(&mut Rows(Some(twice))),
        &made,
        &Settings::default(),
        &mut target,
        &|| false,
        &mut |_| {},
    );
    assert!(
        matches!(report.end, End::Stopped { .. }),
        "{:?}",
        report.end
    );
    let absent = "SELECT to_regclass('pg_temp.made') IS NULL";
    assert_eq!(query(&mut target, absent), [[Value::Bool(true)]]);

    // with the keys taken: skipped rows are counted, updated ones changed, and truncate empties
    let load = |target: &mut Connection<'_>, plan: &Plan, rows: Vec<Vec<Value>>| {
        import(
            &mut Copied::new(&mut Rows(Some(rows))),
            plan,
            &Settings::default(),
            target,
            &|| false,
            &mut |_| {},
        )
    };
    query(
        &mut target,
        "CREATE TEMP TABLE keyed (id int8 PRIMARY KEY, note text)",
    );
    query(
        &mut target,
        "INSERT INTO keyed VALUES (1, 'old'), (9, 'old')",
    );
    let columns = [column("id", "int8", 0), column("note", "text", 1)];
    let plan_keyed = Plan::copy(None, "keyed", &columns).unwrap();
    let new = |id| vec![Value::Int(id), Value::Text("new".to_owned())];
    let two = vec![new(1), new(2)];
    let skip = plan_keyed
        .clone()
        .on_duplicate(Duplicates::Skip, &[])
        .unwrap();
    let report = load(&mut target, &skip, two.clone());
    assert_eq!((report.committed, report.skipped), (1, 1));
    let key = query(&mut target, &plan_keyed.key_query().unwrap());
    assert_eq!(key, [[Value::Text("id".to_owned())]]);
    let update = plan_keyed
        .clone()
        .on_duplicate(Duplicates::Update, &["id".to_owned()])
        .unwrap();
    assert_eq!(load(&mut target, &update, two.clone()).committed, 2);
    let notes = "SELECT string_agg(id || note, ',' ORDER BY id) FROM keyed";
    let text = |t: &str| [[Value::Text(t.to_owned())]];
    assert_eq!(query(&mut target, notes), text("1new,2new,9old"));
    let emptied = plan_keyed.clone().truncating();
    assert_eq!(load(&mut target, &emptied, two).committed, 2);
    assert_eq!(query(&mut target, notes), text("1new,2new"));
    // a failed load keeps the rows which the truncate would have removed
    let report = load(&mut target, &emptied, vec![new(5), new(5)]);
    assert!(
        matches!(report.end, End::Stopped { .. }),
        "{:?}",
        report.end
    );
    assert_eq!(query(&mut target, notes), text("1new,2new"));

    // the keys are taken now: nothing is added
    let mut reader = CsvReader::new(file.as_slice(), options).unwrap();
    let report = import(
        &mut reader,
        &plan,
        &Settings::default(),
        &mut connection,
        &|| false,
        &mut |_| {},
    );
    assert_eq!(report.committed, 0);
    assert!(
        matches!(report.end, End::Stopped { .. }),
        "{:?}",
        report.end
    );
    let count = query(&mut connection, "SELECT count(*) FROM target");
    assert_eq!(count, [[Value::Int(3)]]);
    worker.stop(Duration::from_secs(10));
}

/// The rows of a query which was read before.
struct Rows(Option<Vec<Vec<Value>>>);

impl bobr_data::LobSource for Rows {
    fn read(&mut self, _: u64, _: u64, _: &mut [u8]) -> Result<usize, bobr_core::Error> {
        Ok(0)
    }
}

impl bobr_transfer::Source for Rows {
    fn columns(&self) -> &[Named] {
        &[]
    }

    fn next_rows(&mut self) -> Result<Option<Vec<Vec<Value>>>, bobr_core::Error> {
        Ok(self.0.take())
    }
}

struct NoLobs;

impl bobr_data::LobSource for NoLobs {
    fn read(&mut self, _: u64, _: u64, _: &mut [u8]) -> Result<usize, bobr_core::Error> {
        Ok(0)
    }
}

#[test]
fn a_table_is_created_with_the_names_and_types_of_the_source() {
    let column = |name: &str, type_name: &str| (name.to_owned(), type_name.to_owned());
    let columns = [
        column("id", "bigserial"),
        column("a\"b", "_text"),
        column("mood", "\"other\".\"mood\""),
        column("odd", "x); drop table t; --"),
    ];
    assert_eq!(
        bobr_transfer::database::create_table(Some("s"), "t", &columns).unwrap(),
        "CREATE TABLE \"s\".\"t\" (\"id\" int8, \"a\"\"b\" _text, \
         \"mood\" \"other\".\"mood\", \"odd\" \"x); drop table t; --\")"
    );
    assert!(bobr_transfer::database::create_table(None, "t", &[]).is_err());
}
