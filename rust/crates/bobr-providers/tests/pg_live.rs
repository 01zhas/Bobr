//! The PostgreSQL provider with the real worker, driver and server. Runs through
//! `jdbc-worker/test.sh` when `BOBR_JDBC_PG_URL` is set.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use bobr_catalog::{Answer, ConnectionId, Key, Object, ObjectKind, Request, Segment};
use bobr_data::Value;
use bobr_jdbc::protocol::{Hidden, Message};
use bobr_jdbc::supervisor::{Launch, Session, Supervisor};
use bobr_providers::pg::search::{self, DataQuery, Match, ObjectQuery};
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
            whole: false,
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

/// Objects with everything their DDL has to repeat.
const DDL_SCRIPT: &str = r#"
create schema bobr_ddl;
create table bobr_ddl."Parent" (id serial primary key, note text default 'a;b' not null);
create table bobr_ddl.child (
    n int generated by default as identity (start with 10),
    parent int references bobr_ddl."Parent",
    name text collate "C" unique,
    double int generated always as (n * 2) stored,
    check (n > 0)
) with (fillfactor=70);
create table bobr_ddl.sub (extra int) inherits (bobr_ddl.child);
create table bobr_ddl.parted (day date, v int) partition by range (day);
create table bobr_ddl.parted_one partition of bobr_ddl.parted
    for values from ('2026-01-01') to ('2027-01-01');
comment on table bobr_ddl.child is 'it''s';
comment on column bobr_ddl.child.name is 'who';
create index partial on bobr_ddl.child (parent) where parent > 1;
comment on index bobr_ddl.partial is 'some';
create view bobr_ddl.v with (security_barrier=true) as select n from bobr_ddl.child;
create materialized view bobr_ddl.m as select 1 as one with no data;
create index on bobr_ddl.m (one);
create function bobr_ddl.f(n int default 1) returns int language sql as $$ select n $$;
create function bobr_ddl.f(n text) returns text language plpgsql as $f$ begin return n || ';'; end $f$;
comment on function bobr_ddl.f(int) is 'one';
create function bobr_ddl.touch() returns trigger language plpgsql as $$ begin return new; end $$;
create trigger touched before update on bobr_ddl.child
    for each row execute function bobr_ddl.touch();
grant usage on schema bobr_ddl to bobr_reader;
grant select, insert on bobr_ddl.child to bobr_reader with grant option;
grant update (name) on bobr_ddl.child to public;
grant select on bobr_ddl.v to public;
revoke all on function bobr_ddl.f(int) from public;
grant execute on function bobr_ddl.f(int) to bobr_reader;
create sequence bobr_ddl.counter as int increment 2 minvalue 0 start 4 cycle;
comment on sequence bobr_ddl.counter is 'counts';
grant usage on sequence bobr_ddl.counter to bobr_reader;
create type bobr_ddl.mood as enum ('sad', 'o''k', 'a\\b');
create type bobr_ddl.pair as (x int, y text collate "C");
create type bobr_ddl.span as range (subtype = numeric);
create domain bobr_ddl.positive as int default 1 not null constraint above check (value > 0);
comment on domain bobr_ddl.positive is 'more than none';
grant usage on type bobr_ddl.mood to bobr_reader;
comment on schema bobr_ddl is 'for DDL';
alter table bobr_ddl.child enable row level security;
alter table bobr_ddl.child force row level security;
create policy mine on bobr_ddl.child for select to bobr_reader using (n > 0);
create policy writes on bobr_ddl.child as restrictive for insert with check (name <> '');
create rule keep as on delete to bobr_ddl.child do instead nothing;
alter table bobr_ddl."Parent" replica identity full;
create statistics bobr_ddl.together on n, parent from bobr_ddl.child;
create aggregate bobr_ddl.total (int) (sfunc = int4pl, stype = int, initcond = '0', parallel = safe);
comment on aggregate bobr_ddl.total(int) is 'sum';
create aggregate bobr_ddl.last (int) (sfunc = int4larger, stype = int, parallel = safe);
create foreign table bobr_ddl.far (n int options (column_name 'it''s') not null)
    server bobr_ddl_server options (table_name 't');
grant select on bobr_ddl.far to bobr_reader
"#;

fn split(script: &str) -> Vec<String> {
    let options = Options {
        blank_lines: false,
        ..Options::default()
    };
    Splitter::new(Dialect::PostgreSql, options)
        .split(script)
        .into_iter()
        .map(|element| element.text)
        .collect()
}

