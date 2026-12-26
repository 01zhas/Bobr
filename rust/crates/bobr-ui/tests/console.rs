//! The SQL console on a real database, through the commands of the window.
//!
//! `BOBR_JDBC_WORKER` (classes of the worker), `BOBR_JDBC_DRIVERS` (folder with the PostgreSQL
//! driver), `BOBR_PG_PORT` and `BOBR_PG_USER` of a local server which trusts the user.

// No glob import of `gpui_kit`: `gpui_kit::test` would replace the `#[test]` of its own macro
use std::fs;

use bobr_data::Value;
use bobr_ui::connection::{self, Java};
use bobr_ui::generate::Generate;
use bobr_ui::grid::Place;
use bobr_ui::layout::{self, MainWindow, Source, commands, data::Data};
use bobr_ui::results::{self, panels::Area};
use gpui_kit::Focusable as _;
const TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);
use gpui_kit::component::WindowExt as _;
use gpui_kit::prelude::*;
use gpui_kit::{Action, AnyWindowHandle, Entity, TestAppContext, px, size};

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
    cx.simulate_keystrokes(window, "secondary-a");
    cx.simulate_input(window, text);
    cx.run_until_parked();
    dispatch(cx, window, commands::ExecuteScript);
}

/// The rows of the last tab of results.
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

fn pending(cx: &mut TestAppContext, main: &Entity<MainWindow>) -> (bool, usize) {
    cx.update(|cx| {
        let session = main.read(cx).session_shown(cx);
        (session.connected, session.pending)
    })
}

