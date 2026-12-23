//! CSV and TSV with the settings and the rules of `DataExporterCSV` and `DataImporterCSV`.

pub(crate) mod export;
mod import;

pub use encoding_rs::{Encoding, UTF_8, UTF_16BE, UTF_16LE};
pub use export::{
    Brackets, CsvExport, ExportOptions, HeaderCase, HeaderPosition, HeaderQuoting, QuoteStrategy,
};
pub use import::{CsvReader, ImportOptions, Record};

/// The byte order mark of an encoding, empty when it has none.
pub fn bom(encoding: &'static Encoding) -> &'static [u8] {
    match encoding.name() {
        "UTF-8" => &[0xEF, 0xBB, 0xBF],
        "UTF-16LE" => &[0xFF, 0xFE],
        "UTF-16BE" => &[0xFE, 0xFF],
        _ => &[],
    }
}
