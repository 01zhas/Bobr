//! One working day through the window on PostgreSQL (BOBR-141): a script, an edited cell, a
//! rollback, a copied range, a CSV file, typed text and the tabs after a restart.
//!
//! The environment is that of `console.rs`.

// No glob import of `gpui_kit`: `gpui_kit::test` would replace the `#[test]` of its own macro
use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use bobr_ui::connection::{self, Java};
use bobr_ui::layout::{self, MainWindow, Source, commands, data::Data};
use bobr_ui::results::ResultsEvent;
use bobr_ui::transfer::export::Scope;
use gpui_kit::prelude::*;
use gpui_kit::{Action, AnyWindowHandle, Entity, TestAppContext, px, size};

type App = (AnyWindowHandle, Entity<MainWindow>);

fn start(cx: &mut TestAppContext, root: &Path) -> App {
    let data = Data::open(root).unwrap();
    let mut main = None;
    let window = cx.open_window(size(px(1200.), px(800.)), |window, cx| {
        let view = cx.new(|cx| MainWindow::new(data, window, cx));
        main = Some(view.clone());
        gpui_kit::base::Root::new(view, window, cx)
    });
    cx.run_until_parked();
    (window.into(), main.unwrap())
}

fn dispatch(cx: &mut TestAppContext, window: AnyWindowHandle, action: impl Action) {
    cx.update_window(window, |_, window, cx| {
        window.dispatch_action(action.boxed_clone(), cx);
    })
    .unwrap();
    cx.run_until_parked();
}

fn press(cx: &mut TestAppContext, window: AnyWindowHandle, keys: &str) {
    cx.simulate_keystrokes(window, keys);
    cx.run_until_parked();
}

