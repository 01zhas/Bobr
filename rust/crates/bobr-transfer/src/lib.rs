//! Data transfer of the new client: rows move from a [`Source`] through a [`Format`] to files or
//! to a stream, one batch at a time.

pub mod convert;
pub mod csv;
pub mod database;
pub mod formats;
mod output;
mod pipeline;

pub use output::Destination;
pub use pipeline::{Column, Failed, Format, Options, Report, Source, run};
