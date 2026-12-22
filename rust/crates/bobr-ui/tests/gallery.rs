//! Headless tests: a real element tree and real events, a fake platform window.

// No glob import of `gpui_kit`: `gpui_kit::test` would replace the `#[test]` of its own macro
use bobr_ui::theme;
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