/// Replaces the text of the active editor and runs it as a script.
fn script(cx: &mut TestAppContext, window: AnyWindowHandle, text: &str) {
    press(cx, window, "secondary-a");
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

fn editor_text(cx: &mut TestAppContext) -> String {
    cx.update(|cx| MainWindow::editors(cx)[0].read(cx).text(cx))
}

#[gpui_kit::test]
#[ignore = "needs a JDBC worker and a PostgreSQL server, see console.rs"]
fn a_working_day_on_postgresql(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    cx.update(|cx| {
        bobr_ui::init(cx);
        layout::init(cx);
    });
    let port = std::env::var("BOBR_PG_PORT").unwrap_or_else(|_| "5432".into());
    let user = std::env::var("BOBR_PG_USER").expect("BOBR_PG_USER");
    let root = std::env::temp_dir().join(format!("bobr-journey-{}", std::process::id()));
    _ = fs::remove_dir_all(&root);
    fs::create_dir_all(root.join("workspace")).unwrap();
    let state = serde_json::json!({"version": 1, "projects": {"General": {"profiles": {
        "p1": {"name": "local", "driver": "postgres-jdbc", "configuration": {
            "host": "localhost", "port": port, "database": "postgres", "user": user}},
    }}}});
    fs::write(root.join("workspace/state.json"), state.to_string()).unwrap();

    let started = Instant::now();
    let (window, main) = start(cx, &root);
    cx.update_window(window, |_, window, cx| {
        main.update(cx, |main, cx| main.open(Source::New(1), window, cx));
    })
    .unwrap();
    cx.run_until_parked();
    let data = Data::open(&root).unwrap();
    let profile = data.profiles().into_iter().next().unwrap();
    let active =
        connection::open(&Java::from_environment(&root), &profile, None, 1).expect("a connection");
    cx.update(|cx| {
        connection::global(cx).update(cx, |all, cx| all.set(Some(active), cx));
        main.update(cx, |main, cx| {
            let mut session = main.session().clone();
            session.connection = Some("local".into());
            main.set_session(session, cx);
        });
    });
    cx.run_until_parked();
    println!("connected after {:?}", started.elapsed());

    // a script
    let step = Instant::now();
    script(
        cx,
        window,
        "create temporary table day(id int primary key, v text);\n\
         insert into day values (1, 'a'), (2, 'b'), (3, 'c');\n\
         select * from day order by id;",
    );
    assert_eq!(rows(cx, &main).len(), 3);
    println!("script and first page in {:?}", step.elapsed());

    // a cell is edited, the statements are shown and run
    cx.update(|cx| {
        let view = main.read(cx).result_views(cx).remove(0);
        let grid = view.read(cx).grid().unwrap().clone();
        grid.update(cx, |grid, cx| {
            grid.update(cx, |d| {
                let id = d.grid.table.order()[0];
                d.grid
                    .table
                    .set(id, 1, bobr_data::Value::Text("edited".into()))
                    .unwrap();
            })
        });
        view.update(cx, |_, cx| cx.emit(ResultsEvent::Save { commit: false }));
    });
    cx.run_until_parked();
    dispatch(
        cx,
        window,
        gpui_kit::base::actions::Confirm { secondary: false },
    );
    // the focus returns to the window when the dialog has gone
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    cx.update_window(window, |_, window, cx| {
        main.update(cx, |main, cx| main.open(Source::New(1), window, cx));
    })
    .unwrap();
    cx.run_until_parked();
    script(cx, window, "select v from day where id = 1");
    assert_eq!(rows(cx, &main), [[r#"Text("edited")"#]]);

    // DML which is taken back
    dispatch(cx, window, commands::ManualCommit);
    script(cx, window, "insert into day values (4, 'd')");
    dispatch(cx, window, commands::Rollback);
    dispatch(cx, window, commands::AutoCommit);
    script(cx, window, "select id, v from day order by id");
    assert_eq!(rows(cx, &main).len(), 3);

    // a range of the result goes to the clipboard, by keys alone
    press(cx, window, "alt-t");
    press(cx, window, "shift-down shift-right");
    press(cx, window, "secondary-c");
    let copied = cx.read_from_clipboard().and_then(|item| item.text());
    assert_eq!(copied.as_deref(), Some("1\tedited\n2\tb"));
    press(cx, window, "alt-t");

    // a CSV file of the whole query
    let csv = root.join("day.csv");
    cx.update(|cx| {
        let view = main.read(cx).result_views(cx).remove(0);
        view.update(cx, |_, cx| cx.emit(ResultsEvent::Export));
    });
    cx.run_until_parked();
    let form = cx.update(|cx| main.read(cx).export_form().expect("the dialog"));
    cx.update_window(window, |_, window, cx| {
        form.update(cx, |form, cx| {
            form.set_path(&csv.to_string_lossy(), window, cx);
            form.set_scope(Scope::Query, cx);
            form.start(cx);
        });
    })
    .unwrap();
    cx.run_until_parked();
    let written = fs::read_to_string(&csv).unwrap();
    assert_eq!(written.lines().count(), 4, "{written}");
    assert!(written.contains("edited"), "{written}");
    cx.update_window(window, |_, window, cx| {
        gpui_kit::component::WindowExt::close_dialog(window, cx)
    })
    .unwrap();
    cx.run_until_parked();

    // text which is typed stays as it is, also what a keyboard layout of two bytes gives. A cancel
    // needs a running client: the test executor runs a query to its end inside the key press
    press(cx, window, "secondary-a");
    cx.simulate_input(window, "select 7\n-- набрано: привет");
    cx.run_until_parked();
    assert_eq!(editor_text(cx), "select 7\n-- набрано: привет");

    // the tabs come back after a restart
    cx.update_window(window, |_, window, cx| {
        main.update(cx, |main, cx| main.persist(window, cx));
        window.remove_window();
    })
    .unwrap();
    cx.run_until_parked();
    let (window, _) = start(cx, &root);
    assert_eq!(cx.update(|cx| MainWindow::editors(cx).len()), 1);
    assert_eq!(editor_text(cx), "select 7\n-- набрано: привет");
    cx.update_window(window, |_, window, _| window.remove_window())
        .unwrap();
    fs::remove_dir_all(root).unwrap();
}
