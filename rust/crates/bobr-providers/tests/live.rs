//! The generic provider with the real worker and real drivers. Needs Java, so it runs only
//! through `jdbc-worker/test.sh`. With `BOBR_JDBC_PG_URL` it checks PostgreSQL too.

use std::sync::Arc;
use std::time::Duration;

use bobr_catalog::{Answer, ConnectionId, Key, Object, ObjectKind, Request, Segment};
use bobr_jdbc::protocol::{Hidden, Message};
use bobr_jdbc::supervisor::{Gone, Launch, Request as Pending, Session, Supervisor};
use bobr_providers::{Connection, Driver, DriverRegistry, Password, Settings, generic};

const TIMEOUT: Duration = Duration::from_secs(60);

fn env(name: &str) -> String {
    std::env::var(name).expect(name)
}

fn supervisor() -> Supervisor {
    Supervisor::new(Launch {
        java: "java".into(),
        classpath: env("BOBR_JDBC_WORKER_CLASSES").into(),
        options: vec!["-Xmx256m".to_owned()],
        start_timeout: TIMEOUT,
    })
}

/// A driver that the user declares, as for any database without a provider of its own.
fn sqlite() -> Driver {
    Driver {
        id: "sqlite-test".to_owned(),
        provider: generic::ID.to_owned(),
        label: "SQLite".to_owned(),
        class: "org.sqlite.JDBC".to_owned(),
        url_template: "jdbc:sqlite:{file}".to_owned(),
        default_port: None,
        default_database: None,
        default_user: None,
        dialect: None,
        properties: Vec::new(),
        artifacts: Vec::new(),
    }
}

/// The next reply which is not a notice of the driver.
fn next(request: &mut Pending) -> Result<Message, Gone> {
    loop {
        match request.next_timeout(TIMEOUT).expect("a reply in time") {
            Ok(Message::Warnings { .. }) => {}
            reply => return reply,
        }
    }
}

fn open(worker: &Supervisor, connection: &Connection) -> Result<Session, String> {
    let mut request = worker
        .open(|request| connection.message(request, true))
        .map_err(|gone| format!("{gone:?}"))?;
    match next(&mut request) {
        Ok(reply) => request.session(&reply).ok_or(format!("{reply:?}")),
        Err(gone) => Err(format!("{gone:?}")),
    }
}

fn run(worker: &Supervisor, session: Session, sql: &str) {
    let mut request = worker
        .on(session, |request, session| Message::Execute {
            request,
            session,
            sql: Hidden(sql.to_owned()),
            max_rows: 1,
            max_bytes: 1 << 20,
            whole: false,
        })
        .expect("execute");
    let reply = next(&mut request);
    assert!(matches!(reply, Ok(Message::Done { .. })), "{reply:?}");
}

fn list(
    worker: &Supervisor,
    session: Session,
    path: &[(ObjectKind, &str)],
    kind: ObjectKind,
) -> Vec<Object> {
    let key = Key {
        connection: ConnectionId(1),
        access: Arc::from(""),
        path: path
            .iter()
            .map(|(kind, name)| Segment::new(*kind, *name))
            .collect(),
        request: Request::List(kind),
    };
    match generic::load(worker, session, &key, TIMEOUT) {
        Answer::Complete(objects) => objects,
        other => panic!("{other:?}"),
    }
}

fn names(objects: &[Object]) -> Vec<&str> {
    objects.iter().map(|o| &*o.name).collect()
}

/// Names without the tables of the database itself, which the client may hide by their type.
fn own(objects: &[Object]) -> Vec<&str> {
    objects
        .iter()
        .filter(|o| {
            !o.properties
                .contains(&("type".into(), "SYSTEM TABLE".into()))
        })
        .map(|o| &*o.name)
        .collect()
}

fn sqlite_connection(name: &str, jar: String) -> Connection {
    let file =
        std::env::temp_dir().join(format!("bobr-providers-{name}-{}.db", std::process::id()));
    let _ = std::fs::remove_file(&file);
    let settings = Settings {
        database: Some(file.display().to_string()),
        ..Settings::default()
    };
    sqlite()
        .connection(&settings, None, vec![jar])
        .expect("settings")
}

