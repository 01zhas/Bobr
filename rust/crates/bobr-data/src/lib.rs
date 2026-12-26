//! Typed database values: one lossless contract for the grid, data transfer and export.
//!
//! [`Value`] keeps what the driver returned. Text for people and for SQL is made from it on
//! request and is never the only copy. The rules and the differences from Java are in `README.md`.

pub mod changes;
mod decimal;
mod encoding;
mod format;
mod pages;
mod profile;
pub mod record;
mod temporal;
pub mod transform;
mod value;
mod view;

pub use decimal::Decimal;
pub use format::{BinaryFormat, NumberStyle, NumericColumn, Rounding, array_text, list_text};
pub use pages::{Cell, Change, LobSource, LobStream, Refused, RowId, Table};
pub use profile::{DISTINCT_LIMIT, Distinct, Held, Metric, Profile, Profiler, source_query};
pub use temporal::{Date, DateTime, Pattern, Time, TimeZone, UtcOffset};
pub use value::{Lob, LobPreview, NumberKind, Opaque, Value};
pub use view::{Filter, SortKey, SortRule};

use bobr_core::{Error, ErrorCode};

fn invalid(message: &str) -> Error {
    Error::new(ErrorCode::InvalidArgument, message)
}