#[test]
#[ignore = "needs the worker and a PostgreSQL server"]
fn roles_rights_and_ddl_of_postgresql() {
    let Ok(url) = std::env::var("BOBR_JDBC_PG_URL") else {
        return;
    };
    let (host, rest) = url
        .strip_prefix("jdbc:postgresql://")
        .and_then(|rest| rest.split_once(':'))
        .expect("an address with a port");
    let (port, database) = rest.split_once('/').expect("a database");
    let user = env("BOBR_JDBC_PG_USER");
    let worker = Supervisor::new(Launch {
        java: "java".into(),
        classpath: env("BOBR_JDBC_WORKER_CLASSES").into(),
        options: vec!["-Xmx256m".to_owned()],
        start_timeout: TIMEOUT,
    });
    let session = connect(
        &worker,
        &[
            ("host", host),
            ("port", port),
            ("database", database),
            ("user", &user),
        ],
    )
    .expect("connected");
    run(&worker, session, "drop schema if exists bobr_ddl cascade");
    run(&worker, session, "drop role if exists bobr_reader");
    run(&worker, session, "drop role if exists bobr_group");
    run(&worker, session, "create role bobr_group");
    run(
        &worker,
        session,
        "create role bobr_reader login connection limit 3 in role bobr_group",
    );
    let build = |session| {
        for statement in split(DDL_SCRIPT) {
            run(&worker, session, &statement);
        }
    };
    for statement in [
        "drop foreign data wrapper if exists bobr_ddl_wrapper cascade",
        "create foreign data wrapper bobr_ddl_wrapper",
        "create server bobr_ddl_server foreign data wrapper bobr_ddl_wrapper",
    ] {
        run(&worker, session, statement);
    }
    build(session);

    use ObjectKind::*;
    let list =
        |path: &[(ObjectKind, &str)], kind| load(&worker, session, path, Request::List(kind));
    let databases = list(&[], Database);
    let current = databases.iter().find(|d| property(d, "current") == "true");
    assert_eq!(&*current.expect("the current one").name, database);
    let roles = load(
        &worker,
        session,
        &[],
        Request::Named(Role, "bobr_reader".into()),
    );
    assert_eq!(property(&roles[0], "login"), "true");
    assert_eq!(property(&roles[0], "superuser"), "false");
    assert_eq!(property(&roles[0], "connection_limit"), "3");
    assert_eq!(property(&roles[0], "member_of"), "[\"bobr_group\"]");

    let child = [(Schema, "bobr_ddl"), (Table, "child")];
    let rights = list(&child, Privilege);
    let of = |objects: &[Object], grantee: &str| -> Vec<(String, String, String)> {
        objects
            .iter()
            .filter(|o| &*o.name == grantee)
            .map(|o| {
                (
                    property(o, "privilege").to_owned(),
                    property(o, "grantable").to_owned(),
                    property(o, "column").to_owned(),
                )
            })
            .collect()
    };
    let entry = |a: &str, b: &str, c: &str| (a.to_owned(), b.to_owned(), c.to_owned());
    assert_eq!(
        of(&rights, "bobr_reader"),
        [entry("INSERT", "true", ""), entry("SELECT", "true", "")]
    );
    assert_eq!(of(&rights, "PUBLIC"), [entry("UPDATE", "false", "name")]);
    let schema = list(&[(Schema, "bobr_ddl")], Privilege);
    assert_eq!(of(&schema, "bobr_reader"), [entry("USAGE", "false", "")]);
    let function = list(&[(Schema, "bobr_ddl"), (Procedure, "f")], Privilege);
    assert!(
        function
            .iter()
            .any(|o| &*o.name == "bobr_reader" && property(o, "signature") == "n integer")
    );
    let held = list(&[(Role, "bobr_reader")], Privilege);
    assert!(names(&held).contains(&"bobr_ddl.child"), "{held:?}");
    assert!(names(&held).contains(&"bobr_ddl.f(n integer)"), "{held:?}");

    let objects = [
        (Table, "Parent"),
        (Table, "child"),
        (Table, "sub"),
        (Table, "parted"),
        (Table, "parted_one"),
        (View, "v"),
        (View, "m"),
        (Procedure, "touch"),
        (Procedure, "f"),
        (Sequence, "counter"),
        (DataType, "mood"),
        (DataType, "pair"),
        (DataType, "span"),
        (DataType, "positive"),
        (Schema, "bobr_ddl"),
        (Procedure, "total"),
        (Table, "far"),
        (Procedure, "last"),
    ];
    let script =
        |kind, name| pg::ddl(&worker, session, kind, "bobr_ddl", name, TIMEOUT).expect("ddl");
    let before: Vec<String> = objects.iter().map(|(k, n)| script(*k, n)).collect();
    assert_eq!(
        pg::search_path(&worker, session, TIMEOUT).expect("path"),
        ["public"]
    );
    assert!(pg::ddl(&worker, session, Table, "bobr_ddl", "none", TIMEOUT).is_err());

    // Made again from their DDL, the objects have the same DDL.
    run(&worker, session, "drop schema bobr_ddl cascade");
    // In the order of their dependencies: the trigger of `child` needs `touch`.
    for at in [14, 9, 10, 11, 12, 13, 0, 7, 1, 8, 2, 3, 4, 5, 6, 15, 16, 17] {
        for statement in split(&before[at]) {
            run(&worker, session, &statement);
        }
    }
    let after: Vec<String> = objects.iter().map(|(k, n)| script(*k, n)).collect();
    assert_eq!(after, before);
    assert!(before[1].contains("GRANT INSERT, SELECT ON TABLE bobr_ddl.child TO bobr_reader"));
    for part in [
        "CREATE POLICY mine",
        "CREATE POLICY writes",
        "CREATE RULE keep",
    ] {
        assert!(before[1].contains(part), "{}", before[1]);
    }
    assert!(before[1].contains("CREATE STATISTICS bobr_ddl.together"));
    assert!(before[17].contains("PARALLEL = SAFE"), "{}", before[17]);

    // A source longer than a preview of a value is still whole.
    let long = "x".repeat(100_000);
    run(
        &worker,
        session,
        &format!("create view bobr_ddl.long as select '{long}'::text as x"),
    );
    assert!(script(View, "long").contains(&long));
    run(&worker, session, "drop schema bobr_ddl cascade");
    run(
        &worker,
        session,
        "drop foreign data wrapper bobr_ddl_wrapper cascade",
    );
    run(&worker, session, "drop role bobr_reader");
    run(&worker, session, "drop role bobr_group");
}

/// Objects of the database and of a table which the other tests do not make.
const OTHER_SCRIPT: &str = r#"
create schema bobr_other;
create table bobr_other.t (id int primary key, owner text);
create view bobr_other.v as select id from bobr_other.t;
alter table bobr_other.t enable row level security;
create policy mine on bobr_other.t for select using (owner = current_user);
create rule keep as on delete to bobr_other.t do instead nothing;
create foreign data wrapper bobr_wrapper;
create server bobr_server type 'kind' version '1' foreign data wrapper bobr_wrapper
    options (host 'example.invalid');
create user mapping for current_user server bobr_server
    options (user 'remote', password 'not-a-secret');
create user mapping for public server bobr_server;
create publication bobr_publication for table bobr_other.t;
create subscription bobr_subscription connection 'host=example.invalid password=not-a-secret'
    publication bobr_publication with (connect = false, slot_name = none);
create table bobr_other.child (id int, t int constraint to_t references bobr_other.t);
create aggregate bobr_other.total (int) (sfunc = int4pl, stype = int, initcond = '0');
create foreign table bobr_other.far (n int) server bobr_server options (table_name 'x');
create function bobr_other.seen() returns event_trigger language plpgsql as $$ begin end $$;
create event trigger bobr_seen on ddl_command_end execute function bobr_other.seen()
"#;

const OTHER_CLEANUP: &str = "
drop database if exists bobr_made;
drop role if exists bobr_made_role;
drop role if exists bobr_made_group;
drop event trigger if exists bobr_seen;
drop subscription if exists bobr_subscription;
drop publication if exists bobr_publication;
drop foreign data wrapper if exists bobr_wrapper cascade;
drop schema if exists bobr_other cascade";

