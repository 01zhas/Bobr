//! Changing rows of the grid: the journal of [`bobr_data::Table`] with an undo on top.
//!
//! Rows are named by their id, so a change stays with its row through sorting and filtering.
//! Nothing here reaches a database.

use bobr_core::{Error, ErrorCode};
use bobr_data::{NumberKind, RowId, Value};

use super::{Grid, Place};

#[derive(Debug)]
pub(super) enum Step {
    Cell {
        row: RowId,
        column: usize,
        before: Value,
    },
    Added(RowId),
    /// A received row which was marked as removed.
    Removed(RowId),
    /// A new row which was removed, so it has to be made again.
    Dropped {
        row: RowId,
        position: usize,
        values: Vec<Value>,
    },
    /// One action of the user.
    Group(Vec<Step>),
}

impl Step {
    /// A row which was made again has a new id; the older steps must name it.
    fn rename(&mut self, from: RowId, to: RowId) {
        match self {
            Self::Cell { row, .. }
            | Self::Dropped { row, .. }
            | Self::Added(row)
            | Self::Removed(row) => {
                if *row == from {
                    *row = to;
                }
            }
            Self::Group(steps) => steps.iter_mut().for_each(|s| s.rename(from, to)),
        }
    }
}

/// The value of typed text, by the kind of the value which was there. Text which replaces a date
/// and the like stays text: the database reads it when it is saved.
fn typed(before: &Value, text: String) -> Result<Value, Error> {
    let number = |kind| Value::parse_number(&text, kind);
    match before {
        Value::Int(_) => number(NumberKind::Integer),
        Value::Decimal(_) => number(NumberKind::Decimal),
        Value::Float(_) => number(NumberKind::Float),
        Value::Double(_) => number(NumberKind::Double),
        Value::Bool(_) if text.eq_ignore_ascii_case("true") => Ok(Value::Bool(true)),
        Value::Bool(_) if text.eq_ignore_ascii_case("false") => Ok(Value::Bool(false)),
        Value::Bool(_) if !text.is_empty() => Err(Error::new(
            ErrorCode::InvalidArgument,
            "A boolean is true or false",
        )),
        Value::Text(_) => Ok(Value::Text(text)),
        _ if text.is_empty() => Ok(Value::Null),
        _ => Ok(Value::Text(text)),
    }
}

/// Whether a value can be replaced by typed text.
fn typable(value: &Value) -> bool {
    match value {
        Value::Bytes(_) | Value::Array(_) | Value::Struct { .. } | Value::Lob(_) => false,
        _ => value.is_replaceable(),
    }
}

impl Grid {
    /// The row and table column at a place of the screen.
    pub fn cell(&self, place: Place) -> Option<(RowId, usize)> {
        let row = *self.table.order().get(place.row)?;
        Some((row, *self.columns.visible().get(place.column)?))
    }

    /// The text an editor of this cell starts with; `None` when text cannot edit it.
    pub fn editable(&self, row: RowId, column: usize) -> Option<String> {
        if column >= self.width() {
            return None;
        }
        let value = self.table.row(row)?.swap_remove(column);
        let value = self.readable(column, value);
        (typable(&value) && !self.table.is_removed(row)).then(|| value.text().unwrap_or_default())
    }

    fn change(&mut self, row: RowId, column: usize, value: Value) -> Result<Option<Step>, Error> {
        if column >= self.width() {
            return Ok(None);
        }
        let Some(before) = self.table.row(row).map(|mut r| r.swap_remove(column)) else {
            return Ok(None);
        };
        Ok(self.table.set(row, column, value)?.then_some(Step::Cell {
            row,
            column,
            before,
        }))
    }

    /// Puts a value of any type into a cell, as one step which can be taken back.
    pub fn set_value(&mut self, row: RowId, column: usize, value: Value) -> Result<(), Error> {
        let step = self.change(row, column, value)?;
        self.undo.extend(step);
        Ok(())
    }

    /// Takes the text of the editor of a cell. Unchanged text changes nothing.
    pub fn set_text(&mut self, row: RowId, column: usize, text: String) -> Result<(), Error> {
        let Some(shown) = self.row(row).map(|mut r| r.swap_remove(column)) else {
            return Ok(());
        };
        let readable = |value: &Value| self.readable(column, value.clone()).text();
        if readable(&shown).unwrap_or_default() == text {
            return Ok(());
        }
        // The text of the received value takes the edit back, whatever its type
        let original = self.table.original(row).map(|mut r| r.swap_remove(column));
        let value = match original {
            Some(original) if readable(&original).as_deref() == Some(&*text) => original,
            Some(original) if !original.is_null() => typed(&original, text)?,
            _ => typed(&shown, text)?,
        };
        let step = self.change(row, column, value)?;
        self.undo.extend(step);
        Ok(())
    }

    fn selected_rows(&self) -> Vec<RowId> {
        let selection = self.selection.as_ref();
        selection.map_or_else(Vec::new, |s| s.row_ids(&self.table).collect())
    }

    /// Makes every selected cell NULL. Cells which cannot be changed stay.
    pub fn set_null(&mut self) {
        let mut steps = Vec::new();
        for (row, column) in self.selected_cells() {
            if let Ok(step) = self.change(row, column, Value::Null) {
                steps.extend(step);
            }
        }
        if !steps.is_empty() {
            self.undo.push(Step::Group(steps));
        }
    }