#[test]
#[ignore = "needs the worker and the SQLite driver"]
fn browses_a_database_without_schemas_and_again_after_the_worker_died() {
    let worker = supervisor();
    let connection = sqlite_connection("browse", env("BOBR_JDBC_SQLITE_JAR"));
    let session = open(&worker, &connection).expect("connected");
    run(&worker, session, "create table a_b(id integer, name text)");
    run(&worker, session, "create table axb(other integer)");
    run(&worker, session, "create view v as select id from a_b");

    assert!(list(&worker, session, &[], ObjectKind::Schema).is_empty());
    assert_eq!(
        own(&list(&worker, session, &[], ObjectKind::Table)),
        ["a_b", "axb"]
    );
    assert_eq!(names(&list(&worker, session, &[], ObjectKind::View)), ["v"]);
    let path = [(ObjectKind::Table, "a_b")];
    let columns = list(&worker, session, &path, ObjectKind::Column);
    assert_eq!(names(&columns), ["id", "name"]);
    assert!(
        columns[1]
            .properties
            .contains(&("type".into(), "TEXT".into())),
        "{columns:?}"
    );

    worker.kill();
    let old = Key {
        connection: ConnectionId(1),
        access: Arc::from(""),
        path: Vec::new(),
        request: Request::List(ObjectKind::Table),
    };
    let answer = generic::load(&worker, session, &old, TIMEOUT);
    assert!(matches!(answer, Answer::Failed(_)), "{answer:?}");
    let session = open(&worker, &connection).expect("connected again");
    assert_eq!(
        own(&list(&worker, session, &[], ObjectKind::Table)),
        ["a_b", "axb"]
    );
}

#[test]
#[ignore = "needs the worker and both drivers"]
fn two_copies_of_one_driver_work_and_a_wrong_file_is_refused() {
    let worker = supervisor();
    let jar = env("BOBR_JDBC_SQLITE_JAR");
    let copy = std::env::temp_dir().join(format!("bobr-providers-copy-{}.jar", std::process::id()));
    std::fs::copy(&jar, &copy).expect("copy");
    open(&worker, &sqlite_connection("first", jar.clone())).expect("the driver");
    open(
        &worker,
        &sqlite_connection("second", copy.display().to_string()),
    )
    .expect("its copy");

    // The jar of another driver has no such class.
    let error = open(
        &worker,
        &sqlite_connection("wrong", env("BOBR_JDBC_PG_JAR")),
    )
    .expect_err("no such class");
    assert!(error.contains("ConnectFailed"), "{error}");
    let _ = std::fs::remove_file(copy);
}

#[test]
#[ignore = "needs the worker and a PostgreSQL server"]
fn browses_postgresql_and_lists_the_properties_of_its_driver() {
    let Ok(url) = std::env::var("BOBR_JDBC_PG_URL") else {
        return;
    };
    let registry = DriverRegistry::built_in();
    let driver = registry.get("postgres-jdbc").expect("built in");
    let settings = Settings {
        url: Some(url),
        user: Some(env("BOBR_JDBC_PG_USER")),
        ..Settings::default()
    };
    let password = Password("unused with trust".to_owned());
    let connection = driver
        .connection(&settings, Some(&password), vec![env("BOBR_JDBC_PG_JAR")])
        .expect("settings");
    let worker = supervisor();
    let session = open(&worker, &connection).expect("connected");
    for sql in [
        "drop schema if exists bobr_one cascade",
        "drop schema if exists bobr_two cascade",
        "create schema bobr_one",
        "create schema bobr_two",
        "create table bobr_one.same(id int primary key, tags text[])",
        "create table bobr_two.same(other numeric(10,2))",
        "create materialized view bobr_one.m as select 1 as one",
        "create sequence bobr_one.s",
    ] {
        run(&worker, session, sql);
    }

    let schemas = list(&worker, session, &[], ObjectKind::Schema);
    assert!(names(&schemas).contains(&"bobr_one"), "{schemas:?}");
    let one = [(ObjectKind::Schema, "bobr_one")];
    assert_eq!(
        names(&list(&worker, session, &one, ObjectKind::Table)),
        ["same"]
    );
    assert_eq!(
        names(&list(&worker, session, &one, ObjectKind::View)),
        ["m"]
    );
    let two = [
        (ObjectKind::Schema, "bobr_two"),
        (ObjectKind::Table, "same"),
    ];
    assert_eq!(
        names(&list(&worker, session, &two, ObjectKind::Column)),
        ["other"]
    );

    let mut request = worker
        .open(|request| connection.driver_info(request))
        .expect("driver info");
    let mut properties = Vec::new();
    loop {
        match request
            .next_timeout(TIMEOUT)
            .expect("in time")
            .expect("alive")
        {
            Message::Columns { .. } => {}
            Message::Page { rows, .. } => {
                properties.extend(rows.0.iter().filter_map(|row| generic::property(row)));
                break;
            }
            reply => panic!("{reply:?}"),
        }
    }
    assert!(
        properties.iter().any(|p| p.name == "sslmode"),
        "{properties:?}"
    );
    assert!(
        properties
            .iter()
            .any(|p| p.name == "password" && p.secret && p.value.is_none())
    );
    run(&worker, session, "drop schema bobr_one cascade");
    run(&worker, session, "drop schema bobr_two cascade");
}