#[test]
#[ignore = "needs the worker and a PostgreSQL server"]
fn lists_the_other_objects_of_postgresql() {
    let Ok(url) = std::env::var("BOBR_JDBC_PG_URL") else {
        return;
    };
    let (host, rest) = url
        .strip_prefix("jdbc:postgresql://")
        .and_then(|rest| rest.split_once(':'))
        .expect("an address with a port");
    let (port, database) = rest.split_once('/').expect("a database");
    let user = env("BOBR_JDBC_PG_USER");
    let worker = Supervisor::new(Launch {
        java: "java".into(),
        classpath: env("BOBR_JDBC_WORKER_CLASSES").into(),
        options: vec!["-Xmx256m".to_owned()],
        start_timeout: TIMEOUT,
    });
    let session = connect(
        &worker,
        &[
            ("host", host),
            ("port", port),
            ("database", database),
            ("user", &user),
        ],
    )
    .expect("connected");
    for statement in split(OTHER_CLEANUP).into_iter().chain(split(OTHER_SCRIPT)) {
        run(&worker, session, &statement);
    }

    use ObjectKind::*;
    let list =
        |path: &[(ObjectKind, &str)], kind| load(&worker, session, path, Request::List(kind));
    let one = |kind, name: &str| {
        let found = load(&worker, session, &[], Request::Named(kind, name.into()));
        assert_eq!(found.len(), 1, "{kind:?} {name}");
        found[0].clone()
    };
    // Each list is read by the server without an error, also the empty ones.
    for kind in [Tablespace, Extension, ServerSession, Lock] {
        list(&[], kind);
    }
    assert!(names(&list(&[], Tablespace)).contains(&"pg_default"));
    assert!(names(&list(&[], Extension)).contains(&"plpgsql"));
    assert!(!list(&[], ServerSession).is_empty());
    assert_eq!(
        property(&one(EventTrigger, "bobr_seen"), "event"),
        "ddl_command_end"
    );
    one(ForeignWrapper, "bobr_wrapper");
    let servers = list(&[(ForeignWrapper, "bobr_wrapper")], ForeignServer);
    assert_eq!(names(&servers), ["bobr_server"]);
    assert_eq!(property(&servers[0], "type"), "kind");
    let publication = one(Publication, "bobr_publication");
    assert_eq!(property(&publication, "tables"), "[\"bobr_other.t\"]");
    let subscription = one(Subscription, "bobr_subscription");
    assert!(!format!("{subscription:?}").contains("not-a-secret"));

    let t = [(Schema, "bobr_other"), (Table, "t")];
    let policies = list(&t, Policy);
    assert_eq!(names(&policies), ["mine"]);
    assert_eq!(property(&policies[0], "command"), "SELECT");
    assert_eq!(names(&list(&t, Rule)), ["keep"]);
    let needed = list(&t, Dependency);
    assert!(
        names(&needed)
            .iter()
            .any(|name| name.ends_with("bobr_other.v")),
        "{needed:?}"
    );
    let v = [(Schema, "bobr_other"), (View, "v")];
    assert!(list(&v, Rule).is_empty());
    assert!(list(&v, Dependency).is_empty());
    let pointing = list(&t, Reference);
    assert_eq!(names(&pointing), ["to_t"]);
    assert_eq!(property(&pointing[0], "table"), "child");

    let other = [(Schema, "bobr_other")];
    assert_eq!(names(&list(&other, Table)), ["child", "t"]);
    assert_eq!(names(&list(&other, ForeignTable)), ["far"]);
    assert_eq!(names(&list(&other, Aggregate)), ["total"]);
    assert_eq!(names(&list(&other, Procedure)), ["seen"]);
    let far = [(Schema, "bobr_other"), (ForeignTable, "far")];
    assert_eq!(names(&list(&far, Column)), ["n"]);

    // A path which starts with a database is read the same way on a session of that database.
    let inside = [(Database, database), (Schema, "bobr_other"), (Table, "t")];
    assert_eq!(list(&inside, Column), list(&t, Column));
    assert!(names(&list(&inside[..1], Schema)).contains(&"bobr_other"));

    let ddl = |kind, name: &str| {
        pg::ddl(&worker, session, kind, "", name, TIMEOUT)
            .unwrap_or_else(|error| panic!("{kind:?} {name}: {}", error.report()))
    };
    for statement in [
        "create role bobr_made_group",
        "create role bobr_made_role login createdb connection limit 3 password 'not-a-secret' \
         in role bobr_made_group",
        "alter role bobr_made_role set search_path to bobr_other, public",
        "alter role bobr_made_role set work_mem to '5MB'",
        "comment on role bobr_made_role is 'it''s made'",
        "create database bobr_made connection limit 4 template template0",
        "comment on database bobr_made is 'made'",
    ] {
        run(&worker, session, statement);
    }
    // Each script makes what it was read from again.
    let again = |kind, name: &str, drop: &str| {
        let script = ddl(kind, name);
        run(&worker, session, drop);
        for statement in split(&script) {
            run(&worker, session, &statement);
        }
        assert_eq!(ddl(kind, name), script);
        script
    };
    let role = again(Role, "bobr_made_role", "drop role bobr_made_role");
    assert!(
        role.contains("GRANT bobr_made_group TO bobr_made_role"),
        "{role}"
    );
    assert!(
        !role.contains("not-a-secret") && !role.contains("SCRAM"),
        "{role}"
    );
    let database_script = again(Database, "bobr_made", "drop database bobr_made");
    assert!(
        database_script.contains("CONNECTION LIMIT = 4"),
        "{database_script}"
    );
    again(EventTrigger, "bobr_seen", "drop event trigger bobr_seen");
    again(
        Publication,
        "bobr_publication",
        "drop publication bobr_publication",
    );
    let server = again(
        ForeignServer,
        "bobr_server",
        "drop server bobr_server cascade",
    );
    assert!(server.contains("OPTIONS (\"user\" 'remote')"), "{server}");
    assert!(server.contains("FOR PUBLIC SERVER"), "{server}");
    assert!(!server.contains("not-a-secret"), "{server}");
    let subscription = again(
        Subscription,
        "bobr_subscription",
        "drop subscription bobr_subscription",
    );
    assert!(!subscription.contains("not-a-secret"), "{subscription}");
    again(
        ForeignWrapper,
        "bobr_wrapper",
        "drop foreign data wrapper bobr_wrapper cascade",
    );
    assert!(ddl(Extension, "plpgsql").starts_with("CREATE EXTENSION IF NOT EXISTS plpgsql"));
    assert!(pg::ddl(&worker, session, Tablespace, "", "pg_default", TIMEOUT).is_err());

    for statement in split(OTHER_CLEANUP) {
        run(&worker, session, &statement);
    }
}