    /// Adds a row under the cursor, empty or a copy of the row there, and selects it.
    pub fn add_row(&mut self, duplicate: bool) -> Result<(), Error> {
        let cursor = self.selection.as_ref().map(|s| s.cursor);
        let values = cursor
            .filter(|_| duplicate)
            .and_then(|c| self.table.row(*self.table.order().get(c.row)?));
        let position = cursor.map_or(0, |c| c.row + 1);
        self.insert_row(position, values)?;
        self.select(Place {
            row: position.min(self.rows().saturating_sub(1)),
            column: cursor.map_or(0, |c| c.column),
        });
        Ok(())
    }

    /// Puts a new row at `position`; without values it is empty.
    pub(super) fn insert_row(
        &mut self,
        position: usize,
        values: Option<Vec<Value>>,
    ) -> Result<(), Error> {
        let columns = self.width();
        // Large values stay with their row
        let values = values.map_or_else(
            || vec![Value::Null; columns],
            |row| {
                let kept = |v| match v {
                    Value::Lob(_) => Value::Null,
                    v => v,
                };
                row.into_iter().take(columns).map(kept).collect()
            },
        );
        let row = self.table.add(position.min(self.rows()), values)?;
        self.undo.push(Step::Added(row));
        Ok(())
    }

    /// Puts several values into cells as one step which can be taken back. Cells which cannot
    /// be changed stay.
    pub(super) fn set_values(&mut self, values: Vec<(RowId, usize, Value)>) {
        let start = self.undo.len();
        for (row, column, value) in values {
            if !self.table.is_removed(row)
                && let Ok(step) = self.change(row, column, value)
            {
                self.undo.extend(step);
            }
        }
        self.group_steps(start);
    }

    /// Makes the steps from `start` on one action of the user.
    pub(super) fn group_steps(&mut self, start: usize) {
        if self.undo.len() > start + 1 {
            let steps = self.undo.split_off(start);
            self.undo.push(Step::Group(steps));
        }
    }

    /// Marks the selected rows as removed; new ones go away at once.
    pub fn delete_rows(&mut self) {
        let Some(cursor) = self.selection.as_ref().map(|s| s.cursor) else {
            return;
        };
        let mut steps = Vec::new();
        for row in self.selected_rows() {
            if self.table.is_removed(row) {
                continue;
            }
            let step = if self.table.is_added(row) {
                let position = self.table.order().iter().position(|&id| id == row);
                let (Some(position), Some(values)) = (position, self.table.row(row)) else {
                    continue;
                };
                Step::Dropped {
                    row,
                    position,
                    values,
                }
            } else {
                Step::Removed(row)
            };
            if self.table.remove(row).is_ok() {
                steps.push(step);
            }
        }
        if steps.iter().any(|s| matches!(s, Step::Dropped { .. })) {
            // The rows under the selection moved up
            self.select(cursor);
        }
        if !steps.is_empty() {
            self.undo.push(Step::Group(steps));
        }
    }

    /// Takes back the changes of the selected rows: edited cells and removal marks.
    pub fn reset_selected(&mut self) {
        let mut cells: std::collections::HashMap<RowId, Vec<usize>> = Default::default();
        for (row, column) in self.selected_cells() {
            cells.entry(row).or_default().push(column);
        }
        let mut steps = Vec::new();
        for row in self.selected_rows() {
            if self.table.is_removed(row) {
                self.table.restore(row);
                continue;
            }
            for &column in cells.get(&row).into_iter().flatten() {
                if self.table.is_edited(row, column) {
                    let before = self.table.row(row).map(|mut r| r.swap_remove(column));
                    self.table.reset(row, column);
                    steps.extend(before.map(|before| Step::Cell {
                        row,
                        column,
                        before,
                    }));
                }
            }
        }
        if !steps.is_empty() {
            self.undo.push(Step::Group(steps));
        }
    }

    /// Takes back the last action.
    pub fn undo(&mut self) {
        if let Some(step) = self.undo.pop() {
            self.back(step);
            if let Some(cursor) = self.selection.as_ref().map(|s| s.cursor) {
                self.select(cursor);
            }
        }
    }

    fn back(&mut self, step: Step) {
        match step {
            Step::Cell {
                row,
                column,
                before,
            } => {
                // Fails only for a row which is gone, and then there is nothing to take back
                let _ = self.table.set(row, column, before);
            }
            Step::Added(row) => self.table.reset_row(row),
            Step::Removed(row) => self.table.restore(row),
            Step::Dropped {
                row,
                position,
                values,
            } => {
                if let Ok(new) = self.table.add(position.min(self.rows()), values) {
                    self.undo.iter_mut().for_each(|s| s.rename(row, new));
                }
            }
            Step::Group(steps) => steps.into_iter().rev().for_each(|step| self.back(step)),
        }
    }

    /// Drops all changes.
    pub fn revert(&mut self) {
        self.table.reset_all();
        self.undo.clear();
        if let Some(cursor) = self.selection.as_ref().map(|s| s.cursor) {
            self.select(cursor);
        }
    }
}
