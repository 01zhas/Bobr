//! Reading, encoding and publishing, kept apart.
//!
//! A new file format is one implementation of [`Format`]; it sees rows and writes bytes, and knows
//! nothing about files, splitting, compression or cancellation. Only one batch of the source and
//! a fixed buffer of the output are held at a time.
//!
//! The behaviour follows `StreamTransferConsumer`: a split file is closed before the first row
//! which finds it full, and every part has its own header and footer. Unlike Java, no part is
//! published before all of them are written.

use std::io::{self, Write};

use bobr_core::{Error, ErrorCode};
use bobr_data::{LobSource, Value};

use crate::output::{Destination, Output};

/// A column of the source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Column {
    pub name: String,
}

/// Where rows come from. [`LobSource`] reads the large values of the batch which was returned last.
pub trait Source: LobSource {
    fn columns(&self) -> &[Column];

    /// The next batch, `None` after the last one. A batch may be empty.
    fn next_rows(&mut self) -> Result<Option<Vec<Vec<Value>>>, Error>;
}

/// A file format.
pub trait Format {
    fn header(&mut self, _columns: &[Column], _out: &mut dyn Write) -> Result<(), Error> {
        Ok(())
    }

    /// One row. Large values are read from `lobs` in pieces.
    fn row(
        &mut self,
        columns: &[Column],
        row: &[Value],
        lobs: &mut dyn LobSource,
        out: &mut dyn Write,
    ) -> Result<(), Error>;

    fn footer(&mut self, _columns: &[Column], _out: &mut dyn Write) -> Result<(), Error> {
        Ok(())
    }
}

/// What applies to every format.
#[derive(Debug, Clone, Default)]
pub struct Options {
    /// A new file starts when the current one holds this many bytes before compression.
    pub split_bytes: Option<u64>,
    /// Every file is a ZIP archive with one entry.
    pub zip: bool,
    /// Written at the start of every file, normally a byte order mark.
    pub prefix: Vec<u8>,
    /// Existing files are replaced. Without it they are an error and stay as they are.
    pub replace: bool,
}

/// A transfer which ran to its end.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub rows: u64,
    /// Bytes of the data before compression.
    pub bytes: u64,
    /// The published files, none for a stream.
    pub files: Vec<std::path::PathBuf>,
}

/// A transfer which did not.
#[derive(Debug)]
pub struct Failed {
    pub error: Error,
    /// Canceled by the caller, not broken.
    pub canceled: bool,
    /// Rows which the format took. For files nothing of them was published, unless `report` lists
    /// files; a stream may hold a part of them.
    pub report: Report,
}

pub(crate) fn io_error(what: &str, cause: &io::Error) -> Error {
    Error::new(ErrorCode::Internal, what).with_cause(cause)
}

enum Stop {
    Canceled,
    Error(Error),
}

impl From<Error> for Stop {
    fn from(error: Error) -> Self {
        Self::Error(error)
    }
}

/// Moves all rows. `canceled` is asked before every row and before publishing, `progress` gets the
/// number of rows after every batch. Nothing is tried again after a failure.
pub fn run(
    source: &mut dyn Source,
    format: &mut dyn Format,
    destination: Destination,
    options: &Options,
    canceled: &dyn Fn() -> bool,
    progress: &mut dyn FnMut(u64),
) -> Result<Report, Failed> {
    let mut report = Report::default();
    let mut output = Output::new(destination, options);
    let result = write(
        source,
        format,
        &mut output,
        canceled,
        progress,
        &mut report.rows,
    );
    report.bytes = output.bytes();
    let result = result.and_then(|()| {
        if canceled() {
            return Err(Stop::Canceled);
        }
        output.publish(&mut report.files).map_err(Stop::Error)
    });
    match result {
        Ok(()) => Ok(report),
        Err(stop) => {
            let (error, canceled) = match stop {
                Stop::Canceled => (
                    Error::new(ErrorCode::InvalidArgument, "The transfer was canceled"),
                    true,
                ),
                Stop::Error(error) => (error, false),
            };
            // what never reached the stream is not counted
            report.bytes = output.bytes();
            Err(Failed {
                error,
                canceled,
                report,
            })
        }
    }
}

fn write(
    source: &mut dyn Source,
    format: &mut dyn Format,
    output: &mut Output,
    canceled: &dyn Fn() -> bool,
    progress: &mut dyn FnMut(u64),
    rows: &mut u64,
) -> Result<(), Stop> {
    let columns = source.columns().to_vec();
    output.open()?;
    format.header(&columns, output)?;
    let mut in_file = 0_u64;
    while let Some(batch) = source.next_rows()? {
        for row in &batch {
            if canceled() {
                return Err(Stop::Canceled);
            }
            if in_file > 0 && output.full() {
                format.footer(&columns, output)?;
                output.next()?;
                format.header(&columns, output)?;
                in_file = 0;
            }
            format.row(&columns, row, source, output)?;
            in_file += 1;
            *rows += 1;
        }
        progress(*rows);
    }
    format.footer(&columns, output)?;
    output.close()?;
    Ok(())
}
