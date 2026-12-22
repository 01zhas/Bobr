//! Colors and fonts taken from the light and dark themes of CE on Linux.

use gpui_kit::component::{ActiveTheme as _, Theme, ThemeMode, ThemeRegistry};
use gpui_kit::{App, Window, px};

const LIGHT: &str = "DBeaver CE Light";
const DARK: &str = "DBeaver CE Dark";
/// UI font size at 100 %. The library uses it as the rem size, so controls scale with it.
pub const FONT_SIZE: f32 = 13.;

pub(crate) fn init(cx: &mut App) {
    let registry = ThemeRegistry::global_mut(cx);
    registry
        .load_themes_from_str(include_str!("theme.json"))
        .expect("theme.json is valid");
    let light = registry.themes()[LIGHT].clone();
    let dark = registry.themes()[DARK].clone();
    Theme::update(cx, |theme| {
        theme.light_theme = light;
        theme.dark_theme = dark;
    });
    Theme::sync_system_appearance(None, cx);
}

/// Follows the light or dark appearance of the system while the window is open.
pub fn follow_system(window: &mut Window) {
    window
        .observe_window_appearance(|window, cx| {
            let mode = ThemeMode::from(window.appearance());
            apply(mode, scale(cx), cx);
        })
        .detach();
}

/// The UI scale in effect.
pub fn scale(cx: &App) -> f32 {
    f32::from(cx.theme().font_size) / FONT_SIZE
}

/// Applies a mode and a UI scale, where 1.0 is 100 %.
pub fn apply(mode: ThemeMode, scale: f32, cx: &mut App) {
    // The change reloads the theme with its own font size, so the size is set after it
    Theme::change(mode, None, cx);
    Theme::update(cx, |theme| {
        theme.font_size = px(FONT_SIZE * scale);
        theme.mono_font_size = px(FONT_SIZE * scale);
    });
}
