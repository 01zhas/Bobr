//! The rows of one result set: bounded pages with stable row ids, and the edits beside them.
//!
//! A [`Table`] has three separate things. Pages hold the received rows as they arrived and can be
//! unloaded. The order lists all rows, and a filter picks the shown ones from it. The journal holds the edits, so no edit
//! changes a received row, and none moves to another row when pages come and go. Nothing here
//! executes SQL.

mod journal;
mod lob;

use std::collections::{BTreeMap, BTreeSet};

use bobr_core::Error;

pub use journal::{Cell, Change};
pub use lob::{LobSource, LobStream};

use crate::encoding::Cells;
use crate::{Filter, Value, invalid};

/// The number of a row in its table. It is never reused and does not depend on the shown order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RowId(u32);

/// Why [`Table::append`] took nothing.
#[derive(Debug)]
pub enum Refused {
    /// The loaded pages reached the limit. The rows come back: unload a page, or stop reading.
    Full(Vec<Vec<Value>>),
    Invalid(Error),
}

#[derive(Debug)]
struct Page {
    first: u32,
    rows: u32,
    /// `None` after [`Table::unload`].
    data: Option<Data>,
}

/// The cells of the rows of a page, encoded one after another.
#[derive(Debug)]
struct Data {
    bytes: Box<[u8]>,
    /// Where each row ends in `bytes`.
    ends: Box<[u32]>,
    /// Handles to release when the page goes.
    lobs: Vec<u64>,
}

impl Data {
    fn new(columns: usize, rows: &[Vec<Value>]) -> Result<Self, Error> {
        let mut bytes = Vec::new();
        let mut ends = Vec::with_capacity(rows.len());
        let mut lobs = Vec::new();
        for row in rows {
            if row.len() != columns {
                return Err(invalid("A row does not have a value for every column"));
            }
            for value in row {
                value.encode(&mut bytes)?;
                lob::collect(value, &mut lobs);
            }
            ends.push(u32::try_from(bytes.len()).map_err(|_| invalid("The page is over 4 GiB"))?);
        }
        Ok(Self {
            bytes: bytes.into_boxed_slice(),
            ends: ends.into_boxed_slice(),
            lobs,
        })
    }

    fn size(&self) -> usize {
        self.bytes.len() + self.ends.len() * size_of::<u32>() + self.lobs.len() * size_of::<u64>()
    }

    fn encoded(&self, index: usize) -> &[u8] {
        let start = index.checked_sub(1).map_or(0, |i| self.ends[i] as usize);
        &self.bytes[start..self.ends[index] as usize]
    }

    fn row(&self, columns: usize, index: usize) -> Vec<Value> {
        Value::decode_row(self.encoded(index), columns)
            .expect("the page holds only rows which it encoded")
    }
}

#[derive(Debug)]
pub struct Table {
    pub(crate) columns: usize,
    limit: usize,
    used: usize,
    /// Ordered by `first`.
    pages: Vec<Page>,
    next: u32,
    received: u64,
    total: Option<u64>,
    /// All rows, sorted or as received.
    pub(crate) all: Vec<RowId>,
    /// The rows which passed the filter, in the order they had when it was set.
    pub(crate) shown: Option<Vec<RowId>>,
    pub(crate) filter: Option<Filter>,
    edits: BTreeMap<(RowId, usize), journal::Edit>,
    removed: BTreeSet<RowId>,
    added: BTreeMap<RowId, Vec<Value>>,
    released: Vec<u64>,
}

impl Table {
    /// `limit` is the number of bytes which loaded pages may take. One page is always accepted.
    pub fn new(columns: usize, limit: usize) -> Self {
        Self {
            columns,
            limit,
            used: 0,
            pages: Vec::new(),
            next: 0,
            received: 0,
            total: None,
            all: Vec::new(),
            shown: None,
            filter: None,
            edits: BTreeMap::new(),
            removed: BTreeSet::new(),
            added: BTreeMap::new(),
            released: Vec::new(),
        }
    }

    /// Takes the next block of received rows as a page and shows them after the others.
    /// Returns the number of the page.
    pub fn append(&mut self, rows: Vec<Vec<Value>>) -> Result<usize, Refused> {
        let data = Data::new(self.columns, &rows).map_err(Refused::Invalid)?;
        if self.used > 0 && self.used + data.size() > self.limit {
            return Err(Refused::Full(rows));
        }
        let first = self.next;
        let count = u32::try_from(rows.len())
            .ok()
            .filter(|count| first.checked_add(*count).is_some())
            .ok_or_else(|| Refused::Invalid(invalid("Too many rows")))?;
        self.next += count;
        self.received += u64::from(count);
        self.used += data.size();
        self.all.extend((first..self.next).map(RowId));
        if let (Some(shown), Some(filter)) = (&mut self.shown, &self.filter) {
            let matching = (first..)
                .zip(&rows)
                .filter(|(_, row)| filter.matches_row(row));
            shown.extend(matching.map(|(id, _)| RowId(id)));
        }
        self.pages.push(Page {
            first,
            rows: count,
            data: Some(data),
        });
        Ok(self.pages.len() - 1)
    }

    /// No more rows will come: the received ones are all.
    pub fn finish(&mut self) {
        self.total = Some(self.received);
    }

