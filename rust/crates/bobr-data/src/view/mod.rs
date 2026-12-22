//! Local ordering and quick filter of the loaded rows, as `ResultSetModel` does them. No query
//! runs again, and row ids and edits stay.

mod compare;
mod filter;

use bobr_core::Error;

pub use compare::SortRule;
pub(crate) use compare::{compare, double};
pub use filter::Filter;

use crate::encoding::Stored;
use crate::{RowId, Table, Value, invalid};

/// One ordering column. The first key decides first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SortKey {
    pub column: usize,
    pub descending: bool,
}

impl Table {
    /// Orders all rows from their original order by `keys`, or restores that order for no keys.
    /// Rows with equal keys keep it. Like `ResultSetModel`, `rule` is the one of the column which
    /// the user clicked and serves all keys (BOBR-156), and the rows of a filter which is already
    /// set do not move (BOBR-157).
    ///
    /// Returns `false` and changes nothing when `stop` tells that the result is not wanted.
    pub fn sort(
        &mut self,
        keys: &[SortKey],
        rule: SortRule,
        stop: impl Fn() -> bool,
    ) -> Result<bool, Error> {
        if keys.iter().any(|key| key.column >= self.columns) {
            return Err(invalid("No such column"));
        }
        let mut ids = self.all.clone();
        ids.sort_unstable();
        if !keys.is_empty() {
            let mut rows = Vec::with_capacity(ids.len());
            for id in &ids {
                if stop() {
                    return Ok(false);
                }
                rows.push((*id, self.key_cells(*id, keys)?));
            }
            rows.sort_by(|(_, a), (_, b)| {
                keys.iter()
                    .zip(a.iter().zip(b))
                    .map(|(key, (a, b))| {
                        let order = rule.compare(a, b);
                        if key.descending {
                            order.reverse()
                        } else {
                            order
                        }
                    })
                    .find(|order| order.is_ne())
                    .unwrap_or(std::cmp::Ordering::Equal)
            });
            ids = rows.into_iter().map(|(id, _)| id).collect();
        }
        if stop() {
            return Ok(false);
        }
        self.all = ids;
        Ok(true)
    }

    /// Shows only the rows in which a value contains the searched text, in their current order.
    /// `None` shows all rows. Rows which arrive later are filtered too, edits do not filter again.
    ///
    /// Returns `false` and changes nothing when `stop` tells that the result is not wanted.
    pub fn set_filter(
        &mut self,
        filter: Option<Filter>,
        stop: impl Fn() -> bool,
    ) -> Result<bool, Error> {
        let shown = match &filter {
            Some(filter) => {
                let mut shown = Vec::new();
                for id in &self.all {
                    if stop() {
                        return Ok(false);
                    }
                    if self.matches(filter, *id)? {
                        shown.push(*id);
                    }
                }
                Some(shown)
            }
            None => None,
        };
        self.shown = shown;
        self.filter = filter;
        Ok(true)
    }

    /// The values of the key columns of a row, in the order of the keys.
    pub(crate) fn key_cells(&self, id: RowId, keys: &[SortKey]) -> Result<Vec<Value>, Error> {
        let mut cells = vec![Value::Null; keys.len()];
        let mut place = |column: usize, value: &dyn Fn() -> Value| {
            for (cell, key) in cells.iter_mut().zip(keys) {
                if key.column == column {
                    *cell = value();
                }
            }
        };
        if let Some(stored) = self.untouched(id) {
            let last = keys.iter().map(|key| key.column).max().unwrap_or(0);
            for (column, cell) in stored.take(last + 1).enumerate() {
                match cell {
                    Stored::Text(text) => place(column, &|| Value::Text(text.to_owned())),
                    Stored::Other(value) => place(column, &|| value.clone()),
                }
            }
        } else {
            for (column, value) in self.loaded(id)?.iter().enumerate() {
                place(column, &|| value.clone());
            }
        }
        Ok(cells)
    }

    /// Stops at the first value which matches.
    fn matches(&self, filter: &Filter, id: RowId) -> Result<bool, Error> {
        match self.untouched(id) {
            Some(mut stored) => Ok(stored.any(|cell| match cell {
                Stored::Text(text) => !text.is_empty() && filter.matches(text),
                Stored::Other(value) => filter.matches_row(std::slice::from_ref(&value)),
            })),
            None => Ok(filter.matches_row(&self.loaded(id)?)),
        }
    }

    fn loaded(&self, id: RowId) -> Result<Vec<Value>, Error> {
        self.row(id)
            .ok_or_else(|| invalid("Not all rows are loaded"))
    }
}
