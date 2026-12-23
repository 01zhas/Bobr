//! How a connection of production behaves, on a real database. Environment as for `console.rs`.
// No glob import of `gpui_kit`: `gpui_kit::test` would replace the `#[test]` of its own macro
use std::fs;

use bobr_ui::layout::{self, MainWindow, Source, commands, data::Data};
use gpui_kit::component::WindowExt as _;
use gpui_kit::{Action, AnyWindowHandle, AppContext as _, Entity, TestAppContext, px, size};

fn dispatch(cx: &mut TestAppContext, window: AnyWindowHandle, action: impl Action) {
    cx.update_window(window, |_, window, cx| {
        window.dispatch_action(action.boxed_clone(), cx);
    })
    .unwrap();
    cx.run_until_parked();
}

fn confirm(cx: &mut TestAppContext, window: AnyWindowHandle) {
    cx.update_window(window, |_, window, cx| window.has_active_dialog(cx))
        .unwrap()
        .then_some(())
        .expect("a question");
    dispatch(
        cx,
        window,
        gpui_kit::base::actions::Confirm { secondary: false },
    );
    cx.executor()
        .advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
}

fn script(cx: &mut TestAppContext, window: AnyWindowHandle, text: &str) {
    cx.simulate_keystrokes(window, "secondary-a");
    cx.simulate_input(window, text);
    cx.run_until_parked();
    dispatch(cx, window, commands::ExecuteScript);
}

fn rows(cx: &mut TestAppContext, main: &Entity<MainWindow>) -> Vec<Vec<String>> {
    cx.update(|cx| {
        let view = main.read(cx).result_views(cx).pop().expect("the results");
        let grid = view.read(cx).grid().expect("a result").clone();
        let grid = &grid.read(cx).state.read(cx).delegate().grid;
        (0..grid.rows())
            .map(|row| {
                let id = grid.table.order()[row];
                let values = grid.table.row(id).expect("a loaded row");
                values.iter().map(|v| format!("{v:?}")).collect()
            })
            .collect()
    })
}

#[gpui_kit::test]
#[ignore = "needs a JDBC worker and a PostgreSQL server, see console.rs"]
fn a_production_connection_is_careful(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    cx.update(|cx| {
        bobr_ui::init(cx);
        layout::init(cx);
    });
    let port = std::env::var("BOBR_PG_PORT").unwrap_or_else(|_| "5432".into());
    let user = std::env::var("BOBR_PG_USER").expect("BOBR_PG_USER");
    let root = std::env::temp_dir().join(format!("bobr-behavior-{}", Data::buffer_id()));
    fs::create_dir_all(root.join("workspace")).unwrap();
    let state = serde_json::json!({"version": 1, "projects": {"General": {"profiles": {
        "p1": {"name": "shop", "driver": "postgres-jdbc", "read-only": true, "configuration": {
            "host": "localhost", "port": port, "database": "postgres", "user": user,
            "type": "prod", "keepAlive": 30, "closeIdle": 300, "bootstrap": {
                "defaultSchema": "pg_catalog",
                "txnIsolation": 8,
                "query": ["set bobr.boot = 'it''s here'", "select no_such_column"],
                "ignoreErrors": true}}},
    }}}});
    fs::write(root.join("workspace/state.json"), state.to_string()).unwrap();

    let data = Data::open(&root).unwrap();
    let mut main = None;
    let window = cx.open_window(size(px(1200.), px(800.)), |window, cx| {
        let view = cx.new(|cx| MainWindow::new(data, window, cx));
        main = Some(view.clone());
        gpui_kit::base::Root::new(view, window, cx)
    });
    let (window, main): (AnyWindowHandle, _) = (window.into(), main.unwrap());
    cx.run_until_parked();
    cx.update_window(window, |_, window, cx| {
        main.update(cx, |main, cx| main.open(Source::New(1), window, cx));
    })
    .unwrap();
    cx.run_until_parked();
    cx.update(|cx| {
        main.update(cx, |main, cx| {
            let mut session = main.session().clone();
            session.connection = Some("shop".into());
            main.set_session(session, cx);
        });
    });
    dispatch(cx, window, commands::Connect);
    // the server trusts the user, so the empty password will do
    confirm(cx, window);
    cx.update(|cx| {
        let session = main.read(cx).session_shown(cx);
        assert!(session.connected);
        assert!(!session.auto_commit, "production commits by hand");
        let (name, color) = session.mark.expect("production is marked");
        assert!(name.starts_with("Production"));
        assert_eq!(color, 0xfacfcf);
    });
    script(
        cx,
        window,
        "select current_setting('transaction_read_only'), current_setting('transaction_isolation'), \
         current_setting('bobr.boot'), current_schema()",
    );
    confirm(cx, window);
    assert_eq!(
        rows(cx, &main),
        [[
            "Text(\"on\")",
            "Text(\"serializable\")",
            "Text(\"it's here\")",
            "Text(\"pg_catalog\")"
        ]]
    );

    // the keep-alive asks the server and the connection stays, without beginning a transaction
    for _ in 0..3 {
        cx.executor()
            .advance_clock(std::time::Duration::from_secs(31));
        cx.run_until_parked();
    }
    let connected =
        |cx: &mut TestAppContext| cx.update(|cx| main.read(cx).session_shown(cx).connected);
    assert!(connected(cx));

    // after the idle time the connection stays while its transaction is open
    let wait = |cx: &mut TestAppContext, seconds| {
        cx.executor()
            .advance_clock(std::time::Duration::from_secs(seconds));
        cx.run_until_parked();
    };
    let asked = |cx: &mut TestAppContext| {
        cx.update_window(window, |_, window, cx| window.has_active_dialog(cx))
            .unwrap()
    };
    wait(cx, 301);
    assert!(connected(cx) && !asked(cx));

    // production rolls back after ten idle minutes, unless the user says no
    wait(cx, 210);
    assert!(asked(cx));
    dispatch(cx, window, gpui_kit::base::actions::Cancel);
    wait(cx, 30);
    assert!(connected(cx) && !asked(cx));

    // without an answer the transaction is rolled back, and then nothing holds the connection
    wait(cx, 540);
    assert!(connected(cx) && !asked(cx));
    for _ in 0..50 {
        if !asked(cx) {
            wait(cx, 2);
        }
    }
    assert!(connected(cx) && asked(cx));
    for _ in 0..10 {
        wait(cx, 2);
    }
    assert!(!asked(cx));
    assert!(!connected(cx));
}

