//! Typed database values: one lossless contract for the grid, data transfer and export.
//!
//! [`Value`] keeps what the driver returned. Text for people and for SQL is made from it on
//! request and is never the only copy. The rules and the differences from Java are in `README.md`.

mod decimal;
mod encoding;
mod format;
mod temporal;
mod value;

pub use decimal::Decimal;
pub use format::{BinaryFormat, NumberStyle, NumericColumn, Rounding, array_text, list_text};
pub use temporal::{Date, DateTime, Pattern, Time, TimeZone, UtcOffset};
pub use value::{NumberKind, Opaque, Value};

use bobr_core::{Error, ErrorCode};

fn invalid(message: &str) -> Error {
    Error::new(ErrorCode::InvalidArgument, message)
}
