//! Edits, new rows and removed rows, kept apart from the received pages.

use bobr_core::Error;

use super::{RowId, Table};
use crate::{Value, invalid};

#[derive(Debug)]
pub(super) struct Edit {
    /// The value which the user saw when they changed it.
    base: Value,
    pub(super) value: Value,
    conflict: bool,
}

/// One edited cell.
#[derive(Debug)]
pub struct Cell<'a> {
    pub column: usize,
    pub base: &'a Value,
    pub value: &'a Value,
    /// The row changed in the database after the edit was made.
    pub conflict: bool,
}

/// What has to be written for one row.
#[derive(Debug)]
pub enum Change<'a> {
    Added(RowId, &'a [Value]),
    Removed(RowId),
    Edited(RowId, Vec<Cell<'a>>),
}

impl Table {
    /// Changes one cell. A value equal to the original one removes the edit, and makes a cell in
    /// conflict agree. A new value for a cell in conflict replaces the conflict. Returns whether
    /// the shown value changed.
    pub fn set(&mut self, row: RowId, column: usize, value: Value) -> Result<bool, Error> {
        if column >= self.columns {
            return Err(invalid("No such column"));
        }
        if let Some(values) = self.added.get_mut(&row) {
            let changed = !same(&values[column], &value);
            values[column] = value;
            return Ok(changed);
        }
        if self.removed.contains(&row) {
            return Err(invalid("The row is marked as removed"));
        }
        let original = self
            .original(row)
            .ok_or_else(|| invalid("The row is not loaded"))?
            .swap_remove(column);
        if !original.is_replaceable() {
            return Err(invalid("The value cannot be edited"));
        }
        let shown = self
            .edits
            .get(&(row, column))
            .map_or(&original, |edit| &edit.value);
        let changed = !same(shown, &value);
        if same(&original, &value) {
            self.edits.remove(&(row, column));
        } else {
            let edit = Edit {
                base: original,
                value,
                conflict: false,
            };
            self.edits.insert((row, column), edit);
        }
        Ok(changed)
    }

    /// Takes back the edit of one cell.
    pub fn reset(&mut self, row: RowId, column: usize) {
        self.edits.remove(&(row, column));
    }

    /// Takes back everything about a row: a new row goes away, a removed one comes back.
    pub fn reset_row(&mut self, row: RowId) {
        if self.added.remove(&row).is_some() {
            self.all.retain(|other| *other != row);
            if let Some(shown) = &mut self.shown {
                shown.retain(|other| *other != row);
            }
        }
        self.removed.remove(&row);
        self.edits.retain(|(edited, _), _| *edited != row);
    }

    pub fn reset_all(&mut self) {
        let added = std::mem::take(&mut self.added);
        self.all.retain(|row| !added.contains_key(row));
        if let Some(shown) = &mut self.shown {
            shown.retain(|row| !added.contains_key(row));
        }
        self.removed.clear();
        self.edits.clear();
    }

    /// Adds a new row at this place of the shown order.
    pub fn add(&mut self, position: usize, values: Vec<Value>) -> Result<RowId, Error> {
        if values.len() != self.columns || position > self.order().len() {
            return Err(invalid(
                "A new row needs every column and a place in the order",
            ));
        }
        let row = RowId(self.next);
        self.next = self
            .next
            .checked_add(1)
            .ok_or_else(|| invalid("Too many rows"))?;
        self.added.insert(row, values);
        // As ResultSetModel.addNewRow, which uses the place in the shown rows for both lists
        self.all.insert(position, row);
        if let Some(shown) = &mut self.shown {
            shown.insert(position, row);
        }
        Ok(row)
    }

    /// A new row goes away. A received one is marked and stays in the order until it is saved.
    pub fn remove(&mut self, row: RowId) -> Result<(), Error> {
        if self.added.contains_key(&row) {
            self.reset_row(row);
        } else if self.page_of(row).is_some() {
            self.removed.insert(row);
        } else {
            return Err(invalid("No such row"));
        }
        Ok(())
    }

    pub fn is_removed(&self, row: RowId) -> bool {
        self.removed.contains(&row)
    }

    pub fn is_added(&self, row: RowId) -> bool {
        self.added.contains_key(&row)
    }

    pub fn is_edited(&self, row: RowId, column: usize) -> bool {
        self.edits.contains_key(&(row, column))
    }

    /// Takes back the mark of a removed row. Its edits stay.
    pub fn restore(&mut self, row: RowId) {
        self.removed.remove(&row);
    }

    pub fn is_dirty(&self) -> bool {
        !(self.added.is_empty() && self.removed.is_empty() && self.edits.is_empty())
    }

    /// The pending changes: removed rows, then edited ones, then new ones. A removed row hides
    /// its edits, which stay for [`Table::reset_row`]. Saving must not write a cell in conflict
    /// before the user chose a value for it.
    pub fn changes(&self) -> Vec<Change<'_>> {
        let mut changes: Vec<_> = self
            .removed
            .iter()
            .map(|row| Change::Removed(*row))
            .collect();
        let mut edited: Vec<(RowId, Vec<Cell<'_>>)> = Vec::new();
        for ((row, column), edit) in &self.edits {
            if self.removed.contains(row) {
                continue;
            }
            let cell = Cell {
                column: *column,
                base: &edit.base,
                value: &edit.value,
                conflict: edit.conflict,
            };
            match edited.last_mut() {
                Some((last, cells)) if last == row => cells.push(cell),
                _ => edited.push((*row, vec![cell])),
            }
        }
        changes.extend(
            edited
                .into_iter()
                .map(|(row, cells)| Change::Edited(row, cells)),
        );
        changes.extend(
            self.added
                .iter()
                .map(|(row, values)| Change::Added(*row, values)),
        );
        changes
    }

    /// Marks the edits of `row` whose original is not what the edit was made on.
    pub(super) fn compare(
        &mut self,
        row: RowId,
        values: &[Value],
        conflicts: &mut Vec<(RowId, usize)>,
    ) {
        let columns: Vec<_> = self
            .edits
            .range((row, 0)..=(row, usize::MAX))
            .map(|((_, column), _)| *column)
            .collect();
        for column in columns {
            let now = &values[column];
            let edit = self.edits.get_mut(&(row, column)).expect("listed above");
            if same(&edit.value, now) {
                // The database already holds what the user wanted
                self.edits.remove(&(row, column));
            } else {
                edit.conflict = !same(&edit.base, now);
                if edit.conflict {
                    conflicts.push((row, column));
                }
            }
        }
    }
}

/// Equality as `DBUtils.compareDataValues` sees it: integers and decimals by their number,
/// floating point as `Double.compareTo`. Large objects are never known to be equal.
fn same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Int(_) | Value::Decimal(_), Value::Int(_) | Value::Decimal(_)) => {
            number(a) == number(b)
        }
        (Value::Float(x), Value::Float(y)) => {
            x.to_bits() == y.to_bits() || x.is_nan() && y.is_nan()
        }
        (Value::Double(x), Value::Double(y)) => {
            x.to_bits() == y.to_bits() || x.is_nan() && y.is_nan()
        }
        (Value::Lob(_), _) | (_, Value::Lob(_)) => false,
        _ => a == b,
    }
}

/// An integer or decimal as sign, digits without trailing zeros and power of ten.
fn number(value: &Value) -> (bool, String, i64) {
    let (negative, digits, scale) = match value {
        Value::Int(v) => (*v < 0, v.unsigned_abs().to_string(), 0),
        Value::Decimal(v) => {
            let (negative, digits) = v.digits();
            (negative, digits, i64::from(v.scale()))
        }
        _ => unreachable!("only integers and decimals come here"),
    };
    let significant = digits.trim_end_matches('0');
    if significant.is_empty() {
        return (false, String::new(), 0);
    }
    let zeros = (digits.len() - significant.len()) as i64;
    (negative, significant.to_owned(), zeros - scale)
}