#[test]
#[ignore = "needs the worker and a PostgreSQL server"]
fn shows_who_waits_and_stops_only_the_named_session() {
    let Ok(url) = std::env::var("BOBR_JDBC_PG_URL") else {
        return;
    };
    let (host, rest) = url
        .strip_prefix("jdbc:postgresql://")
        .and_then(|rest| rest.split_once(':'))
        .expect("an address with a port");
    let (port, database) = rest.split_once('/').expect("a database");
    let user = env("BOBR_JDBC_PG_USER");
    let worker = Supervisor::new(Launch {
        java: "java".into(),
        classpath: env("BOBR_JDBC_WORKER_CLASSES").into(),
        options: vec!["-Xmx256m".to_owned()],
        start_timeout: TIMEOUT,
    });
    let open = || {
        connect(
            &worker,
            &[
                ("host", host),
                ("port", port),
                ("database", database),
                ("user", &user),
            ],
        )
        .expect("connected")
    };
    let (watcher, holder, waiter) = (open(), open(), open());
    run(&worker, holder, "set application_name = 'bobr_holder'");
    run(&worker, waiter, "set application_name = 'bobr_waiter'");
    run(&worker, holder, "drop table if exists bobr_locked");
    run(&worker, holder, "create table bobr_locked (id int)");
    run(&worker, holder, "begin");
    run(
        &worker,
        holder,
        "lock table bobr_locked in access exclusive mode",
    );

    let named = |name: &str| {
        pg::sessions(&worker, watcher, TIMEOUT)
            .expect("sessions")
            .into_iter()
            .find(|found| found.application == name)
    };
    std::thread::scope(|scope| {
        let waiting = scope.spawn(|| query(&worker, waiter, "select * from bobr_locked"));
        let blocked = (0..200)
            .find_map(|_| {
                std::thread::sleep(Duration::from_millis(50));
                named("bobr_waiter").filter(|found| !found.blocked_by.is_empty())
            })
            .expect("the waiter waits");
        let blocker = named("bobr_holder").expect("the holder");
        assert_eq!(blocked.blocked_by, blocker.pid);
        assert!(blocked.wait.starts_with("Lock"), "{blocked:?}");
        let locks = pg::locks(&worker, watcher, TIMEOUT).expect("locks");
        let wanted = locks
            .iter()
            .find(|lock| lock.pid == blocked.pid && !lock.granted)
            .expect("a waiting lock");
        assert_eq!(wanted.relation, "bobr_locked");

        // the same process number with another start is another session
        let other = pg::ServerSession {
            started: "2000-01-01 00:00:00+00".into(),
            ..blocked.clone()
        };
        assert!(pg::stop(&worker, watcher, pg::Stop::Cancel, &other, TIMEOUT).is_err());
        assert!(!waiting.is_finished());
        pg::stop(&worker, watcher, pg::Stop::Cancel, &blocked, TIMEOUT).expect("canceled");
        assert!(waiting.join().expect("joined").is_err());
        pg::stop(&worker, watcher, pg::Stop::Terminate, &blocker, TIMEOUT).expect("terminated");
    });
    assert!(
        (0..200).any(|_| {
            std::thread::sleep(Duration::from_millis(50));
            named("bobr_holder").is_none()
        }),
        "the holder is gone"
    );
    run(&worker, watcher, "drop table bobr_locked");
}

#[test]
#[ignore = "needs the worker, a PostgreSQL server and its client programs"]
fn backs_up_and_restores_into_a_new_database() {
    use std::sync::atomic::AtomicBool;

    use bobr_providers::Settings;
    use bobr_providers::pg::dump::{self, Format, Job, Server};

    let Ok(url) = std::env::var("BOBR_JDBC_PG_URL") else {
        return;
    };
    let (host, rest) = url
        .strip_prefix("jdbc:postgresql://")
        .and_then(|rest| rest.split_once(':'))
        .expect("an address with a port");
    let (port, database) = rest.split_once('/').expect("a database");
    let user = env("BOBR_JDBC_PG_USER");
    let worker = Supervisor::new(Launch {
        java: "java".into(),
        classpath: env("BOBR_JDBC_WORKER_CLASSES").into(),
        options: vec!["-Xmx256m".to_owned()],
        start_timeout: TIMEOUT,
    });
    let open = |database: &str| {
        connect(
            &worker,
            &[
                ("host", host),
                ("port", port),
                ("database", database),
                ("user", &user),
            ],
        )
        .expect("connected")
    };
    let main = open(database);
    let names = ["bobr_source", "bobr_custom", "bobr_plain"];
    for name in names {
        run(
            &worker,
            main,
            &format!("drop database if exists {name} with (force)"),
        );
        run(&worker, main, &format!("create database {name}"));
    }
    let source = open("bobr_source");
    run(
        &worker,
        source,
        "create table t (id int primary key, note text)",
    );
    run(
        &worker,
        source,
        "insert into t values (1, 'one'), (2, 'it''s')",
    );

    let settings = Settings {
        host: Some(host.to_owned()),
        port: Some(port.to_owned()),
        user: Some(user.clone()),
        ..Settings::default()
    };
    let server = Server::new(&settings, None).expect("a server");
    let folder = std::env::temp_dir().join(format!("bobr-dump-{}", std::process::id()));
    std::fs::create_dir_all(&folder).expect("a folder");
    let going = AtomicBool::new(false);
    let start = |job: &Job, needed, cancel: &AtomicBool| {
        dump::run(job, &server, needed, None, cancel, &mut |_| {})
    };
    let backup = |file: &str, format| Job::Backup {
        database: "bobr_source".into(),
        path: folder.join(file),
        format,
        schema_only: false,
        data_only: false,
        schemas: Vec::new(),
        tables: Vec::new(),
    };

    // neither an older program nor a canceled job leaves a file
    assert!(start(&backup("old", Format::Custom), 999, &going).is_err());
    assert!(
        start(
            &backup("canceled", Format::Custom),
            0,
            &AtomicBool::new(true)
        )
        .is_err()
    );
    assert!(!folder.join("old").exists() && !folder.join("canceled").exists());

    for (file, format, target) in [
        ("custom", Format::Custom, "bobr_custom"),
        ("plain.sql", Format::Plain, "bobr_plain"),
    ] {
        let job = backup(file, format);
        start(&job, 16, &going).expect("a backup");
        let error = start(&job, 16, &going).expect_err("nothing is written over");
        assert!(error.to_string().contains("exists"), "{error}");
        let restore = Job::Restore {
            database: target.into(),
            path: folder.join(file),
            clean: false,
        };
        start(&restore, 16, &going).expect("restored");
        let rows =
            query(&worker, open(target), "select id, note from t order by id").expect("rows");
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[1][1], Value::Text("it's".into()));
        // a second time fails as a whole and leaves the rows as they are
        assert!(start(&restore, 16, &going).is_err());
    }
    let again = Job::Restore {
        database: "bobr_custom".into(),
        path: folder.join("custom"),
        clean: true,
    };
    start(&again, 16, &going).expect("restored over");

    std::fs::remove_dir_all(&folder).ok();
    for name in names {
        run(&worker, main, &format!("drop database {name} with (force)"));
    }
}

