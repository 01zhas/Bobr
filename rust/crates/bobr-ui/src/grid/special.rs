//! Advanced copy and paste, and the default value of a cell, as the commands of the same names
//! of CE.

use bobr_core::Error;
use bobr_data::{Date, DateTime, NumberKind, RowId, Time, UtcOffset, Value};
use jiff::ZonedDateTime;

use super::model::{CopyRefused, Grid};

/// What "Advanced Copy" asks. The defaults are those of CE.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CopySettings {
    pub header: bool,
    pub row_numbers: bool,
    /// Quotes a value which contains a column or row delimiter.
    pub quote_cells: bool,
    pub force_quotes: bool,
    pub html: bool,
    /// The text an editor would start with instead of the text the grid shows.
    pub editable_format: bool,
    pub column_delimiter: String,
    pub row_delimiter: String,
    pub quote: String,
}

impl Default for CopySettings {
    fn default() -> Self {
        Self {
            header: true,
            row_numbers: false,
            quote_cells: true,
            force_quotes: false,
            html: false,
            editable_format: false,
            column_delimiter: "\t".to_owned(),
            row_delimiter: "\n".to_owned(),
            quote: "\"".to_owned(),
        }
    }
}

/// What "Advanced Paste" asks. The defaults are those of CE.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PasteSettings {
    pub multiple_rows: bool,
    /// Writes into new rows before the selection instead of the rows there are.
    pub new_rows: bool,
    pub ignore_quotes: bool,
    pub nulls: bool,
    /// The text which stands for NULL, in any case of its letters.
    pub null_mark: String,
}

impl Default for PasteSettings {
    fn default() -> Self {
        Self {
            multiple_rows: true,
            new_rows: false,
            ignore_quotes: false,
            nulls: false,
            null_mark: String::new(),
        }
    }
}

/// Lines and cells of text separated by tabs and line feeds. A cell which starts with a quote
/// and has a closing quote before a separator may hold separators itself.
pub fn parse_lines(text: &str, multiple_rows: bool, ignore_quotes: bool) -> Vec<Vec<String>> {
    let chars: Vec<char> = text.chars().collect();
    let ends_cell = |at: usize| matches!(chars.get(at), None | Some('\t' | '\r' | '\n'));
    let mut lines = Vec::new();
    let mut line = Vec::new();
    let mut cell = String::new();
    let mut quoted = false;
    for (at, &c) in chars.iter().enumerate() {
        if quoted && c != '"' {
            cell.push(c);
            continue;
        }
        match c {
            '\t' | '\n' => {
                line.push(std::mem::take(&mut cell));
                if c == '\n' && multiple_rows {
                    lines.push(std::mem::take(&mut line));
                }
            }
            '\r' => {}
            '"' if !ignore_quotes && quoted && ends_cell(at + 1) => quoted = false,
            '"' if !ignore_quotes
                && !quoted
                && cell.is_empty()
                && (at + 1..chars.len()).any(|k| chars[k] == '"' && ends_cell(k + 1)) =>
            {
                quoted = true;
            }
            c => cell.push(c),
        }
    }
    if !cell.is_empty() {
        line.push(cell);
    }
    if !line.is_empty() {
        lines.push(line);
    }
    lines
}

/// `text` with every `needle`, in any case of its letters, replaced.
fn replaced(text: &str, needle: &str, with: &str) -> String {
    let same = |a: char, b: char| a == b || a.to_lowercase().eq(b.to_lowercase());
    let mut out = String::new();
    let mut rest = text;
    while let Some(first) = rest.chars().next() {
        let mut ahead = rest.chars();
        if !needle.is_empty()
            && needle
                .chars()
                .all(|n| ahead.next().is_some_and(|c| same(c, n)))
        {
            out.push_str(with);
            rest = ahead.as_str();
        } else {
            out.push(first);
            rest = &rest[first.len_utf8()..];
        }
    }
    out
}

/// What CE puts into a cell of the type; `None` for a type it has no default for.
fn default_of(kind: &str, now: &ZonedDateTime) -> Option<Value> {
    let date = || Date::new(now.year().into(), now.month() as u8, now.day() as u8).ok();
    let time = || {
        Time::new(
            now.hour() as u8,
            now.minute() as u8,
            now.second() as u8,
            now.subsec_nanosecond() as u32 / 1000 * 1000,
        )
        .ok()
    };
    let offset = || UtcOffset::new(now.offset().seconds()).ok();
    let stamp = || {
        Some(DateTime {
            date: date()?,
            time: time()?,
        })
    };
    Some(match kind {
        "bool" => Value::Bool(false),
        "int2" | "int4" | "int8" | "smallserial" | "serial" | "bigserial" | "oid" => Value::Int(0),
        "numeric" => Value::parse_number("0", NumberKind::Decimal).ok()?,
        "float4" => Value::Float(0.0),
        "float8" => Value::Double(0.0),
        "text" | "varchar" | "bpchar" | "char" | "name" => Value::Text(String::new()),
        "date" => Value::Date(date()?),
        "time" => Value::Time(time()?),
        "timetz" => Value::TimeTz(time()?, offset()?),
        "timestamp" => Value::Timestamp(stamp()?),
        "timestamptz" => Value::TimestampTz {
            local: stamp()?,
            offset: offset()?,
            zone: None,
        },
        _ => return None,
    })
}