    /// The number of rows of the query as the database counted them.
    pub fn set_total(&mut self, total: u64) {
        self.total = Some(total);
    }

    /// `None` while nobody knows.
    pub fn total(&self) -> Option<u64> {
        self.total
    }

    pub fn received(&self) -> u64 {
        self.received
    }

    /// Bytes of the loaded pages. Edits and the order are not counted.
    pub fn used(&self) -> usize {
        self.used
    }

    pub fn loaded_pages(&self) -> usize {
        self.pages.iter().filter(|page| page.data.is_some()).count()
    }

    /// The ids of a page, loaded or not.
    pub fn page_rows(&self, page: usize) -> impl Iterator<Item = RowId> + use<> {
        let range = self
            .pages
            .get(page)
            .map_or(0..0, |page| page.first..page.first + page.rows);
        range.map(RowId)
    }

    /// The page of a received row.
    pub fn page_of(&self, row: RowId) -> Option<usize> {
        let index = self
            .pages
            .partition_point(|page| page.first <= row.0)
            .checked_sub(1)?;
        let page = &self.pages[index];
        (row.0 - page.first < page.rows).then_some(index)
    }

    /// Forgets the rows of a page. Their ids, order and edits stay.
    pub fn unload(&mut self, page: usize) {
        if let Some(data) = self.pages.get_mut(page).and_then(|page| page.data.take()) {
            self.used -= data.size();
            self.released.extend(data.lobs);
        }
    }

    /// Gives an unloaded page its rows again. The caller must send the same records in the same
    /// order. Returns the edited cells whose original value is now different.
    pub fn reload(
        &mut self,
        page: usize,
        rows: Vec<Vec<Value>>,
    ) -> Result<Vec<(RowId, usize)>, Error> {
        let slot = self
            .pages
            .get(page)
            .filter(|slot| slot.data.is_none() && slot.rows as usize == rows.len())
            .ok_or_else(|| invalid("Not an unloaded page of this many rows"))?;
        let first = slot.first;
        let data = Data::new(self.columns, &rows)?;
        self.used += data.size();
        self.pages[page].data = Some(data);
        let mut conflicts = Vec::new();
        for (offset, row) in (0..).zip(&rows) {
            self.compare(RowId(first + offset), row, &mut conflicts);
        }
        Ok(conflicts)
    }

    /// Replaces one received row with what the database holds now. Returns the edited cells whose
    /// original value is now different. It may take the table over its limit.
    pub fn refresh_row(
        &mut self,
        row: RowId,
        values: Vec<Value>,
    ) -> Result<Vec<(RowId, usize)>, Error> {
        let index = self
            .page_of(row)
            .filter(|index| self.pages[*index].data.is_some())
            .ok_or_else(|| invalid("The row is not loaded"))?;
        let page = &mut self.pages[index];
        let old = page.data.as_ref().expect("checked above");
        let mut rows: Vec<_> = (0..page.rows as usize)
            .map(|i| old.row(self.columns, i))
            .collect();
        rows[(row.0 - page.first) as usize] = values.clone();
        let data = Data::new(self.columns, &rows)?;
        self.used = self.used - old.size() + data.size();
        let kept: BTreeSet<_> = data.lobs.iter().collect();
        self.released
            .extend(old.lobs.iter().filter(|id| !kept.contains(id)));
        page.data = Some(data);
        let mut conflicts = Vec::new();
        self.compare(row, &values, &mut conflicts);
        Ok(conflicts)
    }

    /// The row as it arrived. `None` when its page is not loaded or it is a new row.
    pub fn original(&self, row: RowId) -> Option<Vec<Value>> {
        let page = &self.pages[self.page_of(row)?];
        let data = page.data.as_ref()?;
        Some(data.row(self.columns, (row.0 - page.first) as usize))
    }

    /// The cells of a loaded row which is shown as it arrived, without decoding all of it.
    pub(crate) fn untouched(&self, row: RowId) -> Option<Cells<'_>> {
        let mut edited = self.edits.range((row, 0)..=(row, usize::MAX));
        if edited.next().is_some() {
            return None;
        }
        let page = &self.pages[self.page_of(row)?];
        let data = page.data.as_ref()?;
        Some(Cells::new(data.encoded((row.0 - page.first) as usize)))
    }

    /// The row as it is shown, with its edits. `None` when its page is not loaded.
    pub fn row(&self, row: RowId) -> Option<Vec<Value>> {
        if let Some(values) = self.added.get(&row) {
            return Some(values.clone());
        }
        let mut values = self.original(row)?;
        for ((_, column), edit) in self.edits.range((row, 0)..=(row, usize::MAX)) {
            values[*column] = edit.value.clone();
        }
        Some(values)
    }

    /// The shown rows, in their order.
    pub fn order(&self) -> &[RowId] {
        self.shown.as_deref().unwrap_or(&self.all)
    }

    /// The handles of large objects which the table no longer needs. The caller releases them.
    pub fn take_released(&mut self) -> Vec<u64> {
        std::mem::take(&mut self.released)
    }

    /// Ends the life of the table and of all its handles.
    pub fn close(mut self) -> Vec<u64> {
        for page in 0..self.pages.len() {
            self.unload(page);
        }
        self.released
    }
}
