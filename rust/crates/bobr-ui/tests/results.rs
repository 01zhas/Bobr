//! The filter settings and hints of the result panel, and a change sent back from the Value
//! panel.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use bobr_data::{Table, Value};
use bobr_ui::grid::{Grid, GridView, Place};
use bobr_ui::layout::value::ValuePanel;
use bobr_ui::results::colors;
use bobr_ui::results::panels::{Area, Rows};
use bobr_ui::results::{ResultsEvent, ResultsView, condition, hints, value_condition};
use bobr_workspace::virtual_model::Color;
use gpui_kit::prelude::*;
use gpui_kit::{AnyWindowHandle, Entity, Focusable as _, TestAppContext, px, size};

#[test]
fn conditions_of_columns() {
    assert_eq!(condition(&[("a", ""), ("b", " ")]), "");
    assert_eq!(
        condition(&[("a", "> 10"), ("b\"c", "'x'"), ("d", "is null")]),
        "(\"a\" > 10\n) AND (\"b\"\"c\" = 'x'\n) AND (\"d\" is null\n)"
    );
    // a value which only begins like a word of SQL is a value
    assert_eq!(condition(&[("a", "index_1")]), "(\"a\" = index_1\n)");
}

#[test]
fn hints_of_the_last_word() {
    let columns = ["name".to_owned(), "Note".to_owned()];
    let found = hints("id > 1 and n", &columns);
    assert_eq!(
        found,
        [
            ("name".to_owned(), "id > 1 and name ".to_owned()),
            ("Note".to_owned(), "id > 1 and \"Note\" ".to_owned()),
            ("NOT".to_owned(), "id > 1 and NOT ".to_owned()),
        ]
    );
    assert!(hints("name = 'n", &columns).is_empty());
    assert!(hints("id > 1 ", &columns).is_empty());
}

fn rows() -> Grid {
    let mut table = Table::new(2, usize::MAX);
    let row = |n: i64, text: &str| vec![Value::Int(n), Value::Text(text.to_owned())];
    assert!(table.append(vec![row(2, "two"), row(1, "one")]).is_ok());
    Grid::new(table, vec!["n".to_owned(), "text".to_owned()])
}

type Events = Rc<RefCell<Vec<ResultsEvent>>>;

fn open(cx: &mut TestAppContext) -> (AnyWindowHandle, Entity<ResultsView>, Events) {
    cx.update(bobr_ui::init);
    let events = Events::default();
    let seen = events.clone();
    let mut view = None;
    let window = cx.open_window(size(px(900.), px(600.)), |window, cx| {
        let results = cx.new(|cx| ResultsView::new(window, cx));
        cx.subscribe(&results, move |_, _, event: &ResultsEvent, _| {
            seen.borrow_mut().push(event.clone());
        })
        .detach();
        view = Some(results.clone());
        gpui_kit::base::Root::new(results, window, cx)
    });
    (window.into(), view.unwrap(), events)
}

fn show(
    cx: &mut TestAppContext,
    window: AnyWindowHandle,
    results: &Entity<ResultsView>,
) -> Entity<GridView> {
    let grid = cx
        .update_window(window, |_, window, cx| {
            results.update(cx, |view, cx| {
                view.show(rows(), Duration::ZERO, false, window, cx)
            })
        })
        .unwrap();
    cx.run_until_parked();
    grid
}

fn first_cell(cx: &mut TestAppContext, grid: &Entity<GridView>) -> (Vec<usize>, String) {
    cx.update(|cx| {
        let grid = &grid.read(cx).state.read(cx).delegate().grid;
        let (row, column) = grid.cell(Place { row: 0, column: 0 }).expect("a cell");
        let value = grid.table.row(row).expect("a row").swap_remove(column);
        (grid.columns.visible(), value.text().unwrap_or_default())
    })
}

