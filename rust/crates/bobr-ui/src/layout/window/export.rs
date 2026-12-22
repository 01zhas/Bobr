//! "Export data" of a result: the loaded rows as a CSV file, with the rules of the CSV export of
//! CE. The wizard with other formats is BOBR-126.

use std::fs::File;
use std::io::Write as _;
use std::path::PathBuf;

use bobr_core::csv::{self, CHECK_FORMULA, FORCE_QUOTES, NO_VALUE, ROW_END};
use bobr_data::Value;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{App, Context, Window};

use super::MainWindow;
use crate::grid::Grid;
use crate::i18n::tr;

/// The header and the visible columns of all loaded rows, in the order of the screen. NULL is
/// empty and an empty text is `""`. A value which was not read whole is not written.
fn csv_of(grid: &Grid) -> Option<String> {
    let columns = grid.columns.visible();
    let mut chars: Vec<u16> = Vec::new();
    let mut ends = Vec::new();
    let mut flags = Vec::new();
    let mut cell = |text: Option<&str>, last: bool| {
        chars.extend(text.unwrap_or_default().encode_utf16());
        ends.push(i32::try_from(chars.len()).ok()?);
        let kind = match text {
            None => NO_VALUE,
            Some("") => FORCE_QUOTES,
            Some(_) => CHECK_FORMULA,
        };
        flags.push(if last { kind | ROW_END } else { kind });
        Some(())
    };
    for (place, &column) in columns.iter().enumerate() {
        cell(
            Some(&grid.columns.names[column]),
            place + 1 == columns.len(),
        )?;
    }
    for &id in grid.table.order() {
        let row = grid.table.row(id)?;
        for (place, &column) in columns.iter().enumerate() {
            if matches!(row[column], Value::Lob(_)) {
                return None;
            }
            cell(row[column].text().as_deref(), place + 1 == columns.len())?;
        }
    }
    let unit = |c: char| [c as u16];
    let (quote, delimiter, line) = (unit('"'), unit(','), unit('\n'));
    let format = csv::Format {
        quote: &quote,
        delimiter: &delimiter,
        row_delimiter: &line,
        line_break: &[],
    };
    let block = csv::Block {
        chars: &chars,
        ends: &ends,
        flags: &flags,
    };
    let mut out = vec![0; csv::max_len(&format, &block)?];
    let written = csv::encode_block(&format, &block, &mut out).ok()?;
    Some(String::from_utf16_lossy(&out[..written]))
}

/// A file which is there already is left as it is.
fn write_new(path: &PathBuf, text: &str) -> std::io::Result<()> {
    File::create_new(path)?.write_all(text.as_bytes())
}

impl MainWindow {
    /// Asks for the file and writes the rows of the tab of results to it.
    pub(super) fn export_rows(
        &mut self,
        number: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(grid) = self.console.grid_of(number) else {
            return;
        };
        if grid.read(cx).state.read(cx).delegate().more {
            self.report(tr("console.export_unread"), window, cx);
            return;
        }
        let folder = std::env::home_dir().unwrap_or_default();
        let suggested = folder.join("export.csv").to_string_lossy().into_owned();
        let path = cx.new(|cx| InputState::new(window, cx));
        path.update(cx, |input, cx| input.set_value(suggested, window, cx));
        let this = cx.weak_entity();
        let field = path.clone();
        window.open_dialog(cx, move |dialog, _, _| {
            let (this, grid, path) = (this.clone(), grid.clone(), field.clone());
            let export = move |window: &mut Window, cx: &mut App| {
                let path = PathBuf::from(path.read(cx).value().as_ref());
                let text = csv_of(&grid.read(cx).state.read(cx).delegate().grid);
                let written = match text {
                    Some(text) => write_new(&path, &text).map_err(|e| e.to_string()),
                    None => Err(tr("console.export_partial")),
                };
                let message = match written {
                    Ok(()) => format!("{} {}", tr("console.exported"), path.display()),
                    Err(error) => format!("{}: {error}", path.display()),
                };
                window.close_dialog(cx);
                _ = this.update(cx, |this, cx| this.report(message, window, cx));
            };
            let confirm = export.clone();
            dialog
                .title(tr("results.export"))
                .child(
                    v_flex()
                        .gap_1()
                        .child(tr("console.export_path"))
                        .child(Input::new(&field)),
                )
                .on_ok(move |_, window, cx| {
                    export(window, cx);
                    false
                })
                .footer(
                    h_flex()
                        .gap_2()
                        .justify_end()
                        .child(
                            Button::new("export")
                                .label(tr("results.export"))
                                .primary()
                                .on_click(move |_, window, cx| confirm(window, cx)),
                        )
                        .child(
                            Button::new("cancel")
                                .label(tr("button.cancel"))
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        ),
                )
        });
        path.update(cx, |input, cx| input.focus(window, cx));
    }
}

#[cfg(test)]
mod tests {
    use bobr_data::Table;

    use super::*;

    #[test]
    fn rows_are_written_with_the_rules_of_ce() {
        let mut table = Table::new(2, 1 << 20);
        let text = |t: &str| Value::Text(t.into());
        let rows = vec![
            vec![Value::Int(1), Value::Null],
            vec![Value::Int(2), text("")],
            vec![Value::Int(3), text("=1+1")],
            vec![Value::Int(4), text("say \"a,b\"\nc")],
        ];
        table.append(rows).expect("the rows fit");
        let grid = Grid::new(table, vec!["id".into(), "txt".into()]);
        assert_eq!(
            csv_of(&grid).as_deref(),
            Some("id,txt\n1,\n2,\"\"\n3,'=1+1\n4,\"say \"\"a,b\"\"\nc\"\n")
        );
    }
}