#[gpui_kit::test]
#[ignore = "needs a JDBC worker and a PostgreSQL server, see console.rs; a Unix shell"]
fn the_commands_of_a_connection_run_once_allowed(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    cx.update(|cx| {
        bobr_ui::init(cx);
        layout::init(cx);
    });
    let port = std::env::var("BOBR_PG_PORT").unwrap_or_else(|_| "5432".into());
    let user = std::env::var("BOBR_PG_USER").expect("BOBR_PG_USER");
    let root = std::env::temp_dir().join(format!("bobr-commands-{}", Data::buffer_id()));
    fs::create_dir_all(root.join("workspace")).unwrap();
    let ran = root.join("ran");
    let command = |what: &str| {
        serde_json::json!({"enabled": true, "wait-process": true, "wait-process-timeout": -1,
            "command": format!("sh -c 'echo {what} $0 >> {}' ${{datasource}}", ran.display())})
    };
    let state = serde_json::json!({"version": 1, "projects": {"General": {"profiles": {
        "p1": {"name": "shop", "driver": "postgres-jdbc", "configuration": {
            "host": "localhost", "port": port, "database": "postgres", "user": user,
            "events": {
                "BEFORE_CONNECT": command("before"),
                "AFTER_CONNECT": command("after"),
                "BEFORE_DISCONNECT": command("leaving"),
                "AFTER_DISCONNECT": command("left")}}},
    }}}});
    fs::write(root.join("workspace/state.json"), state.to_string()).unwrap();

    let data = Data::open(&root).unwrap();
    let mut main = None;
    let window = cx.open_window(size(px(1200.), px(800.)), |window, cx| {
        let view = cx.new(|cx| MainWindow::new(data, window, cx));
        main = Some(view.clone());
        gpui_kit::base::Root::new(view, window, cx)
    });
    let (window, main): (AnyWindowHandle, _) = (window.into(), main.unwrap());
    cx.run_until_parked();
    cx.update_window(window, |_, window, cx| {
        main.update(cx, |main, cx| main.open(Source::New(1), window, cx));
    })
    .unwrap();
    cx.run_until_parked();
    cx.update(|cx| {
        main.update(cx, |main, cx| {
            let mut session = main.session().clone();
            session.connection = Some("shop".into());
            main.set_session(session, cx);
        });
    });
    let connected =
        |cx: &mut TestAppContext| cx.update(|cx| main.read(cx).session_shown(cx).connected);
    let lines = || fs::read_to_string(&ran).unwrap_or_default();

    // refused: nothing runs and nothing connects
    dispatch(cx, window, commands::Connect);
    confirm(cx, window);
    dispatch(cx, window, gpui_kit::base::actions::Cancel);
    assert!(!connected(cx));
    assert_eq!(lines(), "");

    dispatch(cx, window, commands::Connect);
    confirm(cx, window);
    confirm(cx, window);
    assert!(connected(cx));
    assert_eq!(lines(), "before shop\nafter shop\n");

    dispatch(cx, window, commands::Disconnect);
    assert!(!connected(cx));
    assert_eq!(
        lines(),
        "before shop\nafter shop\nleaving shop\nleft shop\n"
    );

    // allowed commands are not asked about again
    dispatch(cx, window, commands::Connect);
    confirm(cx, window);
    assert!(connected(cx));
}
