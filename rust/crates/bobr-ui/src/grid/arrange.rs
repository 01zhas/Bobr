//! Whole rows and columns of the grid: choosing, moving, hiding and filling them, without a
//! window.

use bobr_data::{RowId, Value};

use super::{Grid, Place};

impl Grid {
    fn cursor(&self) -> Option<Place> {
        self.selection.as_ref().map(|s| s.cursor)
    }

    /// Selects the rows of the selection over all columns.
    pub fn select_rows(&mut self) {
        let Some(selection) = &self.selection else {
            return;
        };
        let (anchor, cursor) = (selection.anchor(), selection.cursor);
        self.select(Place {
            column: 0,
            ..anchor
        });
        self.extend(Place {
            column: usize::MAX,
            ..cursor
        });
    }

    /// Selects the columns of the selection over all rows.
    pub fn select_columns(&mut self) {
        let Some(selection) = &self.selection else {
            return;
        };
        let (anchor, cursor) = (selection.anchor(), selection.cursor);
        self.select(Place { row: 0, ..anchor });
        self.extend(Place {
            row: usize::MAX,
            ..cursor
        });
    }

    /// Moves the column of the cursor one place; the cursor goes with it.
    pub fn move_column(&mut self, right: bool) {
        let Some(cursor) = self.cursor() else {
            return;
        };
        let to = if right {
            cursor.column + 1
        } else {
            let Some(left) = cursor.column.checked_sub(1) else {
                return;
            };
            left
        };
        if to < self.columns.visible().len() {
            self.columns.move_visible(cursor.column, to);
            self.select(Place {
                column: to,
                ..cursor
            });
        }
    }

    /// Hides the selected columns, but never all of them.
    pub fn hide_columns(&mut self) {
        let chosen = self.selected_columns();
        if chosen.len() < self.columns.visible().len() {
            self.hide_all(&chosen);
        }
    }

    /// Hides the columns which have no value in any loaded row, but never all of them.
    pub fn hide_empty(&mut self) {
        let empty = |column: &usize| {
            self.table.order().iter().all(|&id| {
                self.table.row(id).is_some_and(|row| match &row[*column] {
                    Value::Null => true,
                    Value::Text(text) => text.is_empty(),
                    _ => false,
                })
            })
        };
        let visible = self.columns.visible();
        let chosen: Vec<usize> = visible.iter().copied().filter(empty).collect();
        if chosen.len() < visible.len() {
            self.hide_all(&chosen);
        }
    }

    fn hide_all(&mut self, columns: &[usize]) {
        let cursor = self.cursor();
        for &column in columns {
            self.columns.hide(column);
        }
        // the columns of a selection are fixed when it is made
        self.selection = None;
        if let Some(cursor) = cursor {
            self.select(cursor);
        }
    }

    /// Keeps the columns up to the cursor in place while the others scroll, or lets go.
    pub fn pin_columns(&mut self, pin: bool) {
        let count = self.cursor().filter(|_| pin).map_or(0, |c| c.column + 1);
        self.columns.pin(count);
    }

    /// The names of the selected columns, or of all visible ones, in the order of the screen.
    pub fn column_names(&self) -> String {
        let chosen = self.selected_columns();
        let names: Vec<&str> = self
            .columns
            .visible()
            .into_iter()
            .filter(|c| chosen.is_empty() || chosen.contains(c))
            .map(|c| self.columns.names[c].as_str())
            .collect();
        names.join("\t")
    }

    /// The numbers of the selected rows, as the first column of the grid shows them.
    pub fn row_numbers(&self) -> String {
        let Some(selection) = &self.selection else {
            return String::new();
        };
        let chosen: Vec<RowId> = selection.row_ids(&self.table).collect();
        let shown = self.table.order().iter().enumerate();
        let numbers: Vec<String> = shown
            .filter(|(_, id)| chosen.contains(id))
            .map(|(row, _)| (row + 1).to_string())
            .collect();
        numbers.join("\n")
    }

