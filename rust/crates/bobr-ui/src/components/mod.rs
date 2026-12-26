//! Common elements. Fields, lists, menus, dialogs and notifications are the ones of GPUI Kit,
//! styled by the theme; only what the library lacks is here.

pub mod assets;
pub mod stub;

use gpui_kit::prelude::*;
use gpui_kit::{Img, img, rems};

use crate::theme::FONT_SIZE;

/// An icon of CE by its name in [`assets`], 16 px at 100 % and growing with the UI scale.
pub fn icon(name: &str) -> Img {
    img(format!("dbeaver/{name}"))
        .size(rems(16. / FONT_SIZE))
        .flex_none()
}

/// A key binding with the main modifier of the platform: Cmd on macOS, Ctrl elsewhere.
/// A macro, because `KeyBinding::new` takes a static string.
#[macro_export]
macro_rules! primary {
    ($key:literal) => {
        if cfg!(target_os = "macos") {
            concat!("cmd-", $key)
        } else {
            concat!("ctrl-", $key)
        }
    };
}
