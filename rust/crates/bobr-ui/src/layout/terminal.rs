//! The SQL terminal: what the statements of a script tab answered, as text. A tab has its own,
//! which the panel shows while the tab is the current one.

use bobr_data::Value;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::dock::{BasePanel, Panel, PanelEvent};
use gpui_kit::prelude::*;
use gpui_kit::{
    App, Context, EventEmitter, FocusHandle, Focusable, ScrollHandle, Subscription, Window, div,
};

use super::panels::Shared;
use crate::grid::one_line;
use crate::i18n::tr;

pub const TERMINAL: &str = "terminal";
/// Bytes of text one tab keeps, and lines of it the panel draws.
const KEPT: usize = 1 << 20;
const DRAWN: usize = 2000;

/// The result as a table of text, the way the plain text view of CE prints it.
pub fn table(columns: &[(String, String)], rows: &[Vec<Value>]) -> String {
    let mut widths: Vec<usize> = columns.iter().map(|(n, _)| n.chars().count()).collect();
    let cells: Vec<Vec<String>> = rows
        .iter()
        .map(|row| row.iter().map(one_line).collect())
        .collect();
    for row in &cells {
        for (width, cell) in widths.iter_mut().zip(row) {
            *width = (*width).max(cell.chars().count());
        }
    }
    let line = |cells: &mut dyn Iterator<Item = &str>| {
        let padded = cells.zip(&widths).map(|(c, w)| format!("{c:<w$}|"));
        padded.collect::<String>() + "\n"
    };
    let mut text = line(&mut columns.iter().map(|(name, _)| name.as_str()));
    for width in &widths {
        text += &"-".repeat(*width);
        text.push('+');
    }
    text.push('\n');
    for row in &cells {
        text += &line(&mut row.iter().map(String::as_str));
    }
    text
}

/// Adds to the text of a tab, forgetting whole lines from the start when it grows too long.
pub fn append(text: &mut String, more: &str) {
    text.push_str(more);
    if text.len() > KEPT {
        let mut from = text.len() - KEPT;
        while !text.is_char_boundary(from) {
            from += 1;
        }
        let from = text[from..].find('\n').map_or(from, |at| from + at + 1);
        text.drain(..from);
    }
}

pub struct TerminalPanel {
    focus: FocusHandle,
    scroll: ScrollHandle,
    _shared: Subscription,
}

impl TerminalPanel {
    pub(crate) fn new(cx: &mut Context<Self>) -> Self {
        // Another current tab, or new text of one
        let shared = cx.observe_global::<Shared>(|this, cx| {
            this.scroll.scroll_to_bottom();
            cx.notify();
        });
        Self {
            focus: cx.focus_handle(),
            scroll: ScrollHandle::new(),
            _shared: shared,
        }
    }
}

impl Render for TerminalPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let editor = cx.global::<Shared>().active.as_ref();
        let text = editor
            .and_then(|editor| editor.upgrade())
            .and_then(|editor| editor.read(cx).terminal.clone())
            .unwrap_or_default();
        let skipped = text.lines().count().saturating_sub(DRAWN);
        div()
            .id("terminal")
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .p_2()
            .font_family(cx.theme().mono_font_family.clone())
            .text_sm()
            .whitespace_nowrap()
            .children(
                text.lines()
                    .skip(skipped)
                    .map(|line| div().min_h_4().child(line.to_owned())),
            )
    }
}

impl BasePanel for TerminalPanel {
    fn panel_name(&self) -> &'static str {
        TERMINAL
    }

    fn closable(&self, _: &App) -> bool {
        false
    }
}

impl Panel for TerminalPanel {
    fn title(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        tr("command.terminal")
    }
}

impl EventEmitter<PanelEvent> for TerminalPanel {}

impl Focusable for TerminalPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_result_is_a_table_of_text() {
        let columns = [
            ("id".to_owned(), "int4".to_owned()),
            ("v".to_owned(), "text".to_owned()),
        ];
        let rows = [vec![Value::Int(1), Value::Text("abc".into())]];
        assert_eq!(table(&columns, &rows), "id|v  |\n--+---+\n1 |abc|\n");
    }

    #[test]
    fn old_lines_are_forgotten() {
        let mut text = "first\n".to_owned();
        append(&mut text, &"x\n".repeat(KEPT / 2));
        assert!(text.len() <= KEPT && text.starts_with("x\n"));
    }
}
