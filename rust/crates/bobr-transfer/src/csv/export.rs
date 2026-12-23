//! Cells are escaped by `bobr_core::csv`, the same code as in the CSV export of the Java client;
//! here is what `DataExporterCSV` decides around it: the header, when a value is quoted, NULL.

use std::io::Write;

use bobr_core::csv::{self, CHECK_FORMULA, FORCE_QUOTES, NO_VALUE, ROW_END};
use bobr_core::{Error, ErrorCode};
use bobr_data::{Lob, LobPreview, LobSource, Value};
use encoding_rs::{Encoding, UTF_8, UTF_16BE, UTF_16LE};

use crate::pipeline::io_error;
use crate::{Column, Format};

/// `quoteAlways`: values which are quoted although nothing in them needs it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum QuoteStrategy {
    /// Only text which starts with a digit.
    #[default]
    Disabled,
    All,
    Strings,
    AllButNumbers,
    AllIncludingNulls,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum HeaderPosition {
    None,
    #[default]
    Top,
    Bottom,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum HeaderCase {
    #[default]
    AsIs,
    Upper,
    Lower,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum HeaderQuoting {
    #[default]
    Always,
    WhenNecessary,
    Never,
}

/// The brackets of arrays.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Brackets {
    #[default]
    Curly,
    Square,
    Round,
}

/// The settings of the processor, with the defaults of its declaration in `plugin.xml`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportOptions {
    pub delimiter: String,
    pub row_delimiter: String,
    /// Empty turns quotes off.
    pub quote: String,
    pub quote_strategy: QuoteStrategy,
    pub header: HeaderPosition,
    pub header_case: HeaderCase,
    pub header_quoting: HeaderQuoting,
    pub escape_formulas: bool,
    pub null_string: String,
    /// Replaces line breaks inside of values. Empty keeps them.
    pub line_feed_escape: String,
    pub brackets: Brackets,
    pub encoding: &'static Encoding,
}

impl Default for ExportOptions {
    fn default() -> Self {
        Self {
            delimiter: ",".to_owned(),
            row_delimiter: "\n".to_owned(),
            quote: "\"".to_owned(),
            quote_strategy: QuoteStrategy::default(),
            header: HeaderPosition::default(),
            header_case: HeaderCase::default(),
            header_quoting: HeaderQuoting::default(),
            escape_formulas: true,
            null_string: String::new(),
            line_feed_escape: String::new(),
            brackets: Brackets::default(),
            encoding: UTF_8,
        }
    }
}

fn invalid(message: &str) -> Error {
    Error::new(ErrorCode::InvalidArgument, message)
}

/// The cells of one row on their way to the encoder.
#[derive(Default)]
struct Cells {
    chars: Vec<u16>,
    ends: Vec<i32>,
    flags: Vec<u8>,
}

impl Cells {
    fn push(&mut self, text: &str, flags: u8) -> Result<(), Error> {
        self.chars.extend(text.encode_utf16());
        let end = i32::try_from(self.chars.len()).map_err(|_| invalid("The row is too long"))?;
        self.ends.push(end);
        self.flags.push(flags);
        Ok(())
    }
}

pub struct CsvExport {
    options: ExportOptions,
    /// The quote, the delimiter, the row delimiter and the line break replacement in UTF-16.
    units: [Vec<u16>; 4],
    cells: Cells,
    text: Vec<u16>,
}

impl CsvExport {
    pub fn new(options: ExportOptions) -> Result<Self, Error> {
        if options.delimiter.is_empty() {
            return Err(invalid("A delimiter is needed"));
        }
        if !options.quote.is_empty() && options.delimiter.starts_with(&options.quote) {
            return Err(invalid("The delimiter cannot start with the quote"));
        }
        let units = [
            &options.quote,
            &options.delimiter,
            &options.row_delimiter,
            &options.line_feed_escape,
        ]
        .map(|text| text.encode_utf16().collect());
        Ok(Self {
            options,
            units,
            cells: Cells::default(),
            text: Vec::new(),
        })
    }

