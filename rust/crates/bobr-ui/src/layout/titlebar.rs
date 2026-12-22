//! The title bar of the main window where the desktop draws none.

use gpui_kit::component::TitleBar;
use gpui_kit::prelude::*;
use gpui_kit::{App, ClickEvent, Decorations, Window, div};

/// A Wayland compositor without server-side decorations, GNOME among them, leaves the window
/// without a title and without buttons to move, minimize, maximize or close it. `close` must do
/// what closing the window does, or unsaved text is not asked about.
pub(super) fn client(
    window: &Window,
    close: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Option<TitleBar> {
    matches!(window.window_decorations(), Decorations::Client { .. }).then(|| {
        TitleBar::new()
            .on_close_window(close)
            .child(div().child("Bobr"))
    })
}
