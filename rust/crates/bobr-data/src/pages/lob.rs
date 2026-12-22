//! Large objects are read in pieces, only when somebody asks for their content.

use std::io::{self, Read};

use bobr_core::Error;

use super::{RowId, Table};
use crate::Value;

/// The side which holds the driver.
pub trait LobSource {
    /// Puts the bytes at `offset` into `buffer` and returns their number, 0 at the end.
    /// Text comes as UTF-8, and `offset` counts its bytes.
    fn read(&mut self, id: u64, offset: u64, buffer: &mut [u8]) -> Result<usize, Error>;
}

/// The content of one large object. It borrows the table, so its page cannot be unloaded and the
/// table cannot be closed while it is read.
#[derive(Debug)]
pub struct LobStream<'a, S> {
    source: &'a mut S,
    id: u64,
    offset: u64,
    _table: &'a Table,
}

impl<S: LobSource> Read for LobStream<'_, S> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let count = self
            .source
            .read(self.id, self.offset, buffer)
            .map_err(io::Error::other)?;
        self.offset += count as u64;
        Ok(count)
    }
}

impl Table {
    /// Opens the large object of a loaded cell. `None` for any other value, also an edited one.
    pub fn open_lob<'a, S: LobSource>(
        &'a self,
        row: RowId,
        column: usize,
        source: &'a mut S,
    ) -> Option<LobStream<'a, S>> {
        match self.row(row)?.get(column)? {
            Value::Lob(lob) => Some(LobStream {
                source,
                id: lob.id,
                offset: 0,
                _table: self,
            }),
            _ => None,
        }
    }
}

/// The handles inside a value, also inside arrays and structures.
pub(super) fn collect(value: &Value, ids: &mut Vec<u64>) {
    match value {
        Value::Lob(lob) => ids.push(lob.id),
        Value::Array(items) => items.iter().for_each(|item| collect(item, ids)),
        Value::Struct { fields, .. } => fields.iter().for_each(|(_, item)| collect(item, ids)),
        _ => {}
    }
}
