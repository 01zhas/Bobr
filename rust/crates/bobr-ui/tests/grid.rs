//! The grid: its rows, selection and copy without a window, and what a headless window builds.

use bobr_data::{Filter, Lob, LobPreview, Opaque, SortKey, SortRule, Table, Value};
use bobr_ui::grid::{CopyFormat, CopyRefused, Grid, GridEvent, GridView, Place};
use bobr_ui::primary;
use bobr_ui::results::{ResultsEvent, ResultsView};
use gpui_kit::prelude::*;
use gpui_kit::{Focusable as _, TestAppContext, px, size};
use std::time::Duration;

fn place(row: usize, column: usize) -> Place {
    Place { row, column }
}

/// `rows` rows of `columns` columns, in pages of 500: an id, then texts.
fn table(rows: usize, columns: usize) -> Grid {
    let mut table = Table::new(columns, usize::MAX);
    for first in (0..rows).step_by(500) {
        let page = (first..rows.min(first + 500))
            .map(|row| {
                (0..columns)
                    .map(|column| match column {
                        0 => Value::Int(row as i64),
                        _ => Value::Text(format!("r{row}c{column}")),
                    })
                    .collect()
            })
            .collect();
        assert!(table.append(page).is_ok());
    }
    table.finish();
    Grid::new(table, (0..columns).map(|c| format!("col{c}")).collect())
}

fn small() -> Grid {
    let mut table = Table::new(3, usize::MAX);
    let rows = [
        [Value::Int(2), Value::Text("b,\"q\"".into()), Value::Null],
        [Value::Int(1), Value::Text(String::new()), Value::Int(7)],
        [
            Value::Int(3),
            Value::Text("two\nlines".into()),
            Value::Int(8),
        ],
    ];
    assert!(table.append(rows.map(Vec::from).into()).is_ok());
    Grid::new(table, vec!["id".into(), "name".into(), "n".into()])
}

const BY_ID: [SortKey; 1] = [SortKey {
    column: 0,
    descending: false,
}];

#[test]
fn a_rectangle_is_copied_with_and_without_headers() {
    let mut grid = small();
    assert_eq!(grid.copy(CopyFormat::Tabs, true), Ok(String::new()));
    grid.select(place(0, 1));
    grid.extend(place(1, 2));
    assert_eq!(
        grid.copy(CopyFormat::Tabs, false).unwrap(),
        "b,\"q\"\t\n\t7"
    );
    assert_eq!(
        grid.copy(CopyFormat::Csv, true).unwrap(),
        "name,n\n\"b,\"\"q\"\"\",\n,7"
    );
}

#[test]
fn null_is_not_an_empty_text() {
    let mut grid = small();
    assert_eq!(grid.record(0)[2], ("n", None));
    assert_eq!(grid.record(1)[1], ("name", Some(String::new())));
    // as in CE, the text view leaves NULL empty unless it is asked to write it out
    assert!(!grid.text_view(0..2).contains("[NULL]"));
    grid.formats.text_nulls = true;
    let view = grid.text_view(0..2);
    assert_eq!(
        view,
        "id|name |n     |\n--|-----|------|\n2 |b,\"q\"|[NULL]|\n1 |     |7     |"
    );
}

#[test]
fn sorting_and_filtering_keep_the_selected_rows() {
    let mut grid = small();
    grid.select(place(0, 0));
    grid.extend(place(1, 0));
    grid.sort(&BY_ID, SortRule::Default).unwrap();
    // The rows 2 and 1 are now second and first
    assert!(grid.is_selected(0, 0) && grid.is_selected(1, 0) && !grid.is_selected(2, 0));
    assert_eq!(grid.copy(CopyFormat::Tabs, false).unwrap(), "1\n2");
    // Only what is shown is copied
    grid.filter(Some(Filter::new("b", false, false, false).unwrap()))
        .unwrap();
    assert_eq!(grid.copy(CopyFormat::Tabs, false).unwrap(), "2");
    grid.filter(None).unwrap();
    assert_eq!(grid.copy(CopyFormat::Tabs, false).unwrap(), "1\n2");
}

