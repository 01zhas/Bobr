//! The main window of the client: menu bar, the dock with its panels and editors, status line.
//! The places of the panels are those of the DBeaver perspective.

mod cards;
pub mod commands;
pub mod data;
pub mod panels;
pub mod status;
mod terminal;
mod titlebar;
pub mod toolbar;
pub mod value;
pub(crate) mod window;

pub use panels::{EditorPanel, Source, ToolPanel};
pub use window::MainWindow;

use gpui_kit::App;

/// Registers the panels and key bindings. Call once, after [`crate::init`].
pub fn init(cx: &mut App) {
    panels::register(cx);
    value::register(cx);
    crate::objects::register(cx);
    crate::admin::register(cx);
    crate::debug::register(cx);
    crate::dashboard::view::register(cx);
    crate::tasks::register(cx);
    crate::erd::view::register(cx);
    commands::bind_keys(cx);
    crate::navigator::init(cx);
}
