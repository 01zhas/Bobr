//! Common elements. Fields, lists, menus, dialogs and notifications are the ones of GPUI Kit,
//! styled by the theme; only what the library lacks is here.

pub mod assets;

use gpui_kit::prelude::*;
use gpui_kit::{Img, img, px};

/// An icon of CE by its name in [`assets`].
pub fn icon(name: &str) -> Img {
    img(format!("dbeaver/{name}")).size(px(16.)).flex_none()
}
