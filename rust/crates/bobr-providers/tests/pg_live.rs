//! The PostgreSQL provider with the real worker, driver and server. Runs through
//! `jdbc-worker/test.sh` when `BOBR_JDBC_PG_URL` is set.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use bobr_catalog::{Answer, ConnectionId, Key, Object, ObjectKind, Request, Segment};
use bobr_data::Value;
use bobr_jdbc::protocol::{Hidden, Message};
use bobr_jdbc::supervisor::{Launch, Session, Supervisor};
use bobr_providers::{DriverRegistry, pg};
use bobr_sql::{Dialect, Options, Splitter};

const TIMEOUT: Duration = Duration::from_secs(60);

fn env(name: &str) -> String {
    std::env::var(name).expect(name)
}

/// The rows of a statement, or the failure as text.
fn query(worker: &Supervisor, session: Session, sql: &str) -> Result<Vec<Vec<Value>>, String> {
    let mut request = worker
        .on(session, |request, session| Message::Execute {
            request,
            session,
            sql: Hidden(sql.to_owned()),
            max_rows: 1000,
            max_bytes: 1 << 20,
        })
        .expect("execute");
    loop {
        match request.next_timeout(TIMEOUT).expect("a reply in time") {
            Ok(Message::Columns { .. } | Message::Warnings { .. }) => {}
            Ok(Message::Page { rows, .. }) => return Ok(rows.0),
            Ok(Message::Done { .. }) => return Ok(Vec::new()),
            reply => return Err(format!("{reply:?}")),
        }
    }
}

fn run(worker: &Supervisor, session: Session, sql: &str) {
    query(worker, session, sql).expect(sql);
}

fn connect(worker: &Supervisor, values: &[(&str, &str)]) -> Result<Session, String> {
    let values: BTreeMap<String, String> = values
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect();
    let (settings, password) = pg::settings(&values).expect("form");
    let registry = DriverRegistry::built_in();
    let driver = registry.get("postgres-jdbc").expect("built in");
    assert_eq!(driver.provider, pg::ID);
    let connection = driver
        .connection(&settings, password.as_ref(), vec![env("BOBR_JDBC_PG_JAR")])
        .expect("settings");
    let mut request = worker
        .open(|request| connection.message(request, true))
        .map_err(|gone| format!("{gone:?}"))?;
    loop {
        match request.next_timeout(TIMEOUT).expect("a reply in time") {
            Ok(Message::Warnings { .. }) => {}
            Ok(reply) => return request.session(&reply).ok_or(format!("{reply:?}")),
            Err(gone) => return Err(format!("{gone:?}")),
        }
    }
}

fn load(
    worker: &Supervisor,
    session: Session,
    path: &[(ObjectKind, &str)],
    request: Request,
) -> Vec<Object> {
    let key = Key {
        connection: ConnectionId(1),
        access: Arc::from(""),
        path: path
            .iter()
            .map(|(kind, name)| Segment::new(*kind, *name))
            .collect(),
        request,
    };
    match pg::load(worker, session, &key, TIMEOUT) {
        Answer::Complete(objects) => objects,
        other => panic!("{key:?}: {other:?}"),
    }
}

fn names(objects: &[Object]) -> Vec<&str> {
    objects.iter().map(|o| &*o.name).collect()
}

fn property<'a>(object: &'a Object, name: &str) -> &'a str {
    object
        .properties
        .iter()
        .find(|(key, _)| &**key == name)
        .map_or("", |(_, value)| value)
}

/// A function whose body holds statements, a quoted delimiter and a nested dollar quote.
const SCRIPT: &str = "
create schema bobr_pg_a;
create schema bobr_pg_b;
create type bobr_pg_a.mood as enum ('sad', 'o''k', 'happy');
create domain bobr_pg_a.positive as int check (value > 0);
create type bobr_pg_a.pair as (x int, y text);
create sequence bobr_pg_a.numbers start 5 increment 2;
create table bobr_pg_a.\"Same\" (
    id int generated always as identity primary key,
    mood bobr_pg_a.mood default 'happy',
    tags text[],
    code text unique
);
comment on table bobr_pg_a.\"Same\" is 'first';
create table bobr_pg_b.\"Same\" (other numeric(10,2) not null check (other > 0));
create index by_mood on bobr_pg_a.\"Same\" (mood);
create view bobr_pg_a.v as select id from bobr_pg_a.\"Same\";
create materialized view bobr_pg_a.m as select 1 as one;
create table bobr_pg_a.parted (day date) partition by range (day);
create table bobr_pg_a.parted_2026 partition of bobr_pg_a.parted
    for values from ('2026-01-01') to ('2027-01-01');
