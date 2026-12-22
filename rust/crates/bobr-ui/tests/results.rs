//! The filter settings and hints of the result panel, and a change sent back from the Value
//! panel.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use bobr_data::{Table, Value};
use bobr_ui::grid::{Grid, GridView, Place};
use bobr_ui::layout::value::ValuePanel;
use bobr_ui::results::{ResultsEvent, ResultsView, condition, hints};
use gpui_kit::prelude::*;
use gpui_kit::{AnyWindowHandle, Entity, TestAppContext, px, size};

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
    assert!(
        events.borrow().is_empty(),
        "nothing is asked of the database"
    );

    cx.update_window(window, |_, window, cx| {
        results.update(cx, |view, cx| {
            view.set_column(0, false, None, "> 1", window, cx);
            view.apply_settings(window, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();
    assert_eq!(
        *events.borrow(),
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
