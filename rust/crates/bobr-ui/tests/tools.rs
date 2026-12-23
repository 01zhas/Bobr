//! The maintenance tools on a database and on several objects.
//!
//! `BOBR_JDBC_WORKER`, `BOBR_JDBC_DRIVERS`, `BOBR_PG_PORT` and `BOBR_PG_USER` of a local server
//! which trusts the user.

// No glob import of `gpui_kit`: `gpui_kit::test` would replace the `#[test]` of its own macro
use std::fs;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use bobr_catalog::ObjectKind;
use bobr_ui::connection::{self, Java};
use bobr_ui::layout::data::Data;
use bobr_ui::objects::tools::{run, show, statements};
use bobr_ui::objects::{Action, ObjectRef};
use gpui_kit::component::WindowExt as _;
use gpui_kit::prelude::*;
use gpui_kit::{Empty, TestAppContext, px, size};

#[gpui_kit::test]
#[ignore = "needs PostgreSQL and the JDBC worker"]
fn a_tool_runs_over_a_database_and_over_each_object(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    cx.update(bobr_ui::init);
    let port = std::env::var("BOBR_PG_PORT").unwrap_or_else(|_| "5432".into());
    let user = std::env::var("BOBR_PG_USER").expect("BOBR_PG_USER");
    let root = std::env::temp_dir().join(format!("bobr-tools-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(root.join("workspace")).unwrap();
    // manual commit: the tools still run on sessions which commit by themselves
    let state = serde_json::json!({"version": 1, "projects": {"General": {"profiles": {
        "p1": {"name": "local", "driver": "postgres-jdbc", "configuration": {
            "host": "localhost", "port": port, "database": "postgres", "user": user},
            "auto-commit": false},
    }}}});
    fs::write(root.join("workspace/state.json"), state.to_string()).unwrap();
    let data = Data::open(&root).unwrap();
    let profile = data.profiles().remove(0);
    let java = Java::from_environment(data.root());
    let active = connection::open(&java, &profile, None, 1).expect("a connection");

    let lines = |objects: &[ObjectRef], action| {
        let sql = statements(objects, action, "").unwrap();
        let mut lines = Vec::new();
        run(
            &active,
            objects,
            &sql,
            &AtomicBool::new(false),
            &mut |line| lines.push(line),
        );
        lines
    };
    let database = ObjectRef::new(ObjectKind::Database, "", "postgres");
    let done = lines(std::slice::from_ref(&database), Action::Vacuum);
    assert!(
        done[0].starts_with("postgres: ") && done[0].ends_with(" ms"),
        "{done:?}"
    );
    let tables = [
        ObjectRef::new(ObjectKind::Table, "pg_catalog", "pg_class"),
        ObjectRef::new(ObjectKind::Table, "public", "bobr_no_such_table"),
        ObjectRef::new(ObjectKind::Table, "pg_catalog", "pg_type"),
    ];
    let done = lines(&tables, Action::Analyze);
    assert!(done[0].ends_with(" ms"), "{done:?}");
    assert!(done[1].contains("bobr_no_such_table"), "{done:?}");
    assert!(done[2].ends_with(" ms"), "{done:?}");

    // the dialog of the tools draws
    let window = cx.open_window(size(px(900.), px(700.)), |window, cx| {
        gpui_kit::base::Root::new(cx.new(|_| Empty), window, cx)
    });
    cx.update_window(window.into(), |_, window, cx| {
        let objects = tables.to_vec();
        show(Arc::new(active), objects, None, window, cx);
        window.draw(cx).clear(cx);
        assert!(window.has_active_dialog(cx));
    })
    .unwrap();
    fs::remove_dir_all(root).unwrap();
}