#[test]
fn columns_move_hide_and_pin() {
    let mut grid = small();
    grid.columns.move_visible(2, 0);
    assert_eq!(grid.columns.visible(), [2, 0, 1]);
    grid.columns.hide(0);
    assert_eq!(grid.columns.visible(), [2, 1]);
    grid.columns.move_visible(1, 0);
    assert_eq!(grid.columns.visible(), [1, 2]);
    grid.columns.show_all();
    // Showing all does not put them back in the order of the query
    assert_eq!(grid.columns.visible(), [1, 2, 0]);
    grid.columns.pin(9);
    assert_eq!(grid.columns.pinned(), 3);
    grid.select_all();
    grid.columns.hide(1);
    assert_eq!(
        grid.copy(CopyFormat::Tabs, false).unwrap(),
        "\t2\n7\t1\n8\t3"
    );
}

#[test]
fn an_unloaded_page_or_a_preview_is_never_copied_as_the_value() {
    let mut grid = table(1500, 2);
    grid.select_all();
    grid.table.unload(1);
    let Err(CopyRefused::Unloaded(rows)) = grid.copy(CopyFormat::Tabs, false) else {
        panic!("copied unloaded rows");
    };
    assert_eq!(rows.len(), 500);
    assert!(grid.record(500).is_empty());

    let mut large = Table::new(1, usize::MAX);
    let lob = Value::Lob(Lob {
        id: 1,
        length: Some(10),
        preview: LobPreview::Text("ab".into()),
    });
    assert!(large.append(vec![vec![lob]]).is_ok());
    let mut grid = Grid::new(large, vec!["doc".into()]);
    grid.select(place(0, 0));
    assert!(matches!(
        grid.copy(CopyFormat::Tabs, false),
        Err(CopyRefused::Partial { column: 0, .. })
    ));
}

#[test]
fn find_goes_from_the_cursor_around_the_end() {
    let mut grid = table(20, 3);
    let filter = Filter::new("r1c", false, false, false).unwrap();
    assert_eq!(grid.find(&filter), Some(place(1, 1)));
    grid.select(place(1, 1));
    assert_eq!(grid.find(&filter), Some(place(1, 2)));
    grid.select(place(19, 2));
    assert_eq!(grid.find(&filter), Some(place(1, 1)));
    let none = Filter::new("absent", false, false, false).unwrap();
    assert_eq!(grid.find(&none), None);
}

#[gpui_kit::test]
fn only_the_cells_in_the_window_are_built(cx: &mut TestAppContext) {
    cx.update(bobr_ui::init);
    let mut view = None;
    let window = cx.open_window(size(px(800.), px(600.)), |window, cx| {
        let grid = cx.new(|cx| GridView::new(table(100_000, 40), window, cx));
        view = Some(grid.clone());
        gpui_kit::base::Root::new(grid, window, cx)
    });
    let window = window.into();
    let view = view.unwrap();
    cx.run_until_parked();
    cx.update_window(window, |_, window, cx| {
        view.read(cx).focus_handle(cx).focus(window, cx);
    })
    .unwrap();
    let built =
        |cx: &mut TestAppContext| cx.update(|cx| view.read(cx).state.read(cx).delegate().built);
    let first = built(cx);
    assert!(first > 0 && first < 2_000, "{first} cells for one screen");

    cx.simulate_keystrokes(window, "down shift-right shift-down");
    cx.simulate_keystrokes(window, primary!("c"));
    cx.run_until_parked();
    let copied = cx.read_from_clipboard().and_then(|item| item.text());
    assert_eq!(copied.as_deref(), Some("1\tr1c1\n2\tr2c1"));

    cx.update(|cx| {
        view.update(cx, |view, cx| {
            view.update(cx, |delegate| delegate.grid.select(place(99_999, 39)));
        });
    });
    cx.simulate_keystrokes(window, "up down");
    cx.run_until_parked();
    let total = built(cx);
    assert!(total < 40_000, "{total} cells after jumping to the end");
    cx.update(|cx| {
        let grid = &view.read(cx).state.read(cx).delegate().grid;
        assert!(grid.is_selected(99_999, 39));
    });
}