#[test]
#[ignore = "needs the worker and a PostgreSQL server with pgAgent"]
fn makes_lists_and_deletes_a_job_of_pgagent() {
    use bobr_providers::pg::agent::{self, JobChange, NewJob, Property, Schedule};
    let Ok(url) = std::env::var("BOBR_JDBC_PG_URL") else {
        return;
    };
    let (host, rest) = url
        .strip_prefix("jdbc:postgresql://")
        .and_then(|rest| rest.split_once(':'))
        .expect("an address with a port");
    let (port, database) = rest.split_once('/').expect("a database");
    let user = env("BOBR_JDBC_PG_USER");
    let worker = Supervisor::new(Launch {
        java: "java".into(),
        classpath: env("BOBR_JDBC_WORKER_CLASSES").into(),
        options: vec!["-Xmx256m".to_owned()],
        start_timeout: TIMEOUT,
    });
    let session = connect(
        &worker,
        &[
            ("host", host),
            ("port", port),
            ("database", database),
            ("user", &user),
        ],
    )
    .expect("connected");
    // a server without the extension files cannot be checked
    if query(&worker, session, "create extension if not exists pgagent").is_err() {
        eprintln!("pgAgent is not on the server; nothing checked");
        return;
    }
    let change = |change: JobChange| agent::change(&worker, session, &change, TIMEOUT).unwrap();
    let list = || agent::jobs(&worker, session, TIMEOUT).unwrap();
    change(JobChange::Create(NewJob {
        name: "bobr's job".into(),
        database: database.into(),
        sql: "select 'a;b'".into(),
        when: Schedule::parse("03:30"),
        ..NewJob::default()
    }));
    change(JobChange::Create(NewJob {
        name: "by hand".into(),
        database: database.into(),
        sql: "select 1".into(),
        ..NewJob::default()
    }));
    let jobs = list();
    assert_eq!(jobs.len(), 2);
    let job = &jobs[0];
    assert_eq!((job.name.as_str(), job.enabled), ("bobr's job", true));
    assert!(job.schedules.ends_with("h=3 m=30"), "{}", job.schedules);
    assert!(job.steps.ends_with("select 'a;b'"), "{}", job.steps);
    assert!(!job.next_run.is_empty());
    assert!(jobs[1].schedules.is_empty());
    // a second step with its own time, and then without them again
    change(JobChange::Add(
        job.id,
        NewJob {
            name: "more".into(),
            database: database.into(),
            sql: "select 2".into(),
            when: Schedule::parse("04:00"),
            ..NewJob::default()
        },
    ));
    let grown = list().remove(0);
    assert!(grown.steps.contains("select 2"), "{}", grown.steps);
    assert!(grown.schedules.contains("h=4 m=0"), "{}", grown.schedules);
    // the step and its time are changed where they are
    change(JobChange::Edit(
        job.id,
        NewJob {
            name: "more".into(),
            database: String::new(),
            sql: "select 3".into(),
            when: Schedule::parse("05:15"),
            ..NewJob::default()
        },
    ));
    let edited = list().remove(0);
    assert!(edited.steps.contains("select 3"), "{}", edited.steps);
    assert!(
        edited.schedules.contains("h=5 m=15"),
        "{}",
        edited.schedules
    );
    let unknown = JobChange::Edit(
        job.id,
        NewJob {
            name: "nothing".into(),
            sql: "select 4".into(),
            ..NewJob::default()
        },
    );
    assert!(agent::change(&worker, session, &unknown, TIMEOUT).is_err());
    change(JobChange::Remove(job.id, "more".into()));
    // a batch of the shell, on the days of a cron line
    change(JobChange::Add(
        job.id,
        NewJob {
            name: "shell".into(),
            sql: "true".into(),
            batch: true,
            when: Schedule::parse("*/30 6 1,32 2 0,6"),
            ..NewJob::default()
        },
    ));
    let shell = list().remove(0);
    assert!(
        shell.steps.contains("shell (batch): true"),
        "{}",
        shell.steps
    );
    assert!(
        shell.schedules.contains("h=6 m=0,30 d=1,32 mon=2 w=0,6"),
        "{}",
        shell.schedules
    );
    // properties of the job and of a part of it
    let set = |part: &str, property, value: &str| {
        change(JobChange::Set(job.id, part.into(), property, value.into()))
    };
    set("", Property::Description, "nightly work");
    set("", Property::Agent, "host one");
    set("", Property::Class, "Data Export");
    set("shell", Property::OnError, "i");
    set("shell", Property::Enabled, "false");
    set("shell", Property::Start, "2030-01-01 00:00");
    set("shell", Property::End, "2031-01-01 00:00");
    set("shell", Property::End, "");
    set("shell", Property::Name, "script");
    let told = list().remove(0);
    assert_eq!(
        (
            told.description.as_str(),
            told.agent.as_str(),
            told.class.as_str()
        ),
        ("nightly work", "host one", "Data Export")
    );
    assert!(
        told.steps.contains("script (batch): true (off)"),
        "{}",
        told.steps
    );
    assert!(told.schedules.contains("w=0,6 (off)"), "{}", told.schedules);
    assert!(
        agent::change(
            &worker,
            session,
            &JobChange::Set(job.id, "nothing".into(), Property::Name, "x".into()),
            TIMEOUT
        )
        .is_err()
    );
    set("", Property::Agent, "");
    change(JobChange::Remove(job.id, "script".into()));
    let back = list().remove(0);
    assert_eq!(
        (back.steps, back.schedules),
        (job.steps.clone(), job.schedules.clone())
    );
    change(JobChange::Enable(job.id, false));
    assert!(!list()[0].enabled);
    change(JobChange::Enable(job.id, true));
    change(JobChange::RunNow(job.id));
    for job in jobs {
        change(JobChange::Delete(job.id));
    }
    assert!(list().is_empty());
    run(&worker, session, "drop extension pgagent cascade");
}

