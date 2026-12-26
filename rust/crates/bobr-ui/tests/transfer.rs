//! Export and import through the dialogs, on a real database. The environment is that of
//! `console.rs`.

use std::fs;

use bobr_catalog::ObjectKind;
use bobr_ui::connection::{self, Java};
use bobr_ui::layout::{self, MainWindow, Source, commands, data::Data};
use bobr_ui::objects::ObjectRef;
use bobr_ui::results::ResultsEvent;
use bobr_ui::transfer::Load;
use bobr_ui::transfer::export::Scope;
use gpui_kit::prelude::*;
use gpui_kit::{Entity, TestAppContext, px, size};

fn emit(cx: &mut TestAppContext, main: &Entity<MainWindow>, event: ResultsEvent) {
    cx.update(|cx| {
        let view = main.read(cx).result_views(cx).pop().expect("the results");
        view.update(cx, |_, cx| cx.emit(event));
    });
    cx.run_until_parked();
}

#[gpui_kit::test]
#[ignore = "needs a JDBC worker and a PostgreSQL server, see console.rs"]
fn a_result_is_exported_and_imported_again(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    cx.update(|cx| {
        bobr_ui::init(cx);
        layout::init(cx);
    });
    let port = std::env::var("BOBR_PG_PORT").unwrap_or_else(|_| "5432".into());
    let user = std::env::var("BOBR_PG_USER").expect("BOBR_PG_USER");
    let root = std::env::temp_dir().join(format!("bobr-transfer-{}", Data::buffer_id()));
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
    let profile = profiles.iter().find(|p| p.id == "p1").unwrap().clone();
    let second = profiles.iter().find(|p| p.id == "p2").unwrap().clone();
    let java = Java::from_environment(data.root());
    let mut main = None;
    let window = cx.open_window(size(px(1200.), px(800.)), |window, cx| {
        let view = cx.new(|cx| MainWindow::new(data, window, cx));
        main = Some(view.clone());
        gpui_kit::base::Root::new(view, window, cx)
    });
    let (window, main): (gpui_kit::AnyWindowHandle, _) = (window.into(), main.unwrap());
    cx.run_until_parked();
    cx.update_window(window, |_, window, cx| {
        main.update(cx, |main, cx| main.open(Source::New(1), window, cx));
    })
    .unwrap();
    cx.run_until_parked();
    let other = connection::open(&java, &second, None, 2).expect("a connection");
    let active = connection::open(&java, &profile, None, 1).expect("a connection");
    cx.update(|cx| {
        connection::global(cx).update(cx, |all, cx| {
            all.set(Some(other), cx);
            all.set(Some(active), cx);
        });
        main.update(cx, |main, cx| {
            let mut session = main.session().clone();
            session.connection = Some("local".into());
            main.set_session(session, cx);
        });
    });
    cx.run_until_parked();

    let script = |cx: &mut TestAppContext, text: &str| {
        cx.simulate_keystrokes(window, "secondary-a");
        cx.simulate_input(window, text);
        cx.run_until_parked();
        cx.update_window(window, |_, window, cx| {
            window.dispatch_action(Box::new(commands::ExecuteScript), cx);
        })
        .unwrap();
        cx.run_until_parked();
    };
    let rows = |cx: &mut TestAppContext| {
        cx.update(|cx| {
            let view = main.read(cx).result_views(cx).pop().expect("the results");
            let grid = view.read(cx).grid().expect("a result").clone();
            let grid = &grid.read(cx).state.read(cx).delegate().grid;
            (0..grid.rows())
                .map(|row| {
                    let id = grid.table.order()[row];
                    format!("{:?}", grid.table.row(id).expect("a loaded row"))
                })
                .collect::<Vec<_>>()
        })
    };

    script(
        cx,
        "create temporary table src(id int primary key, v text, n numeric, b bytea);\n\
         create temporary table dst(like src including all);\n\
         insert into src select i, 'row,\"' || i, i / 8.0, '\\x00ff' from generate_series(1, 2500) i;\n\
         insert into src values (0, '', null, null);\n\
         select * from src order by id;",
    );
    let source = rows(cx);

    // Only the loaded rows, then all of them by running the query again
    let csv = root.join("out.csv");
    for (scope, lines) in [(Scope::Loaded, source.len() + 1), (Scope::Query, 2502)] {
        emit(cx, &main, ResultsEvent::Export);
        let form = cx.update(|cx| main.read(cx).export_form().expect("the dialog"));
        cx.update_window(window, |_, window, cx| {
            form.update(cx, |form, cx| {
                form.set_path(&csv.to_string_lossy(), window, cx);
                form.set_scope(scope, cx);
                form.start(cx);
            });
        })
        .unwrap();
        cx.run_until_parked();
        let report = cx.update(|cx| form.read(cx).report().map(str::to_owned));
        if scope == Scope::Query {
            // the file of the first run is not replaced without asking
            assert!(
                report.as_deref().is_some_and(|r| r.contains("out.csv")),
                "{report:?}"
            );
            assert_eq!(
                fs::read_to_string(&csv).unwrap().lines().count(),
                source.len() + 1
            );
            fs::remove_file(&csv).unwrap();
            cx.update_window(window, |_, window, cx| {
                gpui_kit::component::WindowExt::close_dialog(window, cx)
            })
            .unwrap();
            emit(cx, &main, ResultsEvent::Export);
            let form = cx.update(|cx| main.read(cx).export_form().expect("the dialog"));
            cx.update_window(window, |_, window, cx| {
                form.update(cx, |form, cx| {
                    form.set_path(&csv.to_string_lossy(), window, cx);
                    form.set_scope(scope, cx);
                    form.start(cx);
                });
            })
            .unwrap();
            cx.run_until_parked();
        }
        assert_eq!(fs::read_to_string(&csv).unwrap().lines().count(), lines);
        cx.update_window(window, |_, window, cx| {
            gpui_kit::component::WindowExt::close_dialog(window, cx)
        })
        .unwrap();
        cx.run_until_parked();
    }

    // The export of all rows is saved as a task, which keeps the statement and the settings
    emit(cx, &main, ResultsEvent::Export);
    let form = cx.update(|cx| main.read(cx).export_form().expect("the dialog"));
    cx.update_window(window, |_, window, cx| {
        form.update(cx, |form, cx| form.save_task("rows", cx));
        gpui_kit::component::WindowExt::close_dialog(window, cx);
    })
    .unwrap();
    cx.run_until_parked();
    let tasks = fs::read_to_string(root.join("tasks.json")).unwrap();
    assert!(
        tasks.contains("\"export\"") && tasks.contains("select * from src"),
        "{tasks}"
    );

    // To the clipboard instead of a file
    emit(cx, &main, ResultsEvent::Export);
    let form = cx.update(|cx| main.read(cx).export_form().expect("the dialog"));
    cx.update_window(window, |_, window, cx| {
        form.update(cx, |form, cx| {
            form.set_clipboard(true, cx);
            form.set_scope(Scope::Loaded, cx);
            form.start(cx);
        });
        gpui_kit::component::WindowExt::close_dialog(window, cx);
    })
    .unwrap();
    cx.run_until_parked();
    let copied = cx.update(|cx| cx.read_from_clipboard().and_then(|item| item.text()));
    let lines = copied.expect("the text").lines().count();
    assert_eq!(lines, source.len() + 1);

    // A column can be left out, and "Open with" writes a file of its own and opens it
    emit(cx, &main, ResultsEvent::OpenWith("CSV"));
    cx.run_until_parked();
    let opened = cx.opened_path().expect("a file is opened");
    let text = fs::read_to_string(&opened).unwrap();
    assert_eq!(text.lines().count(), source.len() + 1);
    cx.update_window(window, |_, window, cx| {
        gpui_kit::component::WindowExt::close_dialog(window, cx);
    })
    .unwrap();
    emit(cx, &main, ResultsEvent::Export);
    let form = cx.update(|cx| main.read(cx).export_form().expect("the dialog"));
    let narrow = root.join("narrow.csv");
    cx.update_window(window, |_, window, cx| {
        form.update(cx, |form, cx| {
            form.set_path(&narrow.to_string_lossy(), window, cx);
            form.set_scope(Scope::Query, cx);
            form.set_column("v", false, cx);
            form.set_column("b", false, cx);
            form.start(cx);
        });
        gpui_kit::component::WindowExt::close_dialog(window, cx);
    })
    .unwrap();
    cx.run_until_parked();
    let text = fs::read_to_string(&narrow).unwrap();
    assert!(text.starts_with("\"id\",\"n\"\n"), "{}", &text[..40]);

    // "Export from query" opens the dialog for the statement at the cursor without running it
    cx.update_window(window, |_, window, cx| {
        window.dispatch_action(Box::new(bobr_ui::layout::commands::ExportQuery), cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update(|cx| assert!(main.read(cx).export_form().is_some()));
    cx.update_window(window, |_, window, cx| {
        gpui_kit::component::WindowExt::close_dialog(window, cx);
    })
    .unwrap();

    // Settings of CSV: another delimiter, every value quoted
    emit(cx, &main, ResultsEvent::Export);
    let form = cx.update(|cx| main.read(cx).export_form().expect("the dialog"));
    cx.update_window(window, |_, window, cx| {
        form.update(cx, |form, cx| {
            form.set_property("delimiter", ";", window, cx);
            form.set_property("quoteStrategy", "all", window, cx);
            form.set_clipboard(true, cx);
            form.set_scope(Scope::Loaded, cx);
            form.start(cx);
            form.set_property("delimiter", "", window, cx);
            form.set_property("quoteStrategy", "disabled", window, cx);
        });
        gpui_kit::component::WindowExt::close_dialog(window, cx);
    })
    .unwrap();
    cx.run_until_parked();
    let copied = cx.update(|cx| cx.read_from_clipboard().and_then(|item| item.text()));
    let copied = copied.expect("the text");
    assert!(copied.starts_with("\"id\";\"v\";"), "{}", &copied[..40]);

    // The form of numbers, and long texts in files of their own
    let values = root.join("values.csv");
    emit(cx, &main, ResultsEvent::Export);
    let form = cx.update(|cx| main.read(cx).export_form().expect("the dialog"));
    cx.update_window(window, |_, window, cx| {
        form.update(cx, |form, cx| {
            form.set_path(&values.to_string_lossy(), window, cx);
            form.set_property("decimalSeparator", ",", window, cx);
            form.set_large_to_files(true, cx);
            form.set_scope(Scope::Loaded, cx);
            form.start(cx);
            form.set_property("decimalSeparator", "", window, cx);
            form.set_large_to_files(false, cx);
        });
        gpui_kit::component::WindowExt::close_dialog(window, cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert_eq!(
        fs::read_to_string(&values).unwrap().lines().count(),
        source.len() + 1
    );

    // Another format, kept as a template which brings it back
    let json = root.join("out.json");
    for save in [true, false] {
        emit(cx, &main, ResultsEvent::Export);
        let form = cx.update(|cx| main.read(cx).export_form().expect("the dialog"));
        cx.update_window(window, |_, window, cx| {
            form.update(cx, |form, cx| {
                if save {
                    form.choose_format("JSON", window, cx);
                    form.save_template("as json", cx);
                } else {
                    form.choose_format("CSV", window, cx);
                    form.apply_template("as json", window, cx);
                    form.set_path(&json.to_string_lossy(), window, cx);
                    form.set_scope(Scope::Loaded, cx);
                    form.start(cx);
                }
            });
            if save {
                gpui_kit::component::WindowExt::close_dialog(window, cx);
            }
        })
        .unwrap();
        cx.run_until_parked();
    }
    let written: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&json).expect("the JSON file")).unwrap();
    assert_eq!(
        written["export"].as_array().map(Vec::len),
        Some(source.len())
    );
    cx.update_window(window, |_, window, cx| {
        gpui_kit::component::WindowExt::close_dialog(window, cx)
    })
    .unwrap();
    cx.run_until_parked();

    // Into the second table, through its dialog
    cx.update_window(window, |_, window, cx| {
        main.update(cx, |main, cx| {
            let table = ObjectRef::new(ObjectKind::Table, "pg_temp", "dst");
            main.transfer_table(table, true, window, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();
    let form = cx.update(|cx| main.read(cx).import_form().expect("the dialog"));
    cx.update_window(window, |_, window, cx| {
        form.update(cx, |form, cx| {
            form.set_path(&csv.to_string_lossy(), window, cx);
            form.read(cx);
            form.start(cx);
        });
    })
    .unwrap();
    cx.run_until_parked();
    let report = cx.update(|cx| form.read(cx).report().map(str::to_owned));
    assert!(
        report.as_deref().is_some_and(|r| r.contains("2501")),
        "{report:?}"
    );
    cx.update_window(window, |_, window, cx| {
        gpui_kit::component::WindowExt::close_dialog(window, cx)
    })
    .unwrap();
    // The same file into a new table, whose types are taken from the values
    cx.update_window(window, |_, window, cx| {
        main.update(cx, |main, cx| {
            let table = ObjectRef::new(ObjectKind::Table, "pg_temp", "dst");
            main.transfer_table(table, true, window, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();
    let form = cx.update(|cx| main.read(cx).import_form().expect("the dialog"));
    cx.update_window(window, |_, window, cx| {
        form.update(cx, |form, cx| {
            form.set_path(&csv.to_string_lossy(), window, cx);
            form.read(cx);
            form.save_task("load src", cx);
            form.save_template("mine", cx);
            form.apply_template("mine", window, cx);
            form.set_new_table("made_from_file", window, cx);
            form.start(cx);
        });
    })
    .unwrap();
    cx.run_until_parked();
    let report = cx.update(|cx| form.read(cx).report().map(str::to_owned));
    assert!(
        report.as_deref().is_some_and(|r| r.contains("2501")),
        "{report:?}"
    );
    cx.update_window(window, |_, window, cx| {
        gpui_kit::component::WindowExt::close_dialog(window, cx)
    })
    .unwrap();
    cx.run_until_parked();
    // the import was saved as a task first, with the columns by their names in the file
    let kept = fs::read_to_string(root.join("tasks.json")).unwrap();
    assert!(
        kept.contains("\"load src\"") && kept.contains("\"from\": \"id\""),
        "{kept}"
    );
    script(
        cx,
        "select count(*) from pg_temp.made_from_file where pg_typeof(id) = 'int8'::regtype \
         and pg_typeof(n) = 'numeric'::regtype;",
    );
    assert_eq!(rows(cx), ["[Int(2501)]"]);
    script(
        cx,
        "select count(*) from (select * from src except select * from dst) d;",
    );
    assert_eq!(rows(cx), ["[Int(0)]"]);

    // All rows of a query into a table of the other connection, which has a session of its own
    let copy = format!("bobr_copy_{}", std::process::id());
    script(
        cx,
        &format!(
            "create table {copy}(like src including all);\n\
             select * from src order by id;"
        ),
    );
    emit(cx, &main, ResultsEvent::Export);
    let form = cx.update(|cx| main.read(cx).export_form().expect("the dialog"));
    cx.update_window(window, |_, window, cx| {
        form.update(cx, |form, cx| {
            form.choose_table("other", &format!("public.{copy}"), window, cx);
            form.set_scope(Scope::Query, cx);
            form.start(cx);
        });
    })
    .unwrap();
    cx.run_until_parked();
    let report = cx.update(|cx| form.read(cx).report().map(str::to_owned));
    assert!(
        report.as_deref().is_some_and(|r| r.contains("2501")),
        "{report:?}"
    );
    cx.update_window(window, |_, window, cx| {
        gpui_kit::component::WindowExt::close_dialog(window, cx)
    })
    .unwrap();
    cx.run_until_parked();
    script(
        cx,
        &format!(
            "select count(*) from ((table src except table {copy}) union all \
             (table {copy} except table src)) d;"
        ),
    );
    assert_eq!(rows(cx), ["[Int(0)]"]);
    // Once more into the full table: the changed rows are put back by their keys
    script(
        cx,
        &format!("update {copy} set v = 'changed' where id < 100;"),
    );
    cx.update_window(window, |_, window, cx| {
        window.dispatch_action(
            Box::new(gpui_kit::base::actions::Confirm { secondary: false }),
            cx,
        );
    })
    .unwrap();
    cx.run_until_parked();
    script(cx, "select * from src order by id;");
    emit(cx, &main, ResultsEvent::Export);
    let form = cx.update(|cx| main.read(cx).export_form().expect("the dialog"));
    cx.update_window(window, |_, window, cx| {
        form.update(cx, |form, cx| {
            form.choose_table("other", &format!("public.{copy}"), window, cx);
            let duplicates = bobr_transfer::database::Duplicates::Update;
            form.set_load(
                Load {
                    truncate: false,
                    duplicates,
                },
                cx,
            );
            form.set_scope(Scope::Query, cx);
            form.start(cx);
        });
    })
    .unwrap();
    cx.run_until_parked();
    let report = cx.update(|cx| form.read(cx).report().map(str::to_owned));
    assert!(
        report.as_deref().is_some_and(|r| r.contains("2501")),
        "{report:?}"
    );
    cx.update_window(window, |_, window, cx| {
        gpui_kit::component::WindowExt::close_dialog(window, cx)
    })
    .unwrap();
    cx.run_until_parked();
    script(
        cx,
        &format!("select count(*) from {copy} where v = 'changed';"),
    );
    assert_eq!(rows(cx), ["[Int(0)]"]);

    // A table which is not there is created by the statement the dialog shows
    let made = format!("{copy}_made");
    script(cx, "select * from src order by id;");
    emit(cx, &main, ResultsEvent::Export);
    let form = cx.update(|cx| main.read(cx).export_form().expect("the dialog"));
    cx.update_window(window, |_, window, cx| {
        form.update(cx, |form, cx| {
            form.choose_table("other", &format!("public.{made}"), window, cx);
            form.set_create(true, cx);
            form.set_renames("b=, v=title", window, cx);
            form.set_scope(Scope::Query, cx);
            form.start(cx);
        });
    })
    .unwrap();
    cx.run_until_parked();
    let report = cx.update(|cx| form.read(cx).report().map(str::to_owned));
    assert!(
        report.as_deref().is_some_and(|r| r.contains("2501")),
        "{report:?}"
    );
    cx.update_window(window, |_, window, cx| {
        gpui_kit::component::WindowExt::close_dialog(window, cx)
    })
    .unwrap();
    cx.run_until_parked();
    script(
        cx,
        &format!(
            "select count(*) from ((select id, v, n from src except select id, title, n from {made}) \
             union all (select id, title, n from {made} except select id, v, n from src)) d;"
        ),
    );
    assert_eq!(rows(cx), ["[Int(0)]"]);
    // Two tables of a schema in one run, each to a file named after it
    let pattern = root.join("all_${table}.csv");
    cx.update_window(window, |_, window, cx| {
        let table = ObjectRef::new(ObjectKind::Table, "public", &copy);
        main.update(cx, |main, cx| {
            main.transfer_table(table, false, window, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();
    let form = cx.update(|cx| main.read(cx).export_form().expect("the dialog"));
    cx.update_window(window, |_, window, cx| {
        form.update(cx, |form, cx| {
            form.choose_format("CSV", window, cx);
            form.set_path(&pattern.to_string_lossy(), window, cx);
            form.set_also(&made, window, cx);
            form.start(cx);
        });
        gpui_kit::component::WindowExt::close_dialog(window, cx);
    })
    .unwrap();
    cx.run_until_parked();
    for table in [&copy, &made] {
        let file = root.join(format!("all_{table}.csv"));
        let written = fs::read_to_string(file).expect("a file of the table");
        assert_eq!(written.lines().count(), 2502, "{table}");
    }

    script(cx, &format!("drop table {made};"));
    cx.update_window(window, |_, window, cx| {
        window.dispatch_action(
            Box::new(gpui_kit::base::actions::Confirm { secondary: false }),
            cx,
        );
    })
    .unwrap();
    cx.run_until_parked();

    // dropping a table asks first
    script(cx, &format!("drop table {copy};"));
    cx.update_window(window, |_, window, cx| {
        window.dispatch_action(
            Box::new(gpui_kit::base::actions::Confirm { secondary: false }),
            cx,
        );
    })
    .unwrap();
    cx.run_until_parked();
    fs::remove_dir_all(root).unwrap();
}
