//! Headless tests: a real element tree and real events, a fake platform window.

// No glob import of `gpui_kit`: `gpui_kit::test` would replace the `#[test]` of its own macro
use bobr_ui::{primary, theme};
use gpui_kit::component::{ActiveTheme as _, ThemeMode, WindowExt as _};
use gpui_kit::prelude::*;
use gpui_kit::{TestAppContext, px, size};

#[path = "../examples/gallery.rs"]
#[allow(dead_code)]
mod gallery;

#[gpui_kit::test]
fn modes_and_scale(cx: &mut TestAppContext) {
    cx.update(|cx| {
        bobr_ui::init(cx);
        for (mode, scale) in [
            (ThemeMode::Light, 1.0),
            (ThemeMode::Dark, 1.5),
            (ThemeMode::Light, 2.0),
        ] {
            theme::apply(mode, scale, cx);
            let expected = if mode.is_dark() {
                "DBeaver CE Dark"
            } else {
                "DBeaver CE Light"
            };
            assert_eq!(cx.theme().theme_name().as_ref(), expected);
            assert_eq!(cx.theme().font_size, px(theme::FONT_SIZE * scale));
        }
    });
}

#[gpui_kit::test]
fn tab_moves_focus_and_escape_closes_the_dialog(cx: &mut TestAppContext) {
    cx.update(bobr_ui::init);
    let window = cx.open_window(size(px(900.), px(600.)), |window, cx| {
        let view = cx.new(|cx| gallery::Gallery::new(window, cx));
        gpui_kit::base::Root::new(view, window, cx)
    });
    let window = window.into();
    let mut focused = Vec::new();
    for _ in 0..3 {
        cx.simulate_keystrokes(window, "tab");
        focused.push(
            cx.update_window(window, |_, window, cx| window.focused(cx))
                .unwrap(),
        );
    }
    assert!(focused.iter().all(Option::is_some));
    assert!(focused[0] != focused[1] && focused[1] != focused[2]);

    cx.update_window(window, |_, window, cx| {
        window.open_dialog(cx, |dialog, _, _| dialog.title("x"));
    })
    .unwrap();
    cx.run_until_parked();
    cx.simulate_keystrokes(window, "escape");
    cx.run_until_parked();
    let open = cx
        .update_window(window, |_, window, cx| window.has_active_dialog(cx))
        .unwrap();
    assert!(!open);
}

#[gpui_kit::test]
fn list_menu_and_shortcuts_work_from_the_keyboard(cx: &mut TestAppContext) {
    cx.update(|cx| {
        bobr_ui::init(cx);
        gallery::bind_keys(cx);
    });
    let mut view = None;
    let window = cx.open_window(size(px(1000.), px(600.)), |window, cx| {
        let gallery = cx.new(|cx| gallery::Gallery::new(window, cx));
        view = Some(gallery.clone());
        gpui_kit::base::Root::new(gallery, window, cx)
    });
    let window = window.into();
    let view = view.unwrap();
    let list = cx.update(|cx| view.read(cx).connections.clone());
    cx.update_window(window, |_, window, cx| {
        list.update(cx, |list, cx| list.focus(window, cx));
    })
    .unwrap();
    cx.run_until_parked();
    let press = |cx: &mut TestAppContext, key: &str| {
        cx.simulate_keystrokes(window, key);
        cx.run_until_parked();
    };

    press(cx, "down");
    press(cx, "down");
    let selected = cx.update(|cx| list.read(cx).selected_index());
    assert_eq!(selected.map(|ix| ix.row), Some(1));

    press(cx, primary!("c"));
    assert_eq!(cx.update(|cx| view.read(cx).last), "menu.copy");

    // The context menu from the keyboard: the second item is Refresh
    press(cx, "shift-f10");
    press(cx, "down");
    press(cx, "down");
    press(cx, "enter");
    assert_eq!(cx.update(|cx| view.read(cx).last), "menu.refresh");

    press(cx, "delete");
    let open = |cx: &mut TestAppContext| {
        cx.update_window(window, |_, window, cx| window.has_active_dialog(cx))
            .unwrap()
    };
    assert!(open(cx));
    press(cx, "escape");
    assert!(!open(cx));
}