/// "CHECK" of a procedure: the server takes the generated statement.
#[test]
fn a_procedure_is_checked_with_plpgsql_check() {
    let Ok(url) = std::env::var("BOBR_JDBC_PG_URL") else {
        return;
    };
    let (address, database) = url
        .trim_start_matches("jdbc:postgresql://")
        .split_once('/')
        .expect("jdbc:postgresql://host:port/database");
    let (host, port) = address.split_once(':').expect("host:port");
    let user = env("BOBR_JDBC_PG_USER");
    let worker = Supervisor::new(Launch {
        java: "java".into(),
        classpath: env("BOBR_JDBC_WORKER_CLASSES").into(),
        options: vec!["-Xmx256m".to_owned()],
        start_timeout: TIMEOUT,
    });
    let session = connect(
        &worker,
        &[
            ("host", host),
            ("port", port),
            ("database", database),
            ("user", &user),
        ],
    )
    .expect("connected");
    if query(
        &worker,
        session,
        "create extension if not exists plpgsql_check",
    )
    .is_err()
    {
        eprintln!("plpgsql_check is not on the server; nothing checked");
        return;
    }
    run(
        &worker,
        session,
        "create or replace procedure public.bobr_checked(a integer) language plpgsql \
         as $$ begin perform missing_column; end $$",
    );
    let made = query(
        &worker,
        session,
        &bobr_providers::pg::generate::check_query("public", "bobr_checked"),
    )
    .expect("generated");
    let bobr_data::Value::Text(sql) = &made[0][0] else {
        panic!("{made:?}");
    };
    let found = query(&worker, session, sql).expect("checked");
    assert!(format!("{found:?}").contains("missing_column"), "{found:?}");
    run(
        &worker,
        session,
        "drop procedure public.bobr_checked(integer)",
    );
    run(&worker, session, "drop extension plpgsql_check");
}

/// "Generate SQL": what is read of tables, and that the server takes the statements.
#[test]
fn generated_statements_are_taken() {
    let Ok(url) = std::env::var("BOBR_JDBC_PG_URL") else {
        return;
    };
    let worker = Supervisor::new(Launch {
        java: "java".into(),
        classpath: env("BOBR_JDBC_WORKER_CLASSES").into(),
        options: vec!["-Xmx256m".to_owned()],
        start_timeout: TIMEOUT,
    });
    let (address, database) = url
        .trim_start_matches("jdbc:postgresql://")
        .split_once('/')
        .expect("jdbc:postgresql://host:port/database");
    let (host, port) = address.split_once(':').expect("host:port");
    let user = env("BOBR_JDBC_PG_USER");
    let session = connect(
        &worker,
        &[
            ("host", host),
            ("port", port),
            ("database", database),
            ("user", user.as_str()),
            ("sslmode", "disable"),
        ],
    )
    .expect("connected");
    for sql in [
        "drop schema if exists bobr_gen cascade",
        "create schema bobr_gen",
        "create type bobr_gen.mood as enum ('a', 'b')",
        "create domain bobr_gen.money2 as numeric(10, 2)",
        "create table bobr_gen.\"Clients\" (id int generated always as identity primary key, \
         code int not null unique, paid boolean, mood bobr_gen.mood, doc jsonb, raw bytea)",
        "create table bobr_gen.orders (a int, b int, total bobr_gen.money2 default 5, \
         client int references bobr_gen.\"Clients\", double int generated always as (a * 2) \
         stored, primary key (b, a))",
        "create table bobr_gen.loose (x int, y text)",
        "create procedure bobr_gen.go(in n int, inout \"Out\" int) language sql as 'select 1'",
        "create function bobr_gen.f(int, out r int) language sql as 'select 1'",
    ] {
        run(&worker, session, sql);
    }
    let wanted: Vec<(String, String)> = ["Clients", "orders", "loose", "gone"]
        .map(|t| ("bobr_gen".to_owned(), t.to_owned()))
        .to_vec();
    let rows = |sql: String| -> Vec<Vec<String>> {
        query(&worker, session, &sql)
            .expect(&sql)
            .into_iter()
            .map(|row| {
                row.iter()
                    .map(|v| v.text().unwrap_or_default().to_string())
                    .collect()
            })
            .collect()
    };
    let tables = pg::generate::read(&wanted, &rows(pg::generate::query(&wanted)));
    assert_eq!(tables.len(), 3);
    assert_eq!(tables[0].name, "bobr_gen.\"Clients\"");
    assert_eq!(tables[0].key, [0]);
    assert!(tables[0].columns[0].auto);
    assert_eq!(tables[1].key, [1, 0]);
    assert_eq!(tables[1].columns[2].default.as_deref(), Some("5"));
    assert_eq!(tables[1].columns[4].default, None);
    assert_eq!(tables[1].foreign_keys[0].table, tables[0].name);
    assert!(tables[2].key.is_empty());

    use bobr_sql::generate as sql;
    let join = sql::join(&tables[..2], true, |_| false);
    assert!(
        join.ends_with("ON o.client = C.id") || join.ends_with("ON o.client = c.id"),
        "{join}"
    );
    // What is written for a whole table is meant to be edited; these forms are complete
    for statement in [
        sql::select(&tables),
        join,
        sql::join(&tables[..2], false, |_| false),
    ] {
        for one in statement.split_inclusive(';') {
            run(&worker, session, &format!("explain {one}"));
        }
    }
    let calls = rows(pg::generate::call_query("bobr_gen", "go"));
    assert_eq!(calls[0][0], "CALL bobr_gen.go(:n, :Out);");
    let calls = rows(pg::generate::call_query("bobr_gen", "f"));
    assert_eq!(calls[0][0], "SELECT bobr_gen.f(:p1);");
    run(&worker, session, "drop schema bobr_gen cascade");
}

