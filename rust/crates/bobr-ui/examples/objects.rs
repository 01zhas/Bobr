//! The properties window of one table, view or function of a real PostgreSQL, in the main
//! window. `BOBR_JDBC_WORKER_CLASSES` and `BOBR_JDBC_PG_JAR` name the worker and the driver.
//!
//! ```sh
//! cargo run --example objects -- localhost 5432 postgres postgres public table orders
//! cargo run --example objects -- localhost 5432 postgres postgres public schema other
//! ```
//!
//! With `schema` the last argument is the schema to compare with.
//!
//! The password, if the server asks for one, is read from `PGPASSWORD`.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use bobr_catalog::ObjectKind;
use bobr_jdbc::protocol::Message;
use bobr_jdbc::supervisor::{Launch, Session, Supervisor};
use bobr_providers::{DriverRegistry, pg};
use bobr_ui::components::assets::Assets;
use bobr_ui::layout::{self, MainWindow, data::Data};
use bobr_ui::objects::{ObjectRef, Page, pg::PgSource};
use gpui_kit::prelude::*;
use gpui_kit::{App, WindowBounds, WindowOptions};

const TIMEOUT: Duration = Duration::from_secs(60);

fn env(name: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| panic!("set {name}"))
}

fn connect(worker: &Supervisor, values: &BTreeMap<String, String>) -> Session {
    let (settings, password) = pg::settings(values).expect("the connection form");
    let registry = DriverRegistry::built_in();
    let driver = registry.get("postgres-jdbc").expect("built in");
    let connection = driver
        .connection(&settings, password.as_ref(), vec![env("BOBR_JDBC_PG_JAR")])
        .expect("the settings");
    let mut request = worker
        .open(|request| connection.message(request, true))
        .expect("the worker");
    loop {
        match request.next_timeout(TIMEOUT).expect("a reply in time") {
            Ok(Message::Warnings { .. }) => {}
            Ok(reply) => return request.session(&reply).expect("a session"),
            Err(gone) => panic!("{gone:?}"),
        }
    }
}

fn main() {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let [host, port, database, user, schema, kind, name] = arguments.as_slice() else {
        panic!("host port database user schema table|view|function|schema name");
    };
    let kind = match kind.as_str() {
        "table" => ObjectKind::Table,
        "view" => ObjectKind::View,
        "function" => ObjectKind::Procedure,
        "schema" => ObjectKind::Schema,
        other => panic!("table, view, function or schema, not {other}"),
    };
    let mut values: BTreeMap<String, String> = [
        ("host", host),
        ("port", port),
        ("database", database),
        ("user", user),
    ]
    .map(|(field, value)| (field.to_owned(), value.clone()))
    .into();
    if let Ok(password) = std::env::var("PGPASSWORD") {
        values.insert("password".to_owned(), password);
    }
    let worker = Arc::new(Supervisor::new(Launch {
        java: "java".into(),
        classpath: env("BOBR_JDBC_WORKER_CLASSES").into(),
        options: vec!["-Xmx256m".to_owned()],
        start_timeout: TIMEOUT,
    }));
    let session = connect(&worker, &values);
    let source = Arc::new(PgSource::new(worker, session, TIMEOUT));
    let other = (kind == ObjectKind::Schema).then(|| name.clone());
    let object = match &other {
        Some(_) => ObjectRef::new(kind, schema, schema),
        None => ObjectRef::new(kind, schema, name),
    };
    let directory = std::env::temp_dir().join("bobr-objects-example");

    gpui_kit::application()
        .with_assets(Assets)
        .run(move |cx: &mut App| {
            bobr_ui::init(cx);
            layout::init(cx);
            let data = Data::open(&directory).expect("a workspace directory");
            let bounds = WindowBounds::Windowed(MainWindow::saved_bounds(&data, cx));
            let options = WindowOptions {
                window_bounds: Some(bounds),
                ..Default::default()
            };
            cx.on_window_closed(|cx, _| cx.quit()).detach();
            gpui_kit::open_window(options, cx, move |window, cx| {
                cx.new(|cx| {
                    let mut main = MainWindow::new(data, window, cx);
                    let panel = main.open_object(object, source, window, cx);
                    let view = panel.read(cx).view().cloned();
                    if let (Some(view), Some(other)) = (view, other) {
                        view.update(cx, |view, cx| view.compare_with(&other, window, cx));
                        debug_assert_eq!(view.read(cx).page(), Page::Compare);
                    }
                    main
                })
            })
            .detach_and_log_err(cx);
        });
}