    /// Escapes the collected cells and writes them.
    fn flush(&mut self, out: &mut dyn Write) -> Result<(), Error> {
        if let Some(flags) = self.cells.flags.last_mut() {
            *flags |= ROW_END;
        }
        let [quote, delimiter, row_delimiter, line_break] = &self.units;
        let format = csv::Format {
            quote,
            delimiter,
            row_delimiter,
            line_break,
        };
        let block = csv::Block {
            chars: &self.cells.chars,
            ends: &self.cells.ends,
            flags: &self.cells.flags,
        };
        let size = csv::max_len(&format, &block).ok_or_else(|| invalid("The row is too long"))?;
        self.text.resize(size, 0);
        let written = csv::encode_block(&format, &block, &mut self.text)?;
        let text = String::from_utf16_lossy(&self.text[..written]);
        self.cells.chars.clear();
        self.cells.ends.clear();
        self.cells.flags.clear();
        write_text(&text, self.options.encoding, out)
    }

    fn header_row(&mut self, columns: &[Column], out: &mut dyn Write) -> Result<(), Error> {
        for column in columns {
            let name = match self.options.header_case {
                HeaderCase::AsIs => column.name.clone(),
                HeaderCase::Upper => column.name.to_uppercase(),
                HeaderCase::Lower => column.name.to_lowercase(),
            };
            let mut flags = match self.options.header_quoting {
                HeaderQuoting::Always => FORCE_QUOTES,
                _ => 0,
            };
            if self.options.escape_formulas {
                flags |= CHECK_FORMULA;
            }
            self.cells.push(&name, flags)?;
        }
        if self.options.header_quoting != HeaderQuoting::Never {
            return self.flush(out);
        }
        // "never" writes the names as they are, which the encoder does without a quote.
        let quote = std::mem::take(&mut self.units[0]);
        let result = self.flush(out);
        self.units[0] = quote;
        result
    }

    fn cell(&mut self, value: &Value, lobs: &mut dyn LobSource) -> Result<(), Error> {
        use QuoteStrategy::{All, AllButNumbers, AllIncludingNulls, Disabled, Strings};

        let strategy = self.options.quote_strategy;
        let quote_all = matches!(strategy, All | AllIncludingNulls);
        let number = matches!(
            value,
            Value::Int(_) | Value::Decimal(_) | Value::Float(_) | Value::Double(_)
        );
        let text = match value {
            Value::Null => None,
            Value::Lob(lob) => Some(whole(lob, lobs)?),
            Value::Array(_) => value
                .text()
                .map(|text| with_brackets(&text, self.options.brackets)),
            // CE writes a space where ISO has a `T`
            Value::Timestamp(_) | Value::TimestampTz { .. } => {
                value.text().map(|text| text.replacen('T', " ", 1))
            }
            _ => value.text(),
        };
        let date = matches!(
            value,
            Value::Date(_)
                | Value::Time(_)
                | Value::TimeTz(..)
                | Value::Timestamp(_)
                | Value::TimestampTz { .. }
        );
        let word = text.as_deref().is_some_and(|text| !text.is_empty()) && !number && !date;
        let quoted = match strategy {
            Disabled => {
                word && text
                    .as_deref()
                    .is_some_and(|t| t.starts_with(char::is_numeric))
            }
            Strings => word,
            AllButNumbers => !number,
            All | AllIncludingNulls => true,
        };
        let force = |quoted: bool| if quoted { FORCE_QUOTES } else { 0 };
        match text {
            Some(text) => {
                let formula = if self.options.escape_formulas && !number {
                    CHECK_FORMULA
                } else {
                    0
                };
                self.cells.push(&text, force(quoted || quote_all) | formula)
            }
            None if !self.options.null_string.is_empty() => {
                let null = std::mem::take(&mut self.options.null_string);
                let result = self.cells.push(&null, force(quoted || quote_all));
                self.options.null_string = null;
                result
            }
            None if strategy == AllIncludingNulls => self.cells.push("", FORCE_QUOTES),
            None => self.cells.push("", NO_VALUE),
        }
    }
}