/// Needs a server with `plugin_debugger` preloaded; without it the test only says so.
#[test]
fn steps_through_a_function_and_stops_nobody_else() {
    use bobr_providers::pg::debug::{Debugger, State, Step};

    let Ok(url) = std::env::var("BOBR_JDBC_PG_URL") else {
        return;
    };
    let (address, database) = url
        .trim_start_matches("jdbc:postgresql://")
        .split_once('/')
        .expect("jdbc:postgresql://host:port/database");
    let (host, port) = address.split_once(':').expect("host:port");
    let user = env("BOBR_JDBC_PG_USER");
    let worker = Arc::new(Supervisor::new(Launch {
        java: "java".into(),
        classpath: env("BOBR_JDBC_WORKER_CLASSES").into(),
        options: vec!["-Xmx256m".to_owned()],
        start_timeout: TIMEOUT,
    }));
    let open = || {
        connect(
            &worker,
            &[
                ("host", host),
                ("port", port),
                ("database", database),
                ("user", user.as_str()),
                ("sslmode", "disable"),
            ],
        )
        .expect("connected")
    };
    let controller = open();
    let loaded = query(
        &worker,
        controller,
        "select current_setting('shared_preload_libraries') like '%plugin_debugger%'",
    )
    .expect("the setting");
    if loaded[0][0] != Value::Bool(true) {
        eprintln!("skipped: plugin_debugger is not preloaded");
        return;
    }
    run(
        &worker,
        controller,
        "create extension if not exists pldbgapi",
    );
    run(
        &worker,
        controller,
        "create or replace function public.bobr_add_up(n int) returns int language plpgsql \
         as $$\ndeclare\n  total int := 0;\nbegin\n  for i in 1..n loop\n    \
         total := total + i;\n  end loop;\n  return total;\nend $$",
    );
    let start = |call: &str| {
        Debugger::start(
            worker.clone(),
            open(),
            open(),
            "public",
            "bobr_add_up",
            call,
        )
    };

    // a call which does not reach the function is not waited for
    assert!(start("select 1").is_err());
    assert!(start("select nothing").is_err());

    let (debugger, state) = start("select public.bobr_add_up(3)").expect("stopped");
    let State::Stopped(stopped) = state else {
        panic!("{state:?}");
    };
    assert_eq!(stopped.stack[0].line, 5);
    assert!(
        stopped.source[4].contains("for i in 1..n loop"),
        "{stopped:?}"
    );
    // another session runs the function to its end
    let other = query(&worker, open(), "select public.bobr_add_up(2)");
    assert!(other.is_ok(), "{other:?}");
    let State::Stopped(next) = debugger.step(Step::Over).expect("a step") else {
        panic!("still inside");
    };
    assert_eq!(next.stack[0].line, 6);
    assert!(
        next.variables
            .iter()
            .any(|[name, _, value]| name == "n" && value == "3"),
        "{next:?}"
    );
    let function = next.stack[0].function;
    debugger.breakpoint(function, 8, true).expect("set");
    let State::Stopped(end) = debugger.step(Step::Continue).expect("continued") else {
        panic!("the breakpoint");
    };
    assert_eq!(end.stack[0].line, 8);
    assert_eq!(
        debugger.step(Step::Continue).expect("to the end"),
        State::Finished("6".into())
    );

    // a breakpoint which was removed does not keep the step waiting after the function returned
    let (debugger, _) = start("select public.bobr_add_up(3)").expect("again");
    debugger.breakpoint(function, 6, true).expect("set");
    debugger.step(Step::Continue).expect("to the breakpoint");
    debugger.step(Step::Continue).expect("round the loop");
    debugger.breakpoint(function, 6, false).expect("removed");
    assert_eq!(
        debugger.step(Step::Continue).expect("to the end"),
        State::Finished("6".into())
    );

    let (debugger, _) = start("select public.bobr_add_up(3)").expect("again");
    debugger.abort().expect("aborted");
    run(&worker, controller, "drop function public.bobr_add_up(int)");
}

#[test]
fn attaches_to_a_call_of_another_session() {
    use bobr_providers::pg::debug::{Debugger, State, Step};
    use std::sync::atomic::{AtomicBool, Ordering};

    let Ok(url) = std::env::var("BOBR_JDBC_PG_URL") else {
        return;
    };
    let (address, database) = url
        .trim_start_matches("jdbc:postgresql://")
        .split_once('/')
        .expect("jdbc:postgresql://host:port/database");
    let (host, port) = address.split_once(':').expect("host:port");
    let user = env("BOBR_JDBC_PG_USER");
    let worker = Arc::new(Supervisor::new(Launch {
        java: "java".into(),
        classpath: env("BOBR_JDBC_WORKER_CLASSES").into(),
        options: vec!["-Xmx256m".to_owned()],
        start_timeout: TIMEOUT,
    }));
    let open = || {
        connect(
            &worker,
            &[
                ("host", host),
                ("port", port),
                ("database", database),
                ("user", user.as_str()),
                ("sslmode", "disable"),
            ],
        )
        .expect("connected")
    };
    let setup = open();
    let loaded = query(
        &worker,
        setup,
        "select current_setting('shared_preload_libraries') like '%plugin_debugger%'",
    )
    .expect("the setting");
    if loaded[0][0] != Value::Bool(true) {
        eprintln!("skipped: plugin_debugger is not preloaded");
        return;
    }
    run(&worker, setup, "create extension if not exists pldbgapi");
    run(
        &worker,
        setup,
        "create or replace function public.bobr_twice(n int) returns int language plpgsql \
         as $$\nbegin\n  return n * 2;\nend $$",
    );
    let other = open();
    let pid = query(&worker, other, "select pg_backend_pid()").expect("pid")[0][0].clone();
    let Value::Int(pid) = pid else {
        panic!("{pid:?}");
    };
    let attach = |cancel: Arc<AtomicBool>| {
        Debugger::attach(
            worker.clone(),
            open(),
            open(),
            "public",
            "bobr_twice",
            Some(pid as u32),
            cancel,
        )
    };

    // a wait which nobody answers is ended
    let cancel = Arc::new(AtomicBool::new(false));
    std::thread::scope(|scope| {
        scope.spawn(|| {
            std::thread::sleep(Duration::from_secs(2));
            cancel.store(true, Ordering::SeqCst);
        });
        assert!(attach(cancel.clone()).is_err());
    });

    // the other session calls, and is stepped to its end
    let cancel = Arc::new(AtomicBool::new(false));
    std::thread::scope(|scope| {
        let call = scope.spawn(|| {
            std::thread::sleep(Duration::from_secs(3));
            query(&worker, other, "select public.bobr_twice(21)")
        });
        let (debugger, state) = attach(cancel.clone()).expect("attached");
        assert!(debugger.attached());
        let State::Stopped(stopped) = state else {
            panic!("{state:?}");
        };
        assert_eq!(stopped.stack[0].line, 3);
        // the function returns, but its session stays: the step waits until it is canceled
        scope.spawn(|| {
            std::thread::sleep(Duration::from_secs(3));
            cancel.store(true, Ordering::SeqCst);
        });
        let ended = debugger.step(Step::Continue);
        eprintln!("after the last step: {ended:?}");
        drop(debugger);
        let called = call.join().expect("the call");
        eprintln!("the call: {called:?}");
        assert_eq!(called.expect("not harmed")[0][0], Value::Int(42));
    });
    // closing a debugger which stands in their call: what becomes of it
    std::thread::scope(|scope| {
        let call = scope.spawn(|| {
            std::thread::sleep(Duration::from_secs(3));
            query(&worker, other, "select public.bobr_twice(4)")
        });
        let (debugger, _) = attach(Arc::default()).expect("attached again");
        drop(debugger);
        eprintln!("the call left alone: {:?}", call.join().expect("the call"));
    });
    run(&worker, setup, "drop function public.bobr_twice(int)");
}

