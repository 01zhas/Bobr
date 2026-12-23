//! The status line of DBeaver CE: what is open on the left, then time zone, locale, and for the
//! editor its write mode, input mode, caret and selection.

use gpui_kit::component::input::RopeExt as _;
use gpui_kit::component::{ActiveTheme as _, h_flex};
use gpui_kit::prelude::*;
use gpui_kit::{App, Context, Div, Entity, div};

use super::panels::EditorPanel;
use super::window::MainWindow;
use crate::i18n::tr;

/// `line : column : offset`, counted in characters from 1, 1 and 0, and the selection as
/// `characters | lines`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Caret {
    pub position: String,
    pub selection: Option<String>,
}

pub fn caret(editor: &Entity<EditorPanel>, cx: &App) -> Caret {
    let state = editor.read(cx).state.read(cx);
    let text = state.text();
    let position = state.cursor_position();
    let selected = state.selected_range();
    let selection = (!selected.is_empty()).then(|| {
        let characters =
            text.byte_to_char_idx(selected.end) - text.byte_to_char_idx(selected.start);
        let lines = text.offset_to_position(selected.end).line
            - text.offset_to_position(selected.start).line
            + 1;
        format!("Sel: {characters} | {lines}")
    });
    Caret {
        position: format!(
            "{} : {} : {}",
            position.line + 1,
            position.character + 1,
            text.byte_to_char_idx(state.cursor())
        ),
        selection,
    }
}

/// The name of the system time zone, `UTC` when the system does not say.
pub(crate) fn time_zone() -> String {
    std::env::var("TZ")
        .ok()
        .or_else(|| {
            let link = std::fs::read_link("/etc/localtime").ok()?;
            let link = link.to_str()?;
            Some(link.split_once("zoneinfo/")?.1.to_owned())
        })
        .filter(|zone| !zone.is_empty())
        .unwrap_or_else(|| "UTC".to_owned())
}

/// The locale of the system, such as `ru_KZ`.
fn locale() -> String {
    ["LC_ALL", "LC_CTYPE", "LANG"]
        .iter()
        .find_map(|name| std::env::var(name).ok().filter(|value| !value.is_empty()))
        .and_then(|value| value.split('.').next().map(str::to_owned))
        .unwrap_or_else(|| "en_US".to_owned())
}

fn part(text: String, cx: &App) -> Div {
    div()
        .px_2()
        .border_l_1()
        .border_color(cx.theme().border)
        .child(text)
}

pub(super) fn status_line(
    left: String,
    editor: Option<Entity<EditorPanel>>,
    cx: &mut Context<MainWindow>,
) -> impl IntoElement {
    let caret = editor.map(|editor| caret(&editor, cx));
    h_flex()
        .id("status-line")
        .w_full()
        .min_h_5()
        .border_t_1()
        .border_color(cx.theme().border)
        .child(div().flex_1().min_w_0().px_2().truncate().child(left))
        .child(part(time_zone(), cx))
        .child(part(locale(), cx))
        .when_some(caret, |line, caret| {
            line.child(part(tr("status.writable"), cx))
                .child(part(tr("status.insert"), cx))
                .child(part(caret.position, cx))
                .when_some(caret.selection, |line, selection| {
                    line.child(part(selection, cx))
                })
        })
}