#[gpui_kit::test]
fn the_end_of_a_longer_result_asks_for_rows(cx: &mut TestAppContext) {
    cx.update(bobr_ui::init);
    let mut view = None;
    let asked = std::rc::Rc::new(std::cell::Cell::new(0));
    let counted = asked.clone();
    cx.open_window(size(px(800.), px(600.)), |window, cx| {
        let grid = cx.new(|cx| GridView::new(table(10, 2), window, cx));
        cx.subscribe(&grid, move |_, _, event: &GridEvent, _| {
            assert_eq!(*event, GridEvent::NeedRows);
            counted.set(counted.get() + 1);
        })
        .detach();
        view = Some(grid.clone());
        gpui_kit::base::Root::new(grid, window, cx)
    });
    let view = view.unwrap();
    cx.run_until_parked();
    assert_eq!(asked.get(), 0, "a complete result asks for nothing");
    cx.update(|cx| view.update(cx, |view, cx| view.update(cx, |d| d.more = true)));
    cx.run_until_parked();
    assert!(asked.get() > 0);
}

fn shown(grid: &Grid) -> Vec<String> {
    let rows = grid.table.order().iter();
    rows.map(|&id| {
        let values = grid.table.row(id).unwrap();
        let cells = values
            .iter()
            .map(|v| v.text().unwrap_or_else(|| "-".into()));
        cells.collect::<Vec<_>>().join(" ")
    })
    .collect()
}

#[test]
fn edits_follow_their_row_and_are_undone() {
    let mut grid = small();
    let first = grid.table.order()[0];
    grid.set_text(first, 0, "20".into()).unwrap();
    grid.set_text(first, 2, "word".into()).unwrap();
    assert!(grid.set_text(first, 0, "many".into()).is_err());
    grid.sort(&BY_ID, SortRule::Default).unwrap();
    assert_eq!(shown(&grid)[2], "20 b,\"q\" word");
    // The text of the received value takes the edit back
    grid.set_text(first, 0, "2".into()).unwrap();
    assert!(!grid.table.is_edited(first, 0));
    grid.undo();
    assert!(grid.table.is_edited(first, 0));
    grid.revert();
    assert!(!grid.table.is_dirty());
}

#[test]
fn a_value_of_postgresql_without_a_type_here_is_edited_as_its_text() {
    let opaque = |provider: &str, text: String| {
        Value::Opaque(Opaque {
            provider: provider.into(),
            type_name: "money".into(),
            text: Some(text),
        })
    };
    let mut table = Table::new(3, usize::MAX);
    let row = vec![
        opaque("postgresql", "$1,000.00".into()),
        opaque("postgresql", "x".repeat(64 * 1024 - 1)),
        opaque("mysql", "POINT(1 2)".into()),
    ];
    assert!(table.append(vec![row]).is_ok());
    let mut grid = Grid::new(table, vec!["price".into(), "cut".into(), "other".into()]);
    let row = grid.table.order()[0];
    assert_eq!(grid.editable(row, 0).as_deref(), Some("$1,000.00"));
    // a cut text would be written back cut
    assert_eq!(grid.editable(row, 1), None);
    assert_eq!(grid.editable(row, 2), None);
    grid.set_text(row, 0, "$2.50".into()).unwrap();
    assert_eq!(grid.table.row(row).unwrap()[0], Value::Text("$2.50".into()));
}

#[test]
fn rows_are_added_copied_removed_and_brought_back() {
    let mut grid = small();
    let before = shown(&grid);
    grid.select(place(0, 0));
    grid.add_row(true).unwrap();
    assert_eq!(shown(&grid)[1], shown(&grid)[0]);
    grid.add_row(false).unwrap();
    assert_eq!(shown(&grid)[2], "- - -");
    // one received row and the two new ones
    grid.select(place(0, 0));
    grid.extend(place(2, 0));
    grid.delete_rows();
    assert_eq!(grid.rows(), 3);
    assert!(grid.table.is_removed(grid.table.order()[0]));
    grid.undo();
    assert_eq!(grid.rows(), 5);
    assert!(!grid.table.is_removed(grid.table.order()[0]));
    grid.undo();
    grid.undo();
    assert_eq!(shown(&grid), before);
    assert!(!grid.table.is_dirty());

    grid.select(place(0, 1));
    grid.set_null();
    assert_eq!(shown(&grid)[0], "2 - -");
    grid.reset_selected();
    assert_eq!(shown(&grid), before);
}

