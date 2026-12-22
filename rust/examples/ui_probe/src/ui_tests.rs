//! Headless tests: a real element tree and real events, a fake platform window.

use std::time::Duration;

use gpui_kit::prelude::*;
use gpui_kit::test::{TestEventExt as _, TestInput, TestQueryExt as _, TestWindowExt as _};
// No glob import: `gpui_kit::test` would replace the `#[test]` that its own macro writes
use gpui_kit::{
    AnyWindowHandle, App, Bounds, ElementInputHandler, Entity, MouseButton, Pixels, Point,
    TestAppContext, Window, px, size,
};

use super::{GRID_ROW, Script, Shell, data, init};

fn open(cx: &mut TestAppContext) -> (AnyWindowHandle, Entity<Shell>) {
    cx.update(init);
    let mut shell = None;
    let window = cx.open_window(size(px(1280.), px(800.)), |window, cx| {
        let view = cx.new(|cx| Shell::new(window, cx));
        shell = Some(view.clone());
        gpui_kit::base::Root::new(view, window, cx)
    });
    load(cx);
    (window.into(), shell.expect("the window ran its builder"))
}

/// Lets the pages asked for so far arrive.
fn load(cx: &mut TestAppContext) {
    cx.executor().advance_clock(Duration::from_millis(100));
    cx.run_until_parked();
}

fn on_window(
    cx: &mut TestAppContext,
    window: AnyWindowHandle,
    act: impl FnOnce(&mut Window, &mut App),
) {
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        act(window, cx);
        window.render_frame(cx);
    })
    .expect("the window is open");
    cx.run_until_parked();
}

fn script(shell: &Entity<Shell>, index: usize, cx: &App) -> Entity<Script> {
    shell.read(cx).scripts[index].clone()
}

fn text(shell: &Entity<Shell>, cx: &App) -> String {
    let editor = script(shell, 0, cx).read(cx).editor.clone();
    editor.read(cx).value().to_string()
}

fn click(window: &mut Window, position: Point<Pixels>, cx: &mut App) {
    window.pointer_down(position, MouseButton::Left, cx);
    window.pointer_up(position, MouseButton::Left, cx);
}

#[gpui_kit::test]
fn typing_selecting_and_copying_cyrillic(cx: &mut TestAppContext) {
    let (window, shell) = open(cx);
    on_window(cx, window, |window, cx| {
        window.press("secondary-a", cx);
        window.input("-- Привет, мир", cx);
        assert_eq!(text(&shell, cx), "-- Привет, мир");
        window.press("secondary-a", cx);
        window.press("secondary-c", cx);
        let copied = cx.read_from_clipboard().and_then(|item| item.text());
        assert_eq!(copied.as_deref(), Some("-- Привет, мир"));
    });
}

#[gpui_kit::test]
fn an_input_method_composes_and_commits(cx: &mut TestAppContext) {
    let (window, shell) = open(cx);
    on_window(cx, window, |window, cx| {
        window.press("secondary-a", cx);
        window.press("backspace", cx);
        let editor = script(&shell, 0, cx).read(cx).editor.clone();
        let handler = ElementInputHandler::new(Bounds::default(), editor);
        let mut input = TestInput::new(handler, window);
        input.compose_text(None, "とう", Some(2..2), cx);
        assert_eq!(input.marked_text_range(cx), Some(0..2));
        input.commit_text("東京", cx);
        assert_eq!(input.marked_text_range(cx), None);
        assert_eq!(text(&shell, cx), "東京");
    });
}

#[gpui_kit::test]
fn completion_replaces_the_typed_prefix(cx: &mut TestAppContext) {
    let (window, shell) = open(cx);
    on_window(cx, window, |window, cx| {
        window.press("secondary-a", cx);
        window.input("SELECT * FROM cu", cx);
    });
    load(cx);
    on_window(cx, window, |window, cx| window.press("enter", cx));
    cx.update(|cx| assert_eq!(text(&shell, cx), "SELECT * FROM customers"));
}

#[gpui_kit::test]
fn a_clicked_cell_is_selected_and_copied(cx: &mut TestAppContext) {
    let (window, shell) = open(cx);
    on_window(cx, window, |window, cx| {
        let cell = window.find_by_label("Клиент 4").bounds().center();
        click(window, cell, cx);
        window.press("secondary-c", cx);
        let copied = cx.read_from_clipboard().and_then(|item| item.text());
        assert_eq!(copied.as_deref(), Some("Клиент 4"));
        let table = script(&shell, 0, cx).read(cx).table.clone();
        assert_eq!(table.read(cx).selected_cell(), Some((3, 2)));
    });
}

#[gpui_kit::test]
fn the_grid_builds_only_visible_cells(cx: &mut TestAppContext) {
    let (window, shell) = open(cx);
    let table = cx.update(|cx| script(&shell, 0, cx).read(cx).table.clone());
    on_window(cx, window, |_, cx| {
        table.update(cx, |table, cx| table.scroll_to_row(data::ROWS - 1, cx));
    });
    load(cx);
    on_window(cx, window, |window, cx| {
        let before = table.read(cx).delegate().rendered_cells;
        window.refresh();
        window.render_frame(cx);
        let built = table.read(cx).delegate().rendered_cells - before;
        // 7 columns, rows of 19 px in less than 600 px
        assert!((7..7 * 32).contains(&built), "{built} cells");
        window.find_by_label("Клиент 100000");
    });
}

#[gpui_kit::test]
fn the_layout_survives_resizing_and_a_new_scale(cx: &mut TestAppContext) {
    let (window, _) = open(cx);
    for (width, height, scale) in [(800., 600., 1.), (1920., 1080., 1.5), (1280., 800., 2.)] {
        cx.simulate_window_resize(window, size(px(width), px(height)));
        cx.simulate_window_scale_factor_change(window, scale);
        on_window(cx, window, |window, cx| {
            window.render_frame(cx);
            let cell = window.find_by_label("Клиент 1").bounds();
            assert_eq!(window.scale_factor(), scale);
            // The last pixel of a row is its border
            assert_eq!(cell.size.height, GRID_ROW - px(1.));
            assert!(cell.right() < px(width) && cell.bottom() < px(height));
        });
    }
}