#[test]
#[ignore = "needs the worker and a PostgreSQL server"]
fn finds_objects_and_values_of_postgresql() {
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
    let worker = Supervisor::new(Launch {
        java: "java".into(),
        classpath: env("BOBR_JDBC_WORKER_CLASSES").into(),
        options: vec!["-Xmx256m".to_owned()],
        start_timeout: TIMEOUT,
    });
    let form = [
        ("host", host),
        ("port", port),
        ("database", database),
        ("user", user.as_str()),
        ("sslmode", "disable"),
    ];
    let session = connect(&worker, &form).expect("connected");
    for sql in [
        "drop schema if exists bobr_find cascade",
        "create schema bobr_find",
        "create table bobr_find.people (id int primary key, name text, note json, \
         uid uuid, born date)",
        "comment on column bobr_find.people.born is 'birthday of the person'",
        "create view bobr_find.adults as select name from bobr_find.people where name = 'Zed'",
        "insert into bobr_find.people values (7, 'Alisher', '{\"nick\": \"ali\"}', \
         '0e37df36-f698-11e6-8dd4-cb9ced3df976', now()), (8, 'Dana', null, null, null)",
    ] {
        run(&worker, session, sql);
    }
    let go = AtomicBool::new(false);
    let mut wanted = ObjectQuery {
        mask: "peo".into(),
        matching: Match::StartsWith,
        case_sensitive: false,
        comments: false,
        definitions: false,
        kinds: search::KINDS.to_vec(),
        schema: Some("bobr_find".into()),
        max: 100,
    };
    let find = |query: &ObjectQuery| {
        let found = search::objects(&worker, session, query, &go, TIMEOUT).expect("search");
        let names = found.into_iter().map(|f| f.name);
        names.collect::<Vec<_>>()
    };
    assert_eq!(find(&wanted), ["people", "people_pkey"]);
    wanted.mask = "birthday".into();
    wanted.comments = true;
    assert_eq!(find(&wanted), ["born"]);
    wanted.mask = "Zed".into();
    wanted.definitions = true;
    assert_eq!(find(&wanted), ["adults"]);
    wanted.max = 0;
    assert_eq!(find(&wanted), Vec::<String>::new());

    let mut data = DataQuery {
        text: "ALI".into(),
        schema: "bobr_find".into(),
        tables: Vec::new(),
        case_sensitive: false,
        indexed_only: false,
        numbers: true,
        lobs: true,
        foreign: false,
        max_rows: 100,
    };
    let look = |data: &DataQuery, cancel: &AtomicBool| {
        let mut hits = Vec::new();
        let outcome = search::data(&worker, session, data, cancel, TIMEOUT, &mut |hit| {
            hits.push((hit.table, hit.rows, hit.sql));
        });
        (outcome, hits)
    };
    let (outcome, hits) = look(&data, &go);
    assert_eq!(outcome.expect("search").failed, []);
    let counts: Vec<(&str, u64)> = hits.iter().map(|(t, n, _)| (&**t, *n)).collect();
    assert_eq!(counts, [("people", 1)]);
    // The statement of a hit shows the rows which were counted
    let statement = hits[0].2.trim_end().trim_end_matches(';');
    assert_eq!(query(&worker, session, statement).expect("rows").len(), 1);
    for (text, found) in [
        ("8", 1),
        ("0e37df36-f698-11e6-8dd4-cb9ced3df976", 1),
        ("nick", 1),
    ] {
        data.text = text.into();
        let (_, hits) = look(&data, &go);
        assert_eq!(hits.iter().map(|h| h.1).sum::<u64>(), found, "{text}");
    }
    data.text = "nick".into();
    data.lobs = false;
    assert!(look(&data, &go).1.is_empty());
    // Without a schema every schema of the user is searched
    data.text = "Dana".into();
    data.schema = String::new();
    let (_, all) = look(&data, &go);
    assert!(all.iter().any(|hit| hit.0 == "people"), "{all:?}");
    data.schema = "bobr_find".into();
    data.text = "Ali".into();
    data.indexed_only = true;
    assert!(look(&data, &go).1.is_empty());

    let canceled = AtomicBool::new(true);
    assert!(look(&data, &canceled).0.is_err());
    // A statement which is running is canceled, and the session goes on
    run(
        &worker,
        session,
        "create view bobr_find.slow as select pg_sleep(30)::text as waits",
    );
    let cancel = AtomicBool::new(false);
    data.indexed_only = false;
    data.tables = vec!["slow".into()];
    data.text = "x".into();
    let started = std::time::Instant::now();
    std::thread::scope(|scope| {
        scope.spawn(|| {
            std::thread::sleep(Duration::from_secs(2));
            cancel.store(true, Ordering::Relaxed);
        });
        assert_eq!(look(&data, &cancel).0.expect("canceled").searched, 0);
    });
    assert!(started.elapsed() < Duration::from_secs(20));
    run(&worker, session, "drop schema bobr_find cascade");
}