impl Grid {
    pub fn copy_special(&self, settings: &CopySettings) -> Result<String, CopyRefused> {
        let CopySettings {
            column_delimiter: column,
            row_delimiter: row,
            quote,
            ..
        } = settings;
        // CE quotes nothing when one cell is copied, unless it is told to quote everything
        let quote_cells = settings.quote_cells && self.selected_cells().len() > 1;
        let quoted = |text: String, name: bool| {
            let needed = !name
                && (settings.force_quotes
                    || quote_cells
                        && (!column.is_empty() && text.contains(column.as_str())
                            || !row.is_empty() && text.contains(row.as_str())));
            if needed {
                format!("{quote}{text}{quote}")
            } else {
                text
            }
        };
        let editable = settings.editable_format;
        if !settings.html {
            return self.join_selected(
                editable,
                settings.header,
                settings.row_numbers,
                column,
                row,
                quoted,
            );
        }
        let escape = |text: String| {
            text.replace('&', "&amp;")
                .replace('<', "&lt;")
                .replace('>', "&gt;")
        };
        let cells = |text: String, name: bool| {
            let tag = if name { "th" } else { "td" };
            format!("<{tag}>{}</{tag}>", escape(quoted(text, name)))
        };
        let rows = self.join_selected(
            editable,
            settings.header,
            settings.row_numbers,
            "",
            "</tr>\n<tr>",
            cells,
        )?;
        Ok(format!("<table border=\"1\">\n<tr>{rows}</tr>\n</table>\n"))
    }

    /// Writes pasted text from the top left of the selection. A selection of more than one cell
    /// limits where it goes; rows are added when one cell is selected and they run out.
    pub fn paste_special(&mut self, text: &str, settings: &PasteSettings) -> Result<(), Error> {
        let lines = parse_lines(text, settings.multiple_rows, settings.ignore_quotes);
        let cells = self.selected_cells();
        let visible = self.columns.visible();
        let order = self.table.order();
        let places: Vec<(usize, usize)> = cells
            .iter()
            .filter_map(|(row, column)| {
                let row = order.iter().position(|id| id == row)?;
                Some((row, visible.iter().position(|c| c == column)?))
            })
            .collect();
        let rows = |p: &(usize, usize)| p.0;
        let columns = |p: &(usize, usize)| p.1;
        let top = places.iter().map(rows).min().unwrap_or(0);
        let bottom = places.iter().map(rows).max().unwrap_or(0);
        let left = places.iter().map(columns).min().unwrap_or(0);
        let right = places.iter().map(columns).max().unwrap_or(0);
        if places.len() > 1 && places.len() != (bottom - top + 1) * (right - left + 1) {
            return Err(Error::new(
                bobr_core::ErrorCode::InvalidArgument,
                "Cannot paste into several selected ranges",
            ));
        }
        let start = self.undo.len();
        let ranged = places.len() > 1;
        if settings.new_rows {
            for at in 0..lines.len() {
                self.insert_row(top + at, None)?;
            }
        } else if !ranged {
            while top + lines.len() > self.rows() {
                self.insert_row(self.rows(), None)?;
            }
        }
        let order = self.table.order().to_vec();
        let mut first = Ok(());
        for (line, at) in lines.iter().zip(top..) {
            let Some(&row) = order.get(at) else {
                break;
            };
            if ranged && !settings.new_rows && at > bottom {
                break;
            }
            for (text, column_at) in line.iter().zip(left..) {
                let Some(&column) = visible.get(column_at) else {
                    break;
                };
                if ranged && right > left && column_at > right {
                    break;
                }
                if settings.nulls && text.eq_ignore_ascii_case(&settings.null_mark) {
                    if let Err(error) = self.set_value(row, column, Value::Null) {
                        first = first.and(Err(error));
                    }
                } else if self.editable(row, column).is_some()
                    && let Err(error) = self.set_text(row, column, text.clone())
                {
                    first = first.and(Err(error));
                }
            }
        }
        self.group_steps(start);
        first
    }

    /// Replaces `text` in any case of its letters, in the cell under the cursor or in all
    /// loaded cells of the shown columns. Gives how many cells changed; a cell whose type cannot
    /// take the result stays.
    pub fn replace(&mut self, text: &str, with: &str, all: bool) -> usize {
        let cells: Vec<(RowId, usize)> = if all {
            let columns = self.columns.visible();
            let rows = self.table.order().iter();
            rows.flat_map(|&row| columns.iter().map(move |&column| (row, column)))
                .collect()
        } else {
            let cursor = self.selection.as_ref().map(|s| s.cursor);
            cursor.and_then(|c| self.cell(c)).into_iter().collect()
        };
        let start = self.undo.len();
        let mut changed = 0;
        for (row, column) in cells {
            let Some(before) = self.editable(row, column) else {
                continue;
            };
            let after = replaced(&before, text, with);
            if after != before && self.set_text(row, column, after).is_ok() {
                changed += 1;
            }
        }
        self.group_steps(start);
        changed
    }

    /// Puts a new random UUID into every selected cell which can take one.
    pub fn generate_uuid(&mut self) {
        let values: Vec<(RowId, usize, Value)> = self
            .selected_cells()
            .into_iter()
            .filter_map(|(row, column)| {
                let new = uuid::Uuid::new_v4();
                let value = match self.types.get(column)?.as_str() {
                    "uuid" => Value::Uuid(new.as_u128()),
                    "text" | "varchar" | "bpchar" => Value::Text(new.to_string()),
                    _ => return None,
                };
                Some((row, column, value))
            })
            .collect();
        self.set_values(values);
    }

    /// Puts into every selected cell the default of its type, as CE does: false, zero, an empty
    /// text or the current time. It is not the default of the column in the database.
    pub fn set_default(&mut self) {
        let now = ZonedDateTime::now();
        let values: Vec<(RowId, usize, Value)> = self
            .selected_cells()
            .into_iter()
            .filter_map(|(row, column)| {
                let kind = self.types.get(column)?;
                Some((row, column, default_of(kind, &now)?))
            })
            .collect();
        self.set_values(values);
    }
}
