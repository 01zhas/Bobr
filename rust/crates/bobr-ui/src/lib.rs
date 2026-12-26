//! Look and input of the Bobr client: themes, icons and the string catalog.

rust_i18n::i18n!("locales", fallback = "en");

pub mod admin;
pub mod cli;
pub mod components;
pub mod connection;
pub mod dashboard;
pub mod debug;
pub mod diagnostics;
pub mod drivers;
pub mod editor;
pub mod erd;
pub mod extensions;
pub mod generate;
pub mod gis;
pub mod git;
pub mod grid;
pub mod i18n;
pub mod layout;
pub mod navigator;
pub mod objects;
pub mod policy;
pub mod results;
pub mod settings;
pub mod tasks;
pub mod theme;
pub mod transfer;
pub mod viewers;

use gpui_kit::App;

/// Sets up the component library for Bobr: light or dark theme as the system has it.
pub fn init(cx: &mut App) {
    gpui_kit::init(cx);
    theme::init(cx);
    components::stub::init(cx);
    grid::init(cx);
    results::modes::init(cx);
    editor::view::bind_keys(cx);
}