#[gpui_kit::test]
fn settings_hide_order_and_ask_for_a_condition(cx: &mut TestAppContext) {
    let (window, results, events) = open(cx);
    let grid = show(cx, window, &results);
    cx.update_window(window, |_, window, cx| {
        results.update(cx, |view, cx| {
            view.toggle_settings(cx);
            view.set_column(0, false, None, "", window, cx);
            view.set_column(1, true, Some(false), "", window, cx);
            view.apply_settings(window, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();
    assert_eq!(first_cell(cx, &grid), (vec![1], "one".to_owned()));
    // the settings are only kept for the table
    assert!(
        matches!(events.borrow()[..], [ResultsEvent::Virtual(_)]),
        "nothing is asked of the database"
    );
    events.borrow_mut().clear();

    cx.update_window(window, |_, window, cx| {
        results.update(cx, |view, cx| {
            view.set_column(0, false, None, "> 1", window, cx);
            view.apply_settings(window, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();
    assert_eq!(
        events.borrow()[1..],
        [ResultsEvent::Filter("(\"n\" > 1\n)".to_owned())]
    );
    // the same columns read again keep what was set
    let again = show(cx, window, &results);
    assert_eq!(first_cell(cx, &again), (vec![1], "one".to_owned()));
}

#[gpui_kit::test]
fn a_change_of_the_value_panel_reaches_its_cell(cx: &mut TestAppContext) {
    let (window, results, _) = open(cx);
    let mut panel = None;
    let values = cx.open_window(size(px(400.), px(600.)), |window, cx| {
        let new = cx.new(|cx| ValuePanel::new(window, cx));
        panel = Some(new.clone());
        gpui_kit::base::Root::new(new, window, cx)
    });
    let panel = panel.unwrap();
    let grid = show(cx, window, &results);
    cx.update(|cx| {
        grid.update(cx, |view, cx| {
            view.update(cx, |delegate| {
                delegate.grid.select(Place { row: 0, column: 0 })
            })
        })
    });
    cx.run_until_parked();

    let write = |cx: &mut TestAppContext, text: &str| {
        cx.update_window(values.into(), |_, _, cx| {
            let viewer = panel.read(cx).viewer().expect("a value").clone();
            viewer.update(cx, |viewer, _| {
                viewer.draft.set(text.as_bytes().to_vec());
            });
            panel.update(cx, |panel, cx| panel.apply(cx));
        })
        .unwrap();
        cx.run_until_parked();
    };
    // the column holds numbers, so other text is refused
    write(cx, "seven");
    assert_eq!(first_cell(cx, &grid).1, "2");
    write(cx, "7");
    assert_eq!(first_cell(cx, &grid).1, "7");
    cx.update(|cx| {
        assert!(
            grid.read(cx)
                .state
                .read(cx)
                .delegate()
                .grid
                .table
                .is_dirty()
        );
    });
}

#[gpui_kit::test]
fn a_day_of_the_calendar_keeps_the_time(cx: &mut TestAppContext) {
    let (window, results, _) = open(cx);
    let mut panel = None;
    let values = cx.open_window(size(px(400.), px(600.)), |window, cx| {
        let new = cx.new(|cx| ValuePanel::new(window, cx));
        panel = Some(new.clone());
        gpui_kit::base::Root::new(new, window, cx)
    });
    let panel = panel.unwrap();
    let grid = show(cx, window, &results);
    cx.update(|cx| {
        grid.update(cx, |view, cx| {
            view.update(cx, |delegate| {
                delegate.grid.types = vec!["int4".into(), "timestamp".into()];
                let id = delegate.grid.table.order()[0];
                let stamp = "2026-01-02 03:04:05".to_owned();
                assert!(delegate.grid.set_text(id, 1, stamp).is_ok());
                delegate.grid.select(Place { row: 0, column: 1 })
            })
        })
    });
    cx.run_until_parked();
    cx.update_window(values.into(), |_, _, cx| {
        panel.update(cx, |panel, cx| {
            panel.choose_date(jiff::civil::date(2027, 5, 6), cx);
        });
    })
    .unwrap();
    cx.run_until_parked();
    cx.update(|cx| {
        let grid = &grid.read(cx).state.read(cx).delegate().grid;
        let row = grid.table.row(grid.table.order()[0]).unwrap();
        assert_eq!(row[1].text().as_deref(), Some("2027-05-06 03:04:05"));
    });
}

/// Draws the window, which is when an open panel reads its result.
fn draw(cx: &mut TestAppContext, window: AnyWindowHandle) {
    cx.run_until_parked();
    cx.update_window(window, |_, window, cx| window.draw(cx).clear(cx))
        .unwrap();
    cx.run_until_parked();
}

#[gpui_kit::test]
fn panels_open_close_and_ask_only_for_other_rows(cx: &mut TestAppContext) {
    let (window, results, events) = open(cx);
    let grid = show(cx, window, &results);
    cx.update_window(window, |_, _, cx| {
        results.update(cx, |view, cx| {
            view.set_source("select * from t".into(), vec!["int4".into(); 2], cx)
        });
    })
    .unwrap();
    for id in ["value", "calc", "metadata", "grouping", "references"] {
        cx.update(|cx| Area::toggle(id, cx));
        draw(cx, window);
    }
    let asked = |events: &Events| -> Vec<String> {
        let events = events.borrow();
        let sql = events.iter().filter_map(|event| match event {
            ResultsEvent::Side { sql, .. } => Some(sql.clone()),
            _ => None,
        });
        sql.collect()
    };
    // of all the panels only References needs the database: the keys of the table
    assert_eq!(asked(&events).len(), 1);
    let keys = asked(&events).remove(0);
    let text = |t: &str| Value::Text(t.to_owned());
    cx.update(|cx| {
        results.update(cx, |view, cx| {
            let rows = Rows {
                columns: Vec::new(),
                rows: vec![vec![
                    text("fk"),
                    Value::Bool(false),
                    text("parent"),
                    text("n"),
                    text("id"),
                ]],
            };
            view.answer("references.keys", &keys, Ok(rows), cx);
        });
    });
    let select = |cx: &mut TestAppContext, row, column| {
        cx.update(|cx| {
            grid.update(cx, |view, cx| {
                view.update(cx, |delegate| delegate.grid.select(Place { row, column }))
            })
        });
        draw(cx, window);
    };
    select(cx, 0, 0);
    select(cx, 0, 1);
    assert_eq!(
        asked(&events)[1..],
        ["SELECT * FROM parent WHERE (\"id\" = 2) LIMIT 200"],
        "another column of the same row asks nothing"
    );
    select(cx, 1, 1);
    assert_eq!(asked(&events).len(), 3);

    cx.update(|cx| {
        Area::toggle("references", cx);
        assert_eq!(Area::get(cx).active.as_deref(), Some("grouping"));
        let area = Area::get(cx);
        assert_eq!(area.open, ["value", "calc", "metadata", "grouping"]);
        assert_eq!(Area::from_json(&area.to_json()), area);
    });
}

#[gpui_kit::test]
fn profile_and_chart_ask_nothing_until_told(cx: &mut TestAppContext) {
    let (window, results, events) = open(cx);
    let grid = show(cx, window, &results);
    cx.update_window(window, |_, _, cx| {
        results.update(cx, |view, cx| {
            view.set_source("select * from t".into(), vec!["int4".into(); 2], cx)
        });
    })
    .unwrap();
    cx.update(|cx| Area::toggle("profile", cx));
    draw(cx, window);
    cx.update(|cx| Area::toggle("chart", cx));
    for kind in ["line", "bar", "area", "pie", "histogram"] {
        cx.update(|cx| {
            let area = cx.global_mut::<Area>();
            area.chart.kind = kind.to_owned();
            area.chart.x = Some("text".to_owned());
        });
        draw(cx, window);
    }
    cx.update(|cx| {
        grid.update(cx, |view, cx| {
            view.update(cx, |delegate| {
                delegate.grid.select(Place { row: 0, column: 0 })
            })
        });
        let area = Area::get(cx);
        assert_eq!(Area::from_json(&area.to_json()), area);
    });
    draw(cx, window);
    assert!(
        events
            .borrow()
            .iter()
            .all(|e| !matches!(e, ResultsEvent::Side { .. }))
    );
}

#[test]
fn a_condition_of_the_value_of_a_cell() {
    let text = Value::Text("it's".to_owned());
    assert_eq!(
        value_condition("a\"b", &text, false).unwrap(),
        "(\"a\"\"b\" = 'it''s')"
    );
    assert_eq!(
        value_condition("n", &Value::Int(2), true).unwrap(),
        "(\"n\" IS DISTINCT FROM '2')"
    );
    assert_eq!(
        value_condition("n", &Value::Null, false).unwrap(),
        "(\"n\" IS NULL)"
    );
    assert_eq!(
        value_condition("n", &Value::Null, true).unwrap(),
        "(\"n\" IS NOT NULL)"
    );
}

#[gpui_kit::test]
fn a_result_which_is_not_all_loaded_is_ordered_by_the_database(cx: &mut TestAppContext) {
    let (window, results, events) = open(cx);
    let grid = show(cx, window, &results);
    cx.update_window(window, |_, _, cx| {
        grid.update(cx, |view, cx| view.update(cx, |d| d.more = true));
        results.update(cx, |view, cx| {
            view.set_source("select n, text from t".to_owned(), Vec::new(), cx)
        });
    })
    .unwrap();
    cx.update_window(window, |_, window, cx| {
        results.update(cx, |view, cx| {
            view.toggle_settings(cx);
            view.set_column(1, true, Some(true), "", window, cx);
            view.apply_settings(window, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();
    // the grid asks for the rows to come on its own
    let asked: Vec<ResultsEvent> = events
        .borrow()
        .iter()
        .filter(|event| matches!(event, ResultsEvent::Filter(_)))
        .cloned()
        .collect();
    assert_eq!(asked, [ResultsEvent::Filter(String::new())]);
    cx.update(|cx| assert_eq!(results.read(cx).order_by(), "\nORDER BY 2 DESC"));
    // another statement starts without the order
    cx.update_window(window, |_, window, cx| {
        results.update(cx, |view, cx| view.new_statement(window, cx));
        assert_eq!(results.read(cx).order_by(), "");
    })
    .unwrap();
}

fn press(cx: &mut TestAppContext, window: AnyWindowHandle, keys: &str) {
    cx.simulate_keystrokes(window, keys);
    cx.run_until_parked();
}

fn cursor(cx: &mut TestAppContext, grid: &Entity<GridView>) -> (usize, usize) {
    cx.update(|cx| {
        let grid = &grid.read(cx).state.read(cx).delegate().grid;
        let cursor = grid.selection.as_ref().expect("a selection").cursor;
        (cursor.row, cursor.column)
    })
}

#[gpui_kit::test]
fn record_and_text_views_by_their_keys(cx: &mut TestAppContext) {
    use bobr_ui::results::modes::Presentation;
    let (window, results, _) = open(cx);
    let grid = show(cx, window, &results);
    cx.update_window(window, |_, window, cx| {
        grid.update(cx, |view, cx| {
            view.state
                .update(cx, |state, cx| state.focus_handle(cx).focus(window, cx));
        });
    })
    .unwrap();
    cx.run_until_parked();
    let shown = |cx: &mut TestAppContext| cx.update(|cx| results.read(cx).presentation());

    press(cx, window, "tab");
    assert!(shown(cx) == Presentation::Record);
    assert_eq!(cursor(cx, &grid), (0, 0));
    press(cx, window, "down right");
    assert_eq!(cursor(cx, &grid), (1, 1));
    press(cx, window, "tab");
    assert!(shown(cx) == Presentation::Grid);
    press(cx, window, "ctrl-`");
    assert!(shown(cx) == Presentation::Text);
    press(cx, window, "ctrl-`");
    assert!(shown(cx) == Presentation::Grid);
}

#[gpui_kit::test]
fn going_finding_and_copying_as(cx: &mut TestAppContext) {
    use bobr_transfer::formats::Kind;
    use bobr_ui::results::modes::{Ask, copy_as, destination};
    let (window, results, _) = open(cx);
    let grid = show(cx, window, &results);
    cx.update(|cx| {
        let data = &grid.read(cx).state.read(cx).delegate().grid;
        let place = |ask, text| destination(data, ask, text).map(|p| (p.row, p.column));
        assert_eq!(place(Ask::Row, "2"), Some((1, 0)));
        assert_eq!(place(Ask::Row, "99"), Some((1, 0)));
        assert_eq!(place(Ask::Row, "x"), None);
        assert_eq!(place(Ask::Column, "TEX"), Some((0, 1)));
        assert_eq!(place(Ask::Column, "none"), None);
        assert_eq!(place(Ask::Find, "one"), Some((1, 1)));
        let json = copy_as(data, Kind::Json).expect("json");
        assert!(
            json.contains("\"two\"") && json.contains("\"one\""),
            "{json}"
        );
    });
    cx.update_window(window, |_, window, cx| {
        results.update(cx, |view, cx| {
            view.ask_for(Ask::Find, window, cx);
            view.answer_bar("one", window, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();
    assert_eq!(cursor(cx, &grid), (1, 1));
}

#[gpui_kit::test]
fn the_color_dialog_gives_back_the_rules_it_was_opened_with(cx: &mut TestAppContext) {
    let (window, results, _) = open(cx);
    let gradient = Color {
        column: "n".into(),
        operator: "EQUALS".into(),
        values: vec!["1".into(), "5".into()],
        single_column: true,
        background: Some((10, 200, 30)),
        foreground: Some((255, 255, 255)),
        range: true,
        background2: Some((200, 10, 30)),
        foreground2: Some((0, 0, 0)),
    };
    let test = Color {
        operator: "LIKE".into(),
        values: vec!["a%".into()],
        single_column: false,
        foreground: None,
        range: false,
        background2: None,
        foreground2: None,
        ..gradient.clone()
    };
    let kept = [gradient, test];
    let dialog = cx
        .update_window(window, |_, window, cx| {
            let names = vec!["n".to_owned(), "t".to_owned()];
            colors::open(results.downgrade(), names, &kept, window, cx)
        })
        .unwrap();
    cx.run_until_parked();
    assert_eq!(cx.update(|cx| dialog.read(cx).colors(cx)), kept);
    cx.update_window(window, |_, window, cx| {
        dialog.update(cx, |dialog, cx| dialog.add(window, cx))
    })
    .unwrap();
    cx.run_until_parked();
    let added = cx.update(|cx| dialog.read(cx).colors(cx));
    assert_eq!((added.len(), added[2].column.as_str()), (3, "n"));
}
