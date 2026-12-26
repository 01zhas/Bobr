//! The look of `docs/bobr/ui-style.md`: fonts, shapes and the dark colours "Graphite". The light
//! colours are still those of CE on Linux.

use std::borrow::Cow;
use std::sync::atomic::{AtomicBool, Ordering};

use gpui_kit::component::{ActiveTheme as _, Theme, ThemeMode, ThemeRegistry};
use gpui_kit::{App, BoxShadow, Window, hsla, px};

const LIGHT: &str = "Bobr Light";
const DARK: &str = "Bobr Graphite";
/// UI font size at 100 %. The library uses it as the rem size, so controls scale with it.
pub const FONT_SIZE: f32 = 13.;
/// Font size of SQL and other code at 100 %.
const MONO_FONT_SIZE: f32 = 12.5;
/// The weights which the interface uses, so that it looks the same on every system.
const FONTS: [&[u8]; 5] = [
    include_bytes!("fonts/Onest-Regular.ttf"),
    include_bytes!("fonts/Onest-Medium.ttf"),
    include_bytes!("fonts/Onest-SemiBold.ttf"),
    include_bytes!("fonts/FiraCode-Regular.ttf"),
    include_bytes!("fonts/FiraCode-Bold.ttf"),
];

pub(crate) fn init(cx: &mut App) {
    cx.text_system()
        .add_fonts(FONTS.map(Cow::Borrowed).to_vec())
        .expect("the built-in fonts are valid");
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
    DARK_MODE.store(cx.theme().is_dark(), Ordering::Relaxed);
}

/// Icons are made without the context, so the mode is kept here for them too.
static DARK_MODE: AtomicBool = AtomicBool::new(false);

pub(crate) fn is_graphite() -> bool {
    DARK_MODE.load(Ordering::Relaxed)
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
    DARK_MODE.store(mode.is_dark(), Ordering::Relaxed);
    Theme::update(cx, |theme| {
        theme.font_size = px(FONT_SIZE * scale);
        theme.mono_font_size = px(MONO_FONT_SIZE * scale);
    });
}

/// The shadow of a panel and of what pops up over the window.
pub fn panel_shadow(cx: &App) -> Vec<BoxShadow> {
    let (shade, edge) = if cx.theme().is_dark() {
        (0.38, 0.05)
    } else {
        (0.14, 0.)
    };
    vec![
        BoxShadow::new(px(0.), px(5.), hsla(0., 0., 0., shade)).blur_radius(px(13.)),
        BoxShadow::new(px(0.), px(1.), hsla(0., 0., 1., edge)).inset(),
    ]
}

/// The shadow of the selected tab.
pub fn tab_shadow(cx: &App) -> Vec<BoxShadow> {
    let (shade, edge) = if cx.theme().is_dark() {
        (0.35, 0.06)
    } else {
        (0.12, 0.)
    };
    vec![
        BoxShadow::new(px(0.), px(2.), hsla(0., 0., 0., shade)).blur_radius(px(5.)),
        BoxShadow::new(px(0.), px(1.), hsla(0., 0., 1., edge)).inset(),
    ]
}