#[gpui_kit::test]
#[ignore = "needs a JDBC worker and a PostgreSQL server, see the module comment"]
fn scripts_run_and_transactions_end_on_postgresql(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    cx.update(|cx| {
        bobr_ui::init(cx);
        layout::init(cx);
    });
    let port = std::env::var("BOBR_PG_PORT").unwrap_or_else(|_| "5432".into());
    let user = std::env::var("BOBR_PG_USER").expect("BOBR_PG_USER");
    let root = std::env::temp_dir().join(format!("bobr-console-{}", Data::buffer_id()));
    fs::create_dir_all(root.join("workspace")).unwrap();
    let state = serde_json::json!({"version": 1, "projects": {"General": {"profiles": {
        "p1": {"name": "local", "driver": "postgres-jdbc", "configuration": {
            "host": "localhost", "port": port, "database": "postgres", "user": user}},
        "p2": {"name": "other", "driver": "postgres-jdbc", "configuration": {
            "host": "localhost", "port": port, "database": "postgres", "user": user}},
    }}}});
    fs::write(root.join("workspace/state.json"), state.to_string()).unwrap();

    let data = Data::open(&root).unwrap();
    let profiles = data.profiles();
    let profile = profiles.iter().find(|p| p.name == "local").unwrap().clone();
    let other = profiles.iter().find(|p| p.name == "other").unwrap().clone();
    let java = Java::from_environment(data.root());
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

    let active = connection::open(&java, &profile, None, 1).expect("a connection");
    cx.update(|cx| {
        connection::global(cx).update(cx, |all, cx| all.set(Some(active), cx));
        main.update(cx, |main, cx| {
            let mut session = main.session().clone();
            session.connection = Some("local".into());
            main.set_session(session, cx);
        });
    });
    cx.run_until_parked();

    script(
        cx,
        window,
        "create temporary table t(id int primary key, v text);\n\
         insert into t values (1, 'a'), (2, 'b');\n\
         select * from t order by id;",
    );
    assert_eq!(rows(cx, &main).len(), 2);
    assert_eq!(pending(cx, &main), (true, 0));

    dispatch(cx, window, commands::ManualCommit);
    script(cx, window, "insert into t values (3, 'c')");
    assert_eq!(pending(cx, &main), (true, 1));
    dispatch(cx, window, commands::Rollback);
    assert_eq!(pending(cx, &main), (true, 0));
    script(cx, window, "select count(*) from t");
    assert_eq!(rows(cx, &main), [["Int(2)"]]);
    dispatch(cx, window, commands::Commit);

    // A page of 200 rows, then the rest on request
    script(cx, window, "select * from generate_series(1, 450)");
    assert_eq!(rows(cx, &main).len(), 200);
    cx.update(|cx| {
        let view = main.read(cx).result_views(cx).remove(0);
        view.update(cx, |_, cx| cx.emit(results::ResultsEvent::FetchAll));
    });
    cx.run_until_parked();
    assert_eq!(rows(cx, &main).len(), 450);

    // The keyboard goes to the result and back to the script
    let in_result = |cx: &mut TestAppContext| {
        cx.update_window(window, |_, window, cx| {
            let view = main.read(cx).result_views(cx).remove(0);
            view.focus_handle(cx).contains_focused(window, cx)
        })
        .unwrap()
    };
    // F4 opens what the name under the cursor means, a table here
    script(
        cx,
        window,
        "create schema if not exists \"F4 test\";\n\
                        create table if not exists \"F4 test\".\"a.b\"(id int)",
    );
    cx.simulate_keystrokes(window, "secondary-a");
    cx.simulate_input(window, "select * from \"F4 test\".\"a.b\"");
    press(cx, window, "escape");
    press(cx, window, "left");
    press(cx, window, "f4");
    let opened = cx.update(|cx| main.read(cx).shown_objects(cx).pop());
    let opened = opened.expect("the window of the table");
    assert_eq!(
        (opened.schema.as_str(), opened.name.as_str()),
        ("F4 test", "a.b")
    );

    // and the other kinds of what a name can mean
    let active = cx
        .update(|cx| connection::active(cx))
        .expect("a connection");
    let found = |parts: &[&str]| {
        let parts: Vec<String> = parts.iter().map(|part| (*part).to_owned()).collect();
        bobr_providers::pg::find_object(&active.worker, active.session, &parts, TIMEOUT)
            .expect("an answer")
            .map(|(kind, schema, name)| format!("{kind:?} {schema}.{name}"))
    };
    let is = |parts: &[&str], expected: &str| {
        assert_eq!(found(parts).as_deref(), Some(expected), "{parts:?}");
    };
    is(&["\"F4 test\""], "Schema .F4 test");
    is(&["\"F4 test\"", "\"a.b\"", "id"], "Table F4 test.a.b");
    is(&["pg_catalog", "PG_CLASS"], "Table pg_catalog.pg_class");
    is(&["pg_views"], "View pg_catalog.pg_views");
    is(&["version"], "Procedure pg_catalog.version");
    is(&["sum"], "Aggregate pg_catalog.sum");
    assert_eq!(found(&["no_such_thing"]), None);
    assert_eq!(found(&["o", "id"]), None);

    // back to the script, whose tab the window of the object took the place of
    cx.update_window(window, |_, window, cx| {
        main.update(cx, |main, cx| main.open(Source::New(1), window, cx));
    })
    .unwrap();
    cx.run_until_parked();

    press(cx, window, "alt-t");
    assert!(in_result(cx));
    press(cx, window, "alt-t");
    assert!(!in_result(cx));
    dispatch(cx, window, commands::TurnResults);
    dispatch(cx, window, commands::Rollback);

    cx.update(|cx| {
        let view = main.read(cx).result_views(cx).remove(0);
        view.update(cx, |view, cx| view.apply("generate_series < 4".into(), cx));
    });
    cx.run_until_parked();
    assert_eq!(rows(cx, &main).len(), 3);
    dispatch(cx, window, commands::Rollback);

    // With rows still to come the database orders them, and the value of a cell filters them
    script(cx, window, "select * from generate_series(1, 450);");
    cx.update_window(window, |_, window, cx| {
        let view = main.read(cx).result_views(cx).remove(0);
        view.update(cx, |view, cx| {
            view.toggle_settings(cx);
            view.set_column(0, true, Some(true), "", window, cx);
            view.apply_settings(window, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();
    assert_eq!(rows(cx, &main).len(), 200);
    assert_eq!(rows(cx, &main)[0], ["Int(450)"]);
    cx.update_window(window, |_, window, cx| {
        let view = main.read(cx).result_views(cx).remove(0);
        let grid = view.read(cx).grid().unwrap().clone();
        grid.update(cx, |grid, cx| {
            grid.update(cx, |d| d.grid.select(Place { row: 1, column: 0 }))
        });
        view.update(cx, |view, cx| view.filter_by(false, window, cx));
    })
    .unwrap();
    cx.run_until_parked();
    assert_eq!(rows(cx, &main), [["Int(449)"]]);
    dispatch(cx, window, commands::Rollback);

    // Rows of one table are edited in the grid and written by the primary key
    dispatch(cx, window, commands::AutoCommit);
    script(cx, window, "select * from t order by id");
    cx.update(|cx| {
        let view = main.read(cx).result_views(cx).remove(0);
        let grid = view.read(cx).grid().unwrap().clone();
        grid.update(cx, |grid, cx| {
            grid.update(cx, |d| {
                let id = d.grid.table.order()[0];
                d.grid.table.set(id, 1, Value::Text("it's".into())).unwrap();
            })
        });
        view.update(cx, |_, cx| {
            cx.emit(results::ResultsEvent::Save { commit: false })
        });
    });
    cx.run_until_parked();
    cx.update_window(window, |_, window, cx| window.has_active_dialog(cx))
        .unwrap()
        .then_some(())
        .expect("the statements are shown first");
    dispatch(
        cx,
        window,
        gpui_kit::base::actions::Confirm { secondary: false },
    );
    // The focus comes back to the editor with the next frame
    cx.executor()
        .advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    assert_eq!(rows(cx, &main)[0], ["Int(1)", "Text(\"it's\")"]);

    dispatch(cx, window, commands::ManualCommit);

    // Without the confirmation the rows are written at once, and may be committed with it
    script(cx, window, "select * from t order by id");
    cx.update(|cx| {
        let view = main.read(cx).result_views(cx).remove(0);
        let grid = view.read(cx).grid().unwrap().clone();
        grid.update(cx, |grid, cx| {
            grid.update(cx, |d| {
                let id = d.grid.table.order()[0];
                d.grid.table.set(id, 1, Value::Text("kept".into())).unwrap();
            })
        });
        view.update(cx, |_, cx| {
            cx.emit(results::ResultsEvent::ToggleConfirmSave);
            cx.emit(results::ResultsEvent::Save { commit: true });
        });
    });
    cx.run_until_parked();
    assert!(
        !cx.update_window(window, |_, window, cx| window.has_active_dialog(cx))
            .unwrap()
    );
    assert!(pending(cx, &main).0, "the commit stays manual");
    dispatch(cx, window, commands::Rollback);
    script(cx, window, "select * from t order by id");
    assert_eq!(rows(cx, &main)[0], ["Int(1)", "Text(\"kept\")"]);
    cx.update(|cx| {
        let view = main.read(cx).result_views(cx).remove(0);
        view.update(cx, |_, cx| {
            cx.emit(results::ResultsEvent::ToggleConfirmSave)
        });
    });
    cx.run_until_parked();
    dispatch(cx, window, commands::Rollback);

    // Deleting every row is asked about first: nothing is sent without a yes
    script(cx, window, "delete from t");
    let asked = cx
        .update_window(window, |_, window, cx| window.has_active_dialog(cx))
        .unwrap();
    assert!(asked);
    assert_eq!(pending(cx, &main), (true, 0));
    press(cx, window, "escape");

    // An open transaction keeps the connection
    script(cx, window, "insert into t values (4, 'd')");
    dispatch(cx, window, commands::Disconnect);
    assert_eq!(pending(cx, &main), (true, 1));
    dispatch(cx, window, commands::Rollback);
    dispatch(cx, window, commands::AutoCommit);

    // Each statement with rows has a tab of its own, notices are kept as server output
    script(
        cx,
        window,
        "select 1;\ndo $$begin raise notice 'hello'; end$$;\nselect 2, 3;",
    );
    assert_eq!(rows(cx, &main), [["Int(2)", "Int(3)"]]);
    assert_eq!(cx.update(|cx| main.read(cx).result_views(cx).len()), 2);
    let messages = cx.update(|cx| MainWindow::messages(cx));
    assert!(messages.iter().any(|m| m.contains("hello")), "{messages:?}");

    // The cursor goes to where the database says the script is wrong
    let wrong = "select 1;\nselect nothing;";
    script(cx, window, wrong);
    let cursor = cx.update(|cx| {
        let editor = MainWindow::active_editor(cx).unwrap();
        editor.read(cx).cursor(cx)
    });
    assert_eq!(cursor, wrong.find("nothing").unwrap());

    // The plan of a statement, which is not run
    cx.simulate_keystrokes(window, "secondary-a");
    cx.simulate_input(window, "delete from t");
    dispatch(cx, window, commands::ExplainPlan);
    assert!(
        // a tree: the change, and the scan below it
        rows(cx, &main)[0][0].contains("ModifyTable on t") && rows(cx, &main).len() == 2,
        "{:?}",
        rows(cx, &main)
    );
    script(cx, window, "select count(*) from t");
    assert_eq!(rows(cx, &main), [["Int(2)"]]);

    // Explain analyze runs the statement after a question and takes its changes back
    cx.simulate_keystrokes(window, "secondary-a");
    cx.simulate_input(window, "delete from t");
    let has_dialog = |cx: &mut TestAppContext| {
        cx.update_window(window, |_, window, cx| window.has_active_dialog(cx))
            .unwrap()
    };
    dispatch(cx, window, commands::ExplainAnalyze);
    assert!(has_dialog(cx));
    dispatch(
        cx,
        window,
        gpui_kit::base::actions::Confirm { secondary: false },
    );
    cx.executor()
        .advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    assert!(has_dialog(cx), "the plan is shown");
    press(cx, window, "escape");
    cx.executor()
        .advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    script(cx, window, "select count(*) from t");
    assert_eq!(rows(cx, &main), [["Int(2)"]]);

    let history = fs::read_to_string(root.join("history.jsonl")).unwrap();
    assert!(history.contains("select nothing"), "{history}");
    dispatch(cx, window, commands::QueryHistory);
    press(cx, window, "enter");
    let opened = cx.update(|cx| MainWindow::active_editor(cx).unwrap().read(cx).text(cx));
    assert_eq!(opened, "select count(*) from t");

    // Tabs on different connections have their own sessions and transactions
    cx.update_window(window, |_, window, cx| {
        main.update(cx, |main, cx| main.open(Source::New(1), window, cx));
    })
    .unwrap();
    cx.run_until_parked();
    dispatch(cx, window, commands::ManualCommit);
    script(cx, window, "insert into t values (5, 'e')");
    assert_eq!(pending(cx, &main), (true, 1));
    cx.update_window(window, |_, window, cx| {
        main.update(cx, |main, cx| main.open(Source::New(100), window, cx));
    })
    .unwrap();
    cx.run_until_parked();
    let second = connection::open(&java, &other, None, 100).expect("a second connection");
    cx.update(|cx| {
        connection::global(cx).update(cx, |all, cx| all.set(Some(second), cx));
        main.update(cx, |main, cx| {
            let mut session = main.session().clone();
            session.connection = Some("other".into());
            main.set_session(session, cx);
        });
    });
    cx.run_until_parked();
    assert_eq!(pending(cx, &main), (true, 0));
    // The temporary table belongs to the first session
    script(cx, window, "select to_regclass('pg_temp.t') is null");
    assert_eq!(rows(cx, &main), [["Bool(true)"]]);
    cx.update_window(window, |_, window, cx| {
        main.update(cx, |main, cx| main.open(Source::New(1), window, cx));
    })
    .unwrap();
    cx.run_until_parked();
    // Each script has its own results
    assert_eq!(rows(cx, &main), [["Int(2)"]]);
    assert_eq!(pending(cx, &main), (true, 1));
    let name = cx.update(|cx| connection::active(cx).map(|a| a.name.clone()));
    assert_eq!(name.as_deref(), Some("local"));
    script(cx, window, "select count(*) from t");
    assert_eq!(rows(cx, &main), [["Int(3)"]]);
    dispatch(cx, window, commands::Rollback);

    // The SQL terminal keeps the answers of its tab as text
    dispatch(cx, window, commands::SqlTerminal);
    script(
        cx,
        window,
        "select 7 as seven;\ndelete from t where id = -1;",
    );
    let text = cx.update(|cx| {
        let editor = MainWindow::active_editor(cx).unwrap();
        editor.read(cx).terminal_text().map(str::to_owned)
    });
    let text = text.expect("the terminal is on");
    assert!(text.contains("seven|\n-----+\n7    |\n"), "{text}");
    assert!(text.contains("Updated rows: 0"), "{text}");
    dispatch(cx, window, commands::SqlTerminal);
    dispatch(cx, window, commands::Rollback);

    // The panels of a result ask the same connection
    script(
        cx,
        window,
        "create temporary table parent(id int primary key, name text);\n\
         create temporary table child(n int primary key, parent int references parent);\n\
         insert into parent values (1, 'one'), (2, 'two');\n\
         insert into child values (10, 2);\n\
         select * from child;",
    );
    let view = cx.update(|cx| main.read(cx).result_views(cx).remove(0));
    cx.update(|cx| {
        let grid = view.read(cx).grid().unwrap().clone();
        grid.update(cx, |grid, cx| {
            grid.update(cx, |d| d.grid.select(Place { row: 0, column: 0 }))
        });
        Area::toggle("references", cx);
    });
    // the keys are read with one drawing, the rows with the next
    for _ in 0..3 {
        cx.update_window(window, |_, window, cx| window.draw(cx).clear(cx))
            .unwrap();
        cx.run_until_parked();
    }
    let answer = |cx: &mut TestAppContext, panel: &'static str, sql: &str| {
        let asked = cx.update(|cx| view.update(cx, |view, cx| view.side(panel, sql.into(), cx)));
        cx.run_until_parked();
        let asked = asked.or_else(|| {
            cx.update(|cx| view.update(cx, |view, cx| view.side(panel, sql.into(), cx)))
        });
        let rows = asked.expect("an answer").expect("rows").rows;
        rows.iter()
            .map(|row| row.iter().map(|v| format!("{v:?}")).collect::<Vec<_>>())
            .collect::<Vec<_>>()
    };
    let found = cx.update(|cx| {
        view.update(cx, |view, cx| {
            let sql = "SELECT * FROM parent WHERE (\"id\" = 2) LIMIT 200";
            view.side("references.rows", sql.into(), cx)
        })
    });
    let found = found.expect("the panel has asked").expect("rows");
    assert_eq!(found.rows, [[Value::Int(2), Value::Text("two".into())]]);
    let grouped = answer(
        cx,
        "grouping",
        "SELECT parent, count(*) FROM child GROUP BY 1",
    );
    assert_eq!(grouped, [["Int(2)", "Int(1)"]]);
    cx.update(|cx| Area::toggle("references", cx));

    // The dictionary of the foreign key of the selected cell, the current value first
    cx.update(|cx| {
        let grid = view.read(cx).grid().unwrap().clone();
        grid.update(cx, |grid, cx| {
            grid.update(cx, |d| d.grid.select(Place { row: 0, column: 1 }))
        });
        Area::toggle("dictionary", cx);
    });
    for _ in 0..3 {
        cx.update_window(window, |_, window, cx| window.draw(cx).clear(cx))
            .unwrap();
        cx.run_until_parked();
    }
    let sql = "SELECT \"id\"::text, \"name\"::text FROM parent \
               ORDER BY \"id\"::text IS DISTINCT FROM '2', \"id\" LIMIT 200";
    let found = cx.update(|cx| {
        view.update(cx, |view, cx| {
            view.side("dictionary.values", sql.into(), cx)
        })
    });
    let found = found.expect("the panel has asked").expect("rows");
    let text = |v: &str| Value::Text(v.into());
    assert_eq!(
        found.rows,
        [[text("2"), text("two")], [text("1"), text("one")]]
    );
    // and the table of the result names the keys
    for _ in 0..3 {
        cx.update_window(window, |_, window, cx| window.draw(cx).clear(cx))
            .unwrap();
        cx.run_until_parked();
    }
    cx.update(|cx| {
        let grid = view.read(cx).grid().unwrap().clone();
        let labels = &grid.read(cx).state.read(cx).delegate().grid.labels;
        assert_eq!(labels[&1]["2"], "two");
    });
    cx.update(|cx| Area::toggle("dictionary", cx));
    dispatch(cx, window, commands::Rollback);

    // A cell of an enum type offers the labels of the type
    script(
        cx,
        window,
        "create type pg_temp.mood as enum ('sad', 'ok');\n\
         create temporary table feel(m pg_temp.mood);\n\
         insert into feel values ('ok');\n\
         select * from feel;",
    );
    let view = cx.update(|cx| main.read(cx).result_views(cx).pop().unwrap());
    cx.update(|cx| {
        let grid = view.read(cx).grid().unwrap().clone();
        grid.update(cx, |grid, cx| {
            grid.update(cx, |d| d.grid.select(Place { row: 0, column: 0 }))
        });
        Area::toggle("dictionary", cx);
    });
    for _ in 0..3 {
        cx.update_window(window, |_, window, cx| window.draw(cx).clear(cx))
            .unwrap();
        cx.run_until_parked();
    }
    let sql = "SELECT e.enumlabel::text FROM pg_catalog.pg_attribute a \
               JOIN pg_catalog.pg_type t ON t.oid = a.atttypid \
               JOIN pg_catalog.pg_enum e \
               ON e.enumtypid = CASE t.typtype WHEN 'd' THEN t.typbasetype ELSE t.oid END \
               WHERE a.attrelid = pg_catalog.to_regclass('feel') AND a.attname = 'm' \
               ORDER BY e.enumsortorder";
    let found = cx.update(|cx| {
        view.update(cx, |view, cx| {
            view.side("dictionary.values", sql.into(), cx)
        })
    });
    let found = found.expect("the panel has asked").expect("rows");
    let label = |v: &str| [Value::Text(v.into())];
    assert_eq!(found.rows, [label("sad"), label("ok")]);
    cx.update(|cx| Area::toggle("dictionary", cx));
    dispatch(cx, window, commands::Rollback);

    script(cx, window, "select * from t order by id");
    // "Generate SQL" writes the statements of the selected rows into a new script
    cx.update(|cx| {
        let view = main.read(cx).result_views(cx).pop().unwrap();
        let grid = view.read(cx).grid().unwrap().clone();
        grid.update(cx, |grid, cx| {
            grid.update(cx, |d| d.grid.select(Place { row: 0, column: 1 }))
        });
        view.update(cx, |_, cx| {
            cx.emit(results::ResultsEvent::Generate(Generate::Update))
        });
    });
    cx.run_until_parked();
    let written = cx.update(|cx| {
        let editor = MainWindow::active_editor(cx).expect("a new script");
        editor.read(cx).text(cx)
    });
    assert!(
        written.starts_with("UPDATE ")
            && written.contains("\nSET v=")
            && written.ends_with("\nWHERE id=1;"),
        "{written}"
    );
    // All rows are counted without reading them
    script(cx, window, "select * from generate_series(1, 450)");
    cx.update(|cx| {
        let view = main.read(cx).result_views(cx).pop().unwrap();
        view.update(cx, |view, cx| view.count_rows(cx));
    });
    cx.run_until_parked();
    let status = cx.update(|cx| {
        let view = main.read(cx).result_views(cx).pop().unwrap();
        view.read(cx).status(cx).to_string()
    });
    assert!(status.contains("200+ · total 450"), "{status}");

    // With manual commit a script which fails is rolled back, as the settings say by default
    script(cx, window, "create temporary table u(id int)");
    dispatch(cx, window, commands::ManualCommit);
    script(cx, window, "insert into u values (10);\nselect 1/0;");
    assert_eq!(pending(cx, &main), (true, 0));
    script(cx, window, "select count(*) from u");
    assert_eq!(rows(cx, &main), [["Int(0)"]]);
    dispatch(cx, window, commands::Rollback);
    dispatch(cx, window, commands::AutoCommit);

    // "@export" opens the dialog of the export for the next statement
    script(cx, window, "@export {\"type\": \"csv\"}\nselect * from u");
    let form = cx.update(|cx| main.read(cx).export_form());
    assert!(form.is_some());
    press(cx, window, "escape");

    // The level of the next transactions is changed from the toolbar
    dispatch(cx, window, commands::RepeatableRead);
    script(cx, window, "show transaction_isolation");
    assert_eq!(rows(cx, &main), [["Text(\"repeatable read\")"]]);
    dispatch(cx, window, commands::ReadCommitted);

    // Inside a transaction the rows of a cursor are read in place of its name
    script(
        cx,
        window,
        "create function pg_temp.cur() returns refcursor language plpgsql as $$\n\
         declare c refcursor := 'c1';\n\
         begin open c for select 1 as a, 'x\"y' as b, null::int as n; return c; end $$;",
    );
    dispatch(cx, window, commands::ManualCommit);
    script(cx, window, "select pg_temp.cur()");
    let cursor = format!("{:?}", rows(cx, &main));
    for part in ["a", "1", "x", "null"] {
        assert!(cursor.contains(part), "{cursor}");
    }
    assert!(!cursor.contains("c1"), "{cursor}");
    dispatch(cx, window, commands::Rollback);
    dispatch(cx, window, commands::AutoCommit);

    // A table without a primary key is written by its virtual key, and colored by its rules
    script(
        cx,
        window,
        "create temporary table nk(a int, v text);\n\
         insert into nk values (1, 'x'), (2, 'y');\n\
         select * from nk order by a;",
    );
    cx.update(|cx| {
        let view = main.read(cx).result_views(cx).pop().unwrap();
        let key = results::VirtualAction::Key(vec!["a".into()]);
        let color = results::VirtualAction::Color(bobr_workspace::virtual_model::Color {
            column: "v".into(),
            operator: "EQUALS".into(),
            values: vec!["y".into()],
            single_column: false,
            background: Some((255, 80, 80)),
            foreground: None,
            range: false,
            background2: None,
            foreground2: None,
        });
        view.update(cx, |_, cx| {
            cx.emit(results::ResultsEvent::Virtual(key));
            cx.emit(results::ResultsEvent::Virtual(color));
        });
    });
    cx.run_until_parked();
    let grid = cx.update(|cx| {
        let view = main.read(cx).result_views(cx).pop().unwrap();
        view.read(cx).grid().unwrap().clone()
    });
    let colors = cx.update(|cx| grid.read(cx).state.read(cx).delegate().colors.len());
    assert_eq!(colors, 1);
    cx.update(|cx| {
        let view = main.read(cx).result_views(cx).pop().unwrap();
        grid.update(cx, |grid, cx| {
            grid.update(cx, |d| {
                let id = d.grid.table.order()[0];
                d.grid.table.set(id, 1, Value::Text("z".into())).unwrap();
            })
        });
        view.update(cx, |_, cx| {
            cx.emit(results::ResultsEvent::Save { commit: false })
        });
    });
    cx.run_until_parked();
    dispatch(
        cx,
        window,
        gpui_kit::base::actions::Confirm { secondary: false },
    );
    cx.executor()
        .advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    script(cx, window, "select v from nk order by a");
    assert_eq!(rows(cx, &main), [["Text(\"z\")"], ["Text(\"y\")"]]);

    // The filter settings of a table are kept, and stripes follow the groups of a column
    script(cx, window, "select * from nk");
    let view = cx.update(|cx| main.read(cx).result_views(cx).pop().unwrap());
    cx.update_window(window, |_, window, cx| {
        view.update(cx, |view, cx| {
            view.set_column(0, true, Some(true), "", window, cx);
            view.apply_settings(window, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();
    cx.update(|cx| {
        view.update(cx, |_, cx| {
            let stripes = results::VirtualAction::Stripes(vec!["v".into()]);
            cx.emit(results::ResultsEvent::Virtual(stripes));
        });
    });
    cx.run_until_parked();
    script(cx, window, "select v from nk");
    script(cx, window, "select * from nk");
    assert_eq!(rows(cx, &main)[0], ["Int(2)", "Text(\"y\")"]);

    // A value of which a page brings the beginning is read whole by the primary key
    script(
        cx,
        window,
        "create temporary table big(id int primary key, t text, b bytea);\n\
         insert into big select 1, repeat('я😀', 1600000), \
         decode(repeat('ab', 2500000), 'hex');\n\
         select * from big;",
    );
    for (column, length) in [(1, 1_600_000 * 6), (2, 2_500_000)] {
        let (view, grid) = cx.update(|cx| {
            let view = main.read(cx).result_views(cx).pop().unwrap();
            let grid = view.read(cx).grid().unwrap().clone();
            (view, grid)
        });
        let row = cx.update(|cx| {
            grid.update(cx, |grid, cx| {
                cx.notify();
                grid.state.update(cx, |d, cx| {
                    cx.notify();
                    let delegate = d.delegate_mut();
                    delegate.grid.select(Place { row: 0, column });
                    delegate.grid.table.order()[0]
                })
            })
        });
        cx.run_until_parked();
        let truncated = cx.update(|cx| layout::value::selected(cx).map(|d| d.truncated));
        assert_eq!(truncated, Some(true), "column {column}");
        cx.update(|cx| {
            grid.update(cx, |_, cx| {
                cx.emit(bobr_ui::grid::GridEvent::LoadValue { row, column })
            })
        });
        cx.run_until_parked();
        let (truncated, loaded) = cx.update(|cx| {
            let draft = layout::value::selected(cx).unwrap();
            (draft.truncated, draft.bytes().len())
        });
        assert_eq!((truncated, loaded), (false, length), "column {column}");
        drop(view);
    }

    // the fields of composite values are columns of their own, also of a composite inside one
    let schema = format!("nested_{}", std::process::id());
    script(
        cx,
        window,
        &format!(
            "create schema {schema};\n\
             create type {schema}.street as (name text, number int);\n\
             create type {schema}.address as (city text, street {schema}.street);\n\
             create table {schema}.person(id int primary key, home {schema}.address);\n\
             insert into {schema}.person values (1, row('Almaty', row('Abai, 1', 7))), (2, null);\n\
             select * from {schema}.person order by id;"
        ),
    );
    cx.run_until_parked();
    let (names, first, second) = cx.update(|cx| {
        let view = main.read(cx).result_views(cx).pop().unwrap();
        let grid = view.read(cx).grid().unwrap().clone();
        let grid = &grid.read(cx).state.read(cx).delegate().grid;
        let row = |at: usize| {
            let values = grid.row(grid.table.order()[at]).unwrap();
            let shown = grid.columns.visible();
            let text = |&c: &usize| values[c].text().unwrap_or_default();
            shown.iter().skip(2).map(text).collect::<Vec<_>>()
        };
        let shown = grid.columns.visible();
        let names: Vec<String> = shown
            .iter()
            .map(|&c| grid.columns.names[c].clone())
            .collect();
        (names, row(0), row(1))
    });
    assert_eq!(
        names,
        [
            "id",
            "home",
            "home.city",
            "home.street",
            "home.street.name",
            "home.street.number"
        ]
    );
    assert_eq!(first, ["Almaty", "(\"Abai, 1\",7)", "Abai, 1", "7"]);
    assert_eq!(second, ["", "", "", ""]);

    dispatch(cx, window, commands::Disconnect);
    assert_eq!(pending(cx, &main), (false, 0));
}