#[gpui_kit::test]
fn advanced_copy_and_fit_to_screen_in_a_window(cx: &mut TestAppContext) {
    cx.update(bobr_ui::init);
    let mut view = None;
    let window = cx.open_window(size(px(800.), px(600.)), |window, cx| {
        let grid = cx.new(|cx| GridView::new(small(), window, cx));
        view = Some(grid.clone());
        gpui_kit::base::Root::new(grid, window, cx)
    });
    let window = window.into();
    let view = view.unwrap();
    cx.run_until_parked();
    cx.update_window(window, |_, window, cx| {
        view.read(cx).focus_handle(cx).focus(window, cx);
    })
    .unwrap();
    cx.simulate_keystrokes(window, "down up");
    cx.simulate_keystrokes(window, primary!("shift-c"));
    cx.run_until_parked();
    assert!(cx.read_from_clipboard().is_none(), "the dialog asks first");
    cx.dispatch_action(
        window,
        gpui_kit::base::actions::Confirm { secondary: false },
    );
    cx.run_until_parked();
    let copied = cx.read_from_clipboard().and_then(|item| item.text());
    assert_eq!(copied.as_deref(), Some("id\n2"));

    cx.update(|cx| view.update(cx, |view, cx| view.fit_screen(cx)));
    cx.run_until_parked();
    cx.update(|cx| {
        let delegate = view.read(cx).state.read(cx).delegate();
        let total = delegate.widths.iter().fold(px(0.), |sum, &w| sum + w);
        assert!(total > px(700.) && total < px(800.), "{total:?}");
    });
}

#[gpui_kit::test]
fn enter_edits_a_cell_and_escape_leaves_it(cx: &mut TestAppContext) {
    cx.update(bobr_ui::init);
    let mut view = None;
    let window = cx.open_window(size(px(800.), px(600.)), |window, cx| {
        let grid = cx.new(|cx| GridView::new(small(), window, cx));
        view = Some(grid.clone());
        gpui_kit::base::Root::new(grid, window, cx)
    });
    let window = window.into();
    let view = view.unwrap();
    cx.run_until_parked();
    cx.update_window(window, |_, window, cx| {
        view.read(cx).focus_handle(cx).focus(window, cx);
    })
    .unwrap();
    let rows = |cx: &mut TestAppContext| {
        cx.update(|cx| shown(&view.read(cx).state.read(cx).delegate().grid))
    };
    let before = rows(cx);
    for keys in ["down up enter", "5", "escape"] {
        cx.simulate_keystrokes(window, keys);
        cx.run_until_parked();
    }
    assert_eq!(rows(cx), before);
    for keys in ["enter", "5", "enter"] {
        cx.simulate_keystrokes(window, keys);
        cx.run_until_parked();
    }
    assert_eq!(rows(cx)[0], "5 b,\"q\" -");
    cx.simulate_keystrokes(window, "escape");
    cx.run_until_parked();
    assert_eq!(rows(cx), before, "escape resets the changed cell");
}

