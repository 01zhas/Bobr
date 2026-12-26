//! The two searches of the server through their dialog, on a real database.
//!
//! `BOBR_JDBC_WORKER`, `BOBR_JDBC_DRIVERS`, `BOBR_PG_PORT` and `BOBR_PG_USER` as for
//! `tests/console.rs`.

use std::fs;
use std::time::{Duration, Instant};

use bobr_jdbc::protocol::{Hidden, Message};
use bobr_ui::connection::{self, Active, Java};
use bobr_ui::layout::{self, MainWindow, data::Data};
use bobr_ui::navigator::find::{self, Find, Scope};
use bobr_ui::navigator::{TreePanel, model::View};
use gpui_kit::prelude::*;
use gpui_kit::{AnyWindowHandle, Entity, TestAppContext, px, size};

fn run(active: &Active, sql: &str) {
    let mut request = active
        .worker
        .on(active.session, |request, session| Message::Execute {
            request,
            session,
            sql: Hidden(sql.to_owned()),
            max_rows: 1,
            max_bytes: 1 << 16,
            whole: false,
        })
        .expect("execute");
    loop {
        match request.next_timeout(Duration::from_secs(30)) {
            Some(Ok(Message::Warnings { .. })) => {}
            Some(Ok(Message::Done { .. })) => return,
            reply => panic!("{sql}: {reply:?}"),
        }
    }
}

/// Waits for the search which runs on its own thread.
fn finish(cx: &mut TestAppContext, dialog: &Entity<Find>) {
    let started = Instant::now();
    while cx.update(|cx| dialog.read(cx).running()) {
        assert!(started.elapsed() < Duration::from_secs(60), "still running");
        std::thread::sleep(Duration::from_millis(50));
        cx.run_until_parked();
    }
}

fn search(
    cx: &mut TestAppContext,
    window: AnyWindowHandle,
    dialog: &Entity<Find>,
    text: &str,
) -> Vec<String> {
    cx.update_window(window, |_, window, cx| {
        dialog.update(cx, |dialog, cx| {
            dialog.set_text(text, window, cx);
            dialog.start(window, cx);
        });
    })
    .unwrap();
    finish(cx, dialog);
    cx.update(|cx| dialog.read(cx).found())
}

#[gpui_kit::test]
#[ignore = "needs a JDBC worker and a PostgreSQL server, see the module comment"]
fn the_dialog_finds_objects_and_values_on_postgresql(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    cx.update(|cx| {
        bobr_ui::init(cx);
        layout::init(cx);
    });
    let port = std::env::var("BOBR_PG_PORT").unwrap_or_else(|_| "5432".into());
    let user = std::env::var("BOBR_PG_USER").expect("BOBR_PG_USER");
    let root = std::env::temp_dir().join(format!("bobr-find-{}", Data::buffer_id()));
    fs::create_dir_all(root.join("workspace")).unwrap();
    let state = serde_json::json!({"version": 1, "projects": {"General": {"profiles": {
        "p1": {"name": "local", "driver": "postgres-jdbc", "configuration": {
            "host": "localhost", "port": port, "database": "postgres", "user": user}},
    }}}});
    fs::write(root.join("workspace/state.json"), state.to_string()).unwrap();
    let data = Data::open(&root).unwrap();
    let profile = data.profiles().remove(0);
    let java = Java::from_environment(data.root());
    let window = cx.open_window(size(px(1200.), px(800.)), |window, cx| {
        let view = cx.new(|cx| MainWindow::new(data, window, cx));
        gpui_kit::base::Root::new(view, window, cx)
    });
    let window: AnyWindowHandle = window.into();
    cx.run_until_parked();

    let active = connection::open(&java, &profile, None, 1).expect("a connection");
    for sql in [
        "drop schema if exists bobr_window cascade",
        "create schema bobr_window",
        "create table bobr_window.towns (id int, name text)",
        "insert into bobr_window.towns values (1, 'Almaty'), (2, 'Astana')",
    ] {
        run(&active, sql);
    }
    cx.update(|cx| {
        connection::global(cx).update(cx, |all, cx| all.set(Some(active), cx));
    });
    cx.run_until_parked();

    let mut dialog = None;
    cx.update_window(window, |_, window, cx| {
        dialog = Some(find::show(Scope::default(), false, window, cx));
    })
    .unwrap();
    let dialog = dialog.unwrap();
    let found = search(cx, window, &dialog, "towns");
    assert_eq!(
        found,
        ["bobr_window.towns"],
        "{}",
        cx.update(|cx| { dialog.read(cx).message().to_owned() })
    );

    // A click on a row opens the tree down to the object, which it has not read yet
    cx.update_window(window, |_, window, cx| {
        dialog.update(cx, |dialog, cx| dialog.open_row(0, window, cx));
    })
    .unwrap();
    let tree = cx.update(|cx| TreePanel::of(View::Connections, cx).expect("the navigator"));
    let started = Instant::now();
    while !cx.update(|cx| tree.read(cx).rows().iter().any(|row| row.name == "towns")) {
        assert!(started.elapsed() < Duration::from_secs(30), "not shown");
        std::thread::sleep(Duration::from_millis(50));
        cx.run_until_parked();
    }

    let mut data_dialog = None;
    cx.update_window(window, |_, window, cx| {
        let scope = Scope {
            schema: Some("bobr_window".into()),
            ..Scope::default()
        };
        data_dialog = Some(find::show(scope, true, window, cx));
    })
    .unwrap();
    let data_dialog = data_dialog.unwrap();
    assert_eq!(
        search(cx, window, &data_dialog, "almaty"),
        ["bobr_window.towns: 1"]
    );
    let active = cx
        .update(|cx| connection::active(cx))
        .expect("a connection");
    run(&active, "drop schema bobr_window cascade");
    fs::remove_dir_all(root).unwrap();
}