create function bobr_pg_a.f(n int) returns text as $f$
begin
    -- ; in a comment
    return $q$;$q$ || ';' || n;
end;
$f$ language plpgsql;
create function bobr_pg_a.f(n text) returns text language sql as $$ select n; $$;
create function bobr_pg_a.touch() returns trigger language plpgsql as $$ begin return new; end $$;
create trigger touched before insert on bobr_pg_a.\"Same\"
    for each row execute function bobr_pg_a.touch();
";

#[test]
#[ignore = "needs the worker and a PostgreSQL server"]
fn browses_explains_and_reads_arrays_of_postgresql() {
    let Ok(url) = std::env::var("BOBR_JDBC_PG_URL") else {
        return;
    };
    // jdbc:postgresql://host:port/database
    let (host, rest) = url
        .strip_prefix("jdbc:postgresql://")
        .and_then(|rest| rest.split_once(':'))
        .expect("an address with a port");
    let (port, database) = rest.split_once('/').expect("a database");
    let user = env("BOBR_JDBC_PG_USER");
    let form = |database| {
        [
            ("host", host),
            ("port", port),
            ("database", database),
            ("user", user.as_str()),
            ("sslmode", "disable"),
        ]
    };
    let worker = Supervisor::new(Launch {
        java: "java".into(),
        classpath: env("BOBR_JDBC_WORKER_CLASSES").into(),
        options: vec!["-Xmx256m".to_owned()],
        start_timeout: TIMEOUT,
    });
    assert!(connect(&worker, &form("bobr_no_such_database")).is_err());
    let session = connect(&worker, &form(database)).expect("connected");

    for schema in ["bobr_pg_a", "bobr_pg_b"] {
        run(
            &worker,
            session,
            &format!("drop schema if exists {schema} cascade"),
        );
    }
    let script = Splitter::new(
        Dialect::PostgreSql,
        Options {
            blank_lines: false,
            ..Options::default()
        },
    )
    .split(SCRIPT);
    assert_eq!(script.len(), 18);
    for statement in &script {
        run(&worker, session, &statement.text);
    }

    use ObjectKind::*;
    let list =
        |path: &[(ObjectKind, &str)], kind| load(&worker, session, path, Request::List(kind));
    let schemas = list(&[], Schema);
    for name in ["bobr_pg_a", "bobr_pg_b", "public", "pg_catalog"] {
        assert!(names(&schemas).contains(&name), "{schemas:?}");
    }
    let a = [(Schema, "bobr_pg_a")];
    let b = [(Schema, "bobr_pg_b")];
    let same_a = [(Schema, "bobr_pg_a"), (Table, "Same")];
    let same_b = [(Schema, "bobr_pg_b"), (Table, "Same")];
    let parted = [(Schema, "bobr_pg_a"), (Table, "parted")];
    assert_eq!(names(&list(&a, Table)), ["Same", "parted"]);
    assert_eq!(names(&list(&b, Table)), ["Same"]);
    assert_eq!(property(&list(&a, Table)[0], "comment"), "first");

    let columns = list(&same_a, Column);
    assert_eq!(names(&columns), ["id", "mood", "tags", "code"]);
    assert_eq!(property(&columns[0], "identity"), "ALWAYS");
    assert_eq!(property(&columns[1], "type"), "bobr_pg_a.mood");
    assert_eq!(property(&columns[2], "type"), "text[]");
    let columns = list(&same_b, Column);
    assert_eq!(names(&columns), ["other"]);
    assert_eq!(property(&columns[0], "type"), "numeric(10,2)");
    assert_eq!(property(&columns[0], "nullable"), "NO");

    let keys = list(&same_a, Key);
    assert_eq!(names(&keys), ["Same_code_key", "Same_pkey"]);
    assert_eq!(property(&keys[1], "definition"), "PRIMARY KEY (id)");
    assert_eq!(property(&list(&same_b, Key)[0], "type"), "CHECK");
    assert!(names(&list(&same_a, Index)).contains(&"by_mood"));
    assert_eq!(names(&list(&parted, Partition)), ["parted_2026"]);
    assert_eq!(names(&list(&same_a, Trigger)), ["touched"]);

    let views = list(&a, View);
    assert_eq!(names(&views), ["m", "v"]);
    assert_eq!(property(&views[0], "definition"), "");
    let view = load(&worker, session, &a, Request::Named(View, "v".into()));
    assert!(property(&view[0], "definition").contains("FROM bobr_pg_a.\"Same\""));

    let functions = load(&worker, session, &a, Request::Named(Procedure, "f".into()));
    assert_eq!(functions.len(), 2);
    assert_eq!(property(&functions[0], "signature"), "n integer");
    assert!(property(&functions[0], "definition").contains("$q$;$q$"));
    assert!(names(&list(&a, Procedure)).contains(&"touch"));
    assert_eq!(
        query(&worker, session, "select bobr_pg_a.f(1)").expect("call")[0],
        [Value::Text(";;1".to_owned())]
    );

    let sequence = load(
        &worker,
        session,
        &a,
        Request::Named(Sequence, "numbers".into()),
    );
    assert_eq!(property(&sequence[0], "start"), "5");
    assert_eq!(property(&sequence[0], "increment"), "2");
    let types = list(&a, DataType);
    assert_eq!(names(&types), ["mood", "pair", "positive"]);
    assert_eq!(property(&types[0], "values"), "[\"sad\",\"o'k\",\"happy\"]");
    assert_eq!(property(&types[1], "attributes"), "x integer, y text");
    assert_eq!(property(&types[2], "base"), "integer");
    assert!(load(&worker, session, &a, Request::Named(Table, "none".into())).is_empty());

    let rows = query(
        &worker,
        session,
        "select array[1, null, 3], array['a', null, 'NULL'], \
         array['sad', null]::bobr_pg_a.mood[], array[[1, 2], [3, null]]",
    )
    .expect("arrays");
    let text = |s: &str| Value::Text(s.to_owned());
    assert_eq!(
        rows[0],
        [
            Value::Array(vec![Value::Int(1), Value::Null, Value::Int(3)]),
            Value::Array(vec![text("a"), Value::Null, text("NULL")]),
            Value::Array(vec![text("sad"), Value::Null]),
            Value::Array(vec![
                Value::Array(vec![Value::Int(1), Value::Int(2)]),
                Value::Array(vec![Value::Int(3), Value::Null]),
            ]),
        ]
    );

    pg::set_search_path(&worker, session, &["bobr_pg_b", "public"], TIMEOUT).expect("set");
    assert_eq!(
        pg::search_path(&worker, session, TIMEOUT).expect("read"),
        ["bobr_pg_b", "public"]
    );
    let rows = query(&worker, session, "select count(other) from \"Same\"").expect("unqualified");
    assert_eq!(rows[0], [Value::Int(0)]);

    let explain = |sql, analyze, auto_commit| {
        pg::explain(&worker, session, sql, analyze, auto_commit, TIMEOUT)
    };
    let count =
        || query(&worker, session, "select count(*) from \"Same\"").expect("count")[0][0].clone();
    let insert = "insert into \"Same\" values (1);";
    let plan = explain(insert, false, true).expect("estimate");
    assert_eq!(plan.root.kind, "ModifyTable");
    let plan = explain(insert, true, true).expect("analyze");
    assert!(plan.summary.iter().any(|(key, _)| key == "Execution Time"));
    assert_eq!(count(), Value::Int(0));
    // A plan longer than a preview of a value still arrives whole.
    let long = format!(
        "select {}",
        vec!["(select count(*) from \"Same\")"; 300].join(", ")
    );
    assert_eq!(
        explain(&long, true, true)
            .expect("long")
            .root
            .children
            .len(),
        300
    );
    assert!(explain("select * from nowhere", false, true).is_err());
    assert!(explain("select 1; select 2", false, true).is_err());

    // Inside a transaction of the user only the analyzed statement is undone.
    let mut off = worker
        .on(session, |request, session| Message::AutoCommit {
            request,
            session,
            on: false,
        })
        .expect("autocommit");
    assert!(matches!(
        off.next_timeout(TIMEOUT),
        Some(Ok(Message::Done { .. }))
    ));
    run(&worker, session, insert);
    explain(insert, true, false).expect("analyze in a transaction");
    assert!(explain("select 1/0", true, false).is_err());
    assert_eq!(count(), Value::Int(1));
    run(&worker, session, "rollback");
    assert_eq!(count(), Value::Int(0));

    for schema in ["bobr_pg_a", "bobr_pg_b"] {
        run(&worker, session, &format!("drop schema {schema} cascade"));
    }
}