    /// The most characters any of the `rows` shows in a column, its name included.
    pub fn text_width(&self, column: usize, rows: usize) -> usize {
        let values = self.table.order().iter().take(rows).filter_map(|&id| {
            let value = self.table.row(id)?.swap_remove(column);
            let value = self.readable(column, value);
            let shown = self.transformed(column, &value);
            let text = shown.or_else(|| self.formats.text(&value));
            Some(super::model::one_line_of(text).chars().count())
        });
        let name = self.columns.names[column].chars().count();
        values.max().unwrap_or(0).max(name)
    }

    /// Adds a row over the cursor, empty or a copy of the row there.
    pub fn add_row_before(&mut self, duplicate: bool) -> Result<(), bobr_core::Error> {
        let Some(cursor) = self.cursor() else {
            return self.add_row(duplicate);
        };
        // [`Grid::add_row`] puts the row under the cursor, so the values are taken first
        let row = *self.table.order().get(cursor.row).ok_or_else(|| {
            bobr_core::Error::new(bobr_core::ErrorCode::InvalidArgument, "There is no row")
        })?;
        let values = duplicate.then(|| self.table.row(row)).flatten();
        self.insert_row(cursor.row, values)?;
        self.select(cursor);
        Ok(())
    }

    /// Writes into the selected cells what the row above or below the selection has there.
    pub fn copy_from_neighbor(&mut self, below: bool) {
        let cells = self.selected_cells();
        let order = self.table.order();
        let rows: Vec<usize> = order
            .iter()
            .enumerate()
            .filter(|(_, id)| cells.iter().any(|(row, _)| row == *id))
            .map(|(at, _)| at)
            .collect();
        let source = if below {
            rows.last().map(|last| last + 1)
        } else {
            rows.first().and_then(|first| first.checked_sub(1))
        };
        let Some(source) = source.and_then(|at| self.table.row(*order.get(at)?)) else {
            return;
        };
        let values: Vec<(RowId, usize, Value)> = cells
            .into_iter()
            .map(|(row, column)| (row, column, source[column].clone()))
            .filter(|(.., value)| !matches!(value, Value::Lob(_)))
            .collect();
        self.set_values(values);
    }

    /// Writes text separated by tabs and line feeds, as a spreadsheet copies it, into the cells
    /// from the top left of the selection. One value fills the whole selection. What does not fit
    /// into the loaded rows is left out; the first text a column cannot take is the error.
    pub fn paste(&mut self, text: &str) -> Result<(), bobr_core::Error> {
        let text = text.strip_suffix('\n').unwrap_or(text);
        let lines: Vec<Vec<&str>> = text
            .split('\n')
            .map(|line| {
                line.strip_suffix('\r')
                    .unwrap_or(line)
                    .split('\t')
                    .collect()
            })
            .collect();
        let cells = self.selected_cells();
        let visible = self.columns.visible();
        let order = self.table.order().to_vec();
        let at = |(row, column): &(RowId, usize)| {
            let row = order.iter().position(|id| id == row)?;
            Some((row, visible.iter().position(|c| c == column)?))
        };
        let Some((top, left)) = cells.first().and_then(at) else {
            return Ok(());
        };
        let targets: Vec<(RowId, usize, &str)> = match lines.as_slice() {
            [one] if one.len() == 1 => cells.iter().map(|&(r, c)| (r, c, one[0])).collect(),
            _ => lines
                .iter()
                .zip(order.iter().skip(top))
                .flat_map(|(line, &row)| {
                    let columns = visible.iter().skip(left);
                    line.iter()
                        .zip(columns)
                        .map(move |(&text, &column)| (row, column, text))
                })
                .collect(),
        };
        let start = self.undo.len();
        let mut first = Ok(());
        for (row, column, text) in targets {
            if self.editable(row, column).is_none() {
                continue;
            }
            if let Err(error) = self.set_text(row, column, text.to_owned()) {
                first = first.and(Err(error));
            }
        }
        self.group_steps(start);
        first
    }
}