impl Format for CsvExport {
    fn header(&mut self, columns: &[Column], out: &mut dyn Write) -> Result<(), Error> {
        if self.options.header == HeaderPosition::Top {
            self.header_row(columns, out)?;
        }
        Ok(())
    }

    fn row(
        &mut self,
        _columns: &[Column],
        row: &[Value],
        lobs: &mut dyn LobSource,
        out: &mut dyn Write,
    ) -> Result<(), Error> {
        for value in row {
            self.cell(value, lobs)?;
        }
        self.flush(out)
    }

    fn footer(&mut self, columns: &[Column], out: &mut dyn Write) -> Result<(), Error> {
        if self.options.header == HeaderPosition::Bottom {
            self.header_row(columns, out)?;
        }
        Ok(())
    }
}

/// The whole content of a large value.
pub(crate) fn content(lob: &Lob, lobs: &mut dyn LobSource) -> Result<Vec<u8>, Error> {
    let mut bytes = Vec::new();
    let mut piece = vec![0; 64 * 1024];
    loop {
        let count = lobs.read(lob.id, bytes.len() as u64, &mut piece)?;
        if count == 0 {
            break;
        }
        bytes.extend_from_slice(&piece[..count]);
    }
    let complete = match &lob.preview {
        LobPreview::Text(preview) => bytes.len() >= preview.len(),
        LobPreview::Bytes(preview) => {
            bytes.len() as u64 >= lob.length.unwrap_or(preview.len() as u64)
        }
    };
    if complete {
        Ok(bytes)
    } else {
        Err(invalid("A large value cannot be read whole"))
    }
}

/// The whole text of a large value; binary content as hex, like small values.
pub(crate) fn whole(lob: &Lob, lobs: &mut dyn LobSource) -> Result<String, Error> {
    let bytes = content(lob, lobs)?;
    match &lob.preview {
        LobPreview::Text(_) => {
            String::from_utf8(bytes).map_err(|_| invalid("A large value cannot be read whole"))
        }
        LobPreview::Bytes(_) => Ok(Value::Bytes(bytes).text().unwrap_or_default()),
    }
}

/// Replaces the braces of an array outside of double quoted elements.
fn with_brackets(text: &str, brackets: Brackets) -> String {
    let (open, close) = match brackets {
        Brackets::Curly => return text.to_owned(),
        Brackets::Square => ('[', ']'),
        Brackets::Round => ('(', ')'),
    };
    let mut quoted = false;
    text.chars()
        .map(|c| {
            quoted ^= c == '"';
            match c {
                '{' if !quoted => open,
                '}' if !quoted => close,
                c => c,
            }
        })
        .collect()
}

/// A character which the encoding does not have becomes `?`, as in Java.
pub(crate) fn write_text(
    text: &str,
    encoding: &'static Encoding,
    out: &mut dyn Write,
) -> Result<(), Error> {
    let written = if encoding == UTF_8 {
        out.write_all(text.as_bytes())
    } else if encoding == UTF_16LE {
        let bytes: Vec<u8> = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
        out.write_all(&bytes)
    } else if encoding == UTF_16BE {
        let bytes: Vec<u8> = text.encode_utf16().flat_map(u16::to_be_bytes).collect();
        out.write_all(&bytes)
    } else {
        let mut bytes = Vec::with_capacity(text.len());
        for c in text.chars() {
            let mut one = [0; 4];
            let (encoded, _, missing) = encoding.encode(c.encode_utf8(&mut one));
            bytes.extend_from_slice(if missing { b"?" } else { &encoded });
        }
        out.write_all(&bytes)
    };
    written.map_err(|e| io_error("The data cannot be written", &e))
}