#[gpui_kit::test]
fn the_result_view_filters_loaded_rows_and_asks_for_the_rest(cx: &mut TestAppContext) {
    cx.update(bobr_ui::init);
    let mut view = None;
    let asked = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let seen = asked.clone();
    let window = cx.open_window(size(px(1200.), px(600.)), |window, cx| {
        let results = cx.new(|cx| ResultsView::new(window, cx));
        cx.subscribe(&results, move |_, _, event: &ResultsEvent, _| {
            seen.borrow_mut().push(event.clone());
        })
        .detach();
        view = Some(results.clone());
        gpui_kit::base::Root::new(results, window, cx)
    });
    let view = view.unwrap();
    cx.update_window(window.into(), |_, window, cx| {
        view.update(cx, |view, cx| {
            view.show(small(), Duration::from_millis(1500), false, window, cx);
            assert_eq!(view.status(cx).as_ref(), "Rows: 3 · 1.500 s");
            view.filter_loaded("two", cx);
            assert_eq!(view.status(cx).as_ref(), "Rows: 1 · 1.500 s");
            view.filter_loaded("", cx);
            view.apply("id > 1".into(), cx);
            view.apply("id > 2".into(), cx);
            view.travel(false, window, cx);
            view.travel(false, window, cx);
            view.travel(false, window, cx);
            view.travel(true, window, cx);
            assert_eq!(view.fetch_size(cx), 200);
        });
    })
    .unwrap();
    cx.run_until_parked();
    let conditions: Vec<_> = asked
        .borrow()
        .iter()
        .map(|event| match event {
            ResultsEvent::Filter(condition) => condition.clone(),
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(conditions, ["id > 1", "id > 2", "id > 1", "", "id > 1"]);
}

#[gpui_kit::test]
fn the_value_panel_gets_the_cell_under_the_cursor(cx: &mut TestAppContext) {
    use bobr_ui::layout::value;

    cx.update(bobr_ui::init);
    let mut view = None;
    let window = cx.open_window(size(px(900.), px(600.)), |window, cx| {
        let results = cx.new(|cx| ResultsView::new(window, cx));
        view = Some(results.clone());
        gpui_kit::base::Root::new(results, window, cx)
    });
    let window = window.into();
    let results = view.unwrap();
    let grid = cx
        .update_window(window, |_, window, cx| {
            results.update(cx, |view, cx| {
                view.show(small(), Duration::ZERO, false, window, cx)
            })
        })
        .unwrap();
    let shown = |cx: &mut TestAppContext, at: Place| {
        cx.update(|cx| {
            grid.update(cx, |view, cx| {
                view.update(cx, |delegate| delegate.grid.select(at))
            })
        });
        cx.run_until_parked();
        cx.update(|cx| value::selected(cx).map(|draft| (draft.is_null(), draft.bytes().to_vec())))
    };
    assert_eq!(shown(cx, place(0, 1)), Some((false, b"b,\"q\"".to_vec())));
    assert_eq!(shown(cx, place(1, 0)), Some((false, b"1".to_vec())));
    assert_eq!(shown(cx, place(0, 2)), Some((true, Vec::new())));
}

mod arrange {
    use bobr_data::{Table, Value};
    use bobr_ui::grid::{Grid, Place};

    fn grid() -> Grid {
        let mut table = Table::new(3, usize::MAX);
        let row = |a: i64, b: &str| vec![Value::Int(a), Value::Text(b.to_owned()), Value::Null];
        assert!(
            table
                .append(vec![row(1, "x"), row(2, "y"), row(3, "z")])
                .is_ok()
        );
        Grid::new(table, ["a", "b", "c"].map(str::to_owned).to_vec())
    }

    fn at(grid: &Grid, row: usize, column: usize) -> Option<String> {
        let (id, column) = grid.cell(Place { row, column })?;
        let value = grid.table.row(id)?.swap_remove(column);
        value.text().map(|text| text.to_string())
    }

    #[test]
    fn whole_rows_and_columns() {
        let mut grid = grid();
        grid.select(Place { row: 1, column: 1 });
        grid.select_rows();
        assert_eq!(grid.selected_cells().len(), 3);
        assert_eq!(grid.row_numbers(), "2");
        grid.select(Place { row: 1, column: 1 });
        grid.select_columns();
        assert_eq!(grid.selected_cells().len(), 3);
        assert_eq!(grid.column_names(), "b");
        assert_eq!(grid.row_numbers(), "1\n2\n3");
    }

    #[test]
    fn columns_move_hide_and_pin() {
        let mut grid = grid();
        grid.select(Place { row: 0, column: 0 });
        grid.move_column(true);
        assert_eq!(grid.columns.visible(), [1, 0, 2]);
        grid.pin_columns(true);
        assert_eq!(grid.columns.pinned(), 2);
        grid.hide_empty();
        assert_eq!(grid.columns.visible(), [1, 0]);
        grid.hide_columns();
        assert_eq!(grid.columns.visible(), [1]);
        // the last one stays
        grid.select(Place { row: 0, column: 0 });
        grid.hide_columns();
        assert_eq!(grid.columns.visible(), [1]);
        grid.columns.show_all();
        assert_eq!(grid.columns.visible(), [1, 0, 2]);
        assert_eq!(grid.text_width(1, 10), 1);
    }

    #[test]
    fn rows_above_and_values_of_neighbors() {
        let mut grid = grid();
        grid.select(Place { row: 1, column: 1 });
        assert!(grid.add_row_before(true).is_ok());
        assert_eq!(grid.rows(), 4);
        assert_eq!(at(&grid, 1, 1), Some("y".to_owned()));
        assert_eq!(at(&grid, 2, 1), Some("y".to_owned()));
        grid.undo();
        assert_eq!(grid.rows(), 3);

        grid.select(Place { row: 1, column: 1 });
        grid.copy_from_neighbor(false);
        assert_eq!(at(&grid, 1, 1), Some("x".to_owned()));
        grid.copy_from_neighbor(true);
        assert_eq!(at(&grid, 1, 1), Some("z".to_owned()));
    }

    #[test]
    fn paste_fills_from_the_selection_as_one_step() {
        let mut grid = grid();
        grid.select(Place { row: 1, column: 0 });
        assert!(grid.paste("10\tten\r\n20\ttwenty\n30\tlost\n").is_ok());
        assert_eq!(at(&grid, 1, 0), Some("10".to_owned()));
        assert_eq!(at(&grid, 2, 1), Some("twenty".to_owned()));
        assert_eq!(grid.rows(), 3);
        grid.undo();
        assert_eq!(at(&grid, 2, 1), Some("z".to_owned()));
        assert_eq!(at(&grid, 1, 0), Some("2".to_owned()));
        // one value fills the selection
        grid.select(Place { row: 0, column: 1 });
        grid.extend(Place { row: 2, column: 1 });
        assert!(grid.paste("same").is_ok());
        assert_eq!(at(&grid, 2, 1), Some("same".to_owned()));
        // text which is no number is refused
        grid.select(Place { row: 0, column: 0 });
        assert!(grid.paste("no").is_err());
    }
}

mod special {
    use bobr_data::{Table, Value};
    use bobr_ui::grid::{CopyFormat, CopySettings, Grid, PasteSettings, Place, parse_lines};

    fn grid() -> Grid {
        let mut table = Table::new(3, usize::MAX);
        let row = |a: i64, b: &str| vec![Value::Int(a), Value::Text(b.to_owned()), Value::Null];
        assert!(
            table
                .append(vec![row(1, "x"), row(2, "y\tz"), row(3, "<w>")])
                .is_ok()
        );
        let mut grid = Grid::new(table, ["a", "b", "c"].map(str::to_owned).to_vec());
        grid.types = ["int4", "text", "timestamptz"].map(str::to_owned).to_vec();
        grid
    }

    fn place(row: usize, column: usize) -> Place {
        Place { row, column }
    }

    fn at(grid: &Grid, row: usize, column: usize) -> Option<String> {
        let (id, column) = grid.cell(place(row, column))?;
        let value = grid.table.row(id)?.swap_remove(column);
        value.text().map(|text| text.to_string())
    }

    fn tabs(grid: &Grid) -> Option<String> {
        grid.copy(CopyFormat::Tabs, false).ok()
    }

    #[test]
    fn several_rectangles_keep_their_places_in_the_copy() {
        let mut grid = grid();
        grid.select(place(0, 0));
        grid.add_selection(place(2, 1));
        assert_eq!(grid.selected_cells().len(), 2);
        assert_eq!(tabs(&grid).as_deref(), Some("1\t\n\t<w>"));
        // Shift stretches the last one only
        grid.extend(place(1, 1));
        assert_eq!(grid.selected_cells().len(), 3);
        // a second Ctrl+click takes a cell out again
        grid.add_selection(place(0, 0));
        assert_eq!(tabs(&grid).as_deref(), Some("y\tz\n<w>"));
        grid.select(place(0, 0));
        assert_eq!(grid.selected_cells().len(), 1);
    }

    #[test]
    fn null_and_reset_touch_the_selected_cells_only() {
        let mut grid = grid();
        grid.select(place(0, 0));
        grid.add_selection(place(1, 1));
        grid.set_null();
        assert_eq!(at(&grid, 0, 0), None);
        assert_eq!(at(&grid, 0, 1).as_deref(), Some("x"));
        assert_eq!(at(&grid, 1, 0).as_deref(), Some("2"));
        assert_eq!(at(&grid, 1, 1), None);
        grid.reset_selected();
        assert_eq!(at(&grid, 0, 0).as_deref(), Some("1"));
    }

    #[test]
    fn advanced_copy_quotes_numbers_and_marks_up() {
        let mut grid = grid();
        grid.select(place(0, 0));
        grid.extend(place(1, 1));
        let mut settings = CopySettings {
            row_numbers: true,
            ..CopySettings::default()
        };
        assert_eq!(
            grid.copy_special(&settings).ok().as_deref(),
            Some("#\ta\tb\n1\t1\tx\n2\t2\t\"y\tz\"")
        );
        settings = CopySettings {
            header: false,
            force_quotes: true,
            column_delimiter: ";".to_owned(),
            row_delimiter: "|".to_owned(),
            quote: "'".to_owned(),
            ..CopySettings::default()
        };
        assert_eq!(
            grid.copy_special(&settings).ok().as_deref(),
            Some("'1';'x'|'2';'y\tz'")
        );
        grid.select(place(2, 1));
        settings = CopySettings {
            html: true,
            ..CopySettings::default()
        };
        assert_eq!(
            grid.copy_special(&settings).ok().as_deref(),
            Some(
                "<table border=\"1\">\n<tr><th>b</th></tr>\n<tr><td>&lt;w&gt;</td></tr>\n</table>\n"
            )
        );
    }

    #[test]
    fn pasted_lines_are_split_as_ce_splits_them() {
        assert_eq!(
            parse_lines("a\t\"b\tc\"\r\nd", true, false),
            [vec!["a", "b\tc"], vec!["d"]]
        );
        assert_eq!(parse_lines("\"b\"", true, true), [vec!["\"b\""]]);
        assert_eq!(parse_lines("a\nb", false, false), [vec!["a", "b"]]);
    }

    #[test]
    fn advanced_paste_adds_rows_and_nulls() {
        let mut grid = grid();
        let settings = PasteSettings {
            nulls: true,
            null_mark: "NULL".to_owned(),
            ..PasteSettings::default()
        };
        grid.select(place(2, 0));
        assert!(grid.paste_special("7\tnull\n8\tq\n", &settings).is_ok());
        assert_eq!(grid.rows(), 4);
        assert_eq!(at(&grid, 2, 0).as_deref(), Some("7"));
        assert_eq!(at(&grid, 2, 1), None);
        assert_eq!(at(&grid, 3, 1).as_deref(), Some("q"));
        grid.undo();
        assert_eq!(grid.rows(), 3);
        assert_eq!(at(&grid, 2, 0).as_deref(), Some("3"));

        // into new rows before the selection
        let settings = PasteSettings {
            new_rows: true,
            ..PasteSettings::default()
        };
        grid.select(place(1, 0));
        assert!(grid.paste_special("9\tn", &settings).is_ok());
        assert_eq!(grid.rows(), 4);
        assert_eq!(at(&grid, 1, 1).as_deref(), Some("n"));
        assert_eq!(at(&grid, 2, 0).as_deref(), Some("2"));

        grid.select(place(0, 0));
        grid.add_selection(place(2, 1));
        assert!(grid.paste_special("1", &settings).is_err());
    }

    #[test]
    fn text_is_replaced_in_any_case_and_undone_at_once() {
        let mut grid = grid();
        assert_eq!(grid.replace("W", "v", true), 1);
        assert_eq!(at(&grid, 2, 1).as_deref(), Some("<v>"));
        // a number column keeps a result which is no number
        assert_eq!(grid.replace("1", "one", true), 0);
        grid.undo();
        assert_eq!(at(&grid, 2, 1).as_deref(), Some("<w>"));
    }

    #[test]
    fn a_uuid_goes_only_where_it_fits() {
        let mut grid = grid();
        grid.select(place(0, 0));
        grid.extend(place(0, 1));
        grid.generate_uuid();
        assert_eq!(at(&grid, 0, 0).as_deref(), Some("1"));
        assert!(at(&grid, 0, 1).is_some_and(|id| id.len() == 36));
    }

    #[test]
    fn the_default_value_follows_the_type() {
        let mut grid = grid();
        grid.select(place(0, 0));
        grid.extend(place(0, 2));
        grid.set_default();
        assert_eq!(at(&grid, 0, 0).as_deref(), Some("0"));
        assert_eq!(at(&grid, 0, 1).as_deref(), Some(""));
        assert!(at(&grid, 0, 2).is_some_and(|now| now.starts_with("20")));
    }
}
