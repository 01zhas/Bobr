//! Reading as `DataImporterCSV` with the parser of `org.jkiss.utils.csv`, one record at a time.

use std::io::Read;

use bobr_core::{Error, ErrorCode};
use encoding_rs::{Decoder, Encoding, UTF_8};

use crate::pipeline::io_error;

/// A record which grows past this is taken for a quote which is never closed.
const MAX_RECORD: usize = 64 << 20;

/// The settings of the processor, with the defaults of its declaration in `plugin.xml`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportOptions {
    pub delimiter: String,
    /// Empty turns quotes off.
    pub quote: String,
    /// Empty turns escapes off. Java's default reads `\"` inside quotes as a quote, so a value
    /// which ends with a backslash does not come back from an export.
    pub escape: String,
    /// Text outside of quotes is dropped.
    pub strict_quotes: bool,
    /// The first record names the columns.
    pub header: bool,
    /// A cell with this text is NULL. Empty means none.
    pub null_string: String,
    pub empty_string_null: bool,
    pub trim: bool,
    pub encoding: &'static Encoding,
    /// A record with another number of cells than the first one is an error. Without it, missing
    /// cells are NULL and further ones are dropped, as in Java.
    pub strict: bool,
}

impl Default for ImportOptions {
    fn default() -> Self {
        Self {
            delimiter: ",".to_owned(),
            quote: "\"".to_owned(),
            escape: "\\".to_owned(),
            strict_quotes: false,
            header: true,
            null_string: String::new(),
            empty_string_null: false,
            trim: false,
            encoding: UTF_8,
            strict: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
    /// The line of the file on which the record starts, from 1.
    pub line: u64,
    pub cells: Vec<Option<String>>,
    /// The number of cells which the file has there, before padding or dropping.
    pub found: usize,
}

fn invalid(line: u64, message: &str) -> Error {
    Error::new(
        ErrorCode::InvalidArgument,
        format!("Line {line}: {message}"),
    )
}

/// Lines of decoded text, ended by LF, CR or CR LF.
struct Lines<R> {
    input: R,
    decoder: Decoder,
    text: String,
    at: usize,
    ended: bool,
}

impl<R: Read> Lines<R> {
    fn fill(&mut self) -> Result<(), Error> {
        self.text.drain(..self.at);
        self.at = 0;
        let mut bytes = [0; 16 * 1024];
        let count = self
            .input
            .read(&mut bytes)
            .map_err(|e| io_error("The file cannot be read", &e))?;
        self.ended = count == 0;
        let room = self.decoder.max_utf8_buffer_length(count);
        self.text.reserve(room.unwrap_or(4 * count + 16));
        // the text has room for everything the bytes can become
        let _ = self
            .decoder
            .decode_to_string(&bytes[..count], &mut self.text, self.ended);
        Ok(())
    }

    fn next(&mut self) -> Result<Option<String>, Error> {
        loop {
            let rest = &self.text[self.at..];
            if let Some(end) = rest.find(['\n', '\r']) {
                // a CR at the end of the buffer may be the half of a CR LF
                if rest.as_bytes()[end] == b'\n' || end + 1 < rest.len() || self.ended {
                    let line = rest[..end].to_owned();
                    let crlf = rest[end..].starts_with("\r\n");
                    self.at += end + if crlf { 2 } else { 1 };
                    return Ok(Some(line));
                }
            } else if self.ended {
                let line = (!rest.is_empty()).then(|| rest.to_owned());
                self.at = self.text.len();
                return Ok(line);
            }
            if self.text.len() - self.at > MAX_RECORD {
                return Err(invalid(0, "a line is too long"));
            }
            self.fill()?;
        }
    }
}

#[derive(Clone, Copy)]
enum Special {
    Separator,
    Quote,
    Escape,
}

/// The state of `CSVParser` across the lines of one record.
struct Parser {
    /// Longest first, so that one which begins another does not hide it.
    specials: Vec<(String, Special)>,
    quote: String,
    escape: String,
    separator: String,
    strict_quotes: bool,
    /// The unfinished field of the previous line.
    pending: Option<String>,
    in_quotes: bool,
    quotes_in_field: bool,
}

impl Parser {
    fn special(&self, text: &str) -> Option<(Special, usize)> {
        self.specials
            .iter()
            .find(|(special, _)| text.starts_with(special.as_str()))
            .map(|(special, kind)| (*kind, special.len()))
    }

    fn line(&mut self, line: &str, fields: &mut Vec<String>) {
        let mut field = match self.pending.take() {
            Some(pending) => {
                self.in_quotes = true;
                pending
            }
            None => {
                self.in_quotes = false;
                String::new()
            }
        };
        let mut at = 0;
        while at < line.len() {
            let rest = &line[at..];
            match self.special(rest) {
                Some((Special::Quote, length)) => {
                    at += length;
                    if !self.in_quotes {
                        self.in_quotes = true;
                        if !field.is_empty() {
                            field.push_str(&self.quote);
                            self.quotes_in_field = true;
                        }
                    } else if let Some((Special::Quote, length)) = self.special(&line[at..]) {
                        field.push_str(&self.quote);
                        at += length;
                    } else {
                        self.in_quotes = false;
                        if std::mem::take(&mut self.quotes_in_field) {
                            field.push_str(&self.quote);
                        }
                    }
                }
                Some((Special::Escape, length)) => {
                    at += length;
                    match self.special(&line[at..]) {
                        Some((Special::Quote, length)) if self.in_quotes => {
                            field.push_str(&self.quote);
                            at += length;
                        }
                        Some((Special::Escape, length)) if self.in_quotes => {
                            field.push_str(&self.escape);
                            at += length;
                        }
                        _ => field.push_str(&self.escape),
                    }
                }
                Some((Special::Separator, length)) => {
                    at += length;
                    if self.in_quotes {
                        field.push_str(&self.separator);
                    } else {
                        fields.push(std::mem::take(&mut field));
                    }
                }
                None => {
                    let c = rest.chars().next().expect("the line goes on");
                    if !self.strict_quotes || self.in_quotes {
                        field.push(c);
                    }
                    at += c.len_utf8();
                }
            }
        }
        if self.in_quotes {
            field.push('\n');
            self.pending = Some(field);
        } else {
            fields.push(field);
        }
    }
}

pub struct CsvReader<R> {
    lines: Lines<R>,
    parser: Parser,
    options: ImportOptions,
    line: u64,
    header: Vec<String>,
    /// The number of cells of every record, known after the first one.
    width: Option<usize>,
}

impl<R: Read> CsvReader<R> {
    pub fn new(input: R, options: ImportOptions) -> Result<Self, Error> {
        let mut specials = Vec::new();
        for (text, kind) in [
            (&options.delimiter, Special::Separator),
            (&options.quote, Special::Quote),
            (&options.escape, Special::Escape),
        ] {
            if specials.iter().any(|(other, _)| other == text) {
                return Err(Error::new(
                    ErrorCode::InvalidArgument,
                    "The delimiter, the quote and the escape must differ",
                ));
            }
            if !text.is_empty() {
                specials.push((text.clone(), kind));
            }
        }
        if options.delimiter.is_empty() {
            return Err(Error::new(
                ErrorCode::InvalidArgument,
                "A delimiter is needed",
            ));
        }
        specials.sort_by(|a, b| b.0.len().cmp(&a.0.len()).then_with(|| a.0.cmp(&b.0)));
        let parser = Parser {
            specials,
            quote: options.quote.clone(),
            escape: options.escape.clone(),
            separator: options.delimiter.clone(),
            strict_quotes: options.strict_quotes,
            pending: None,
            in_quotes: false,
            quotes_in_field: false,
        };
        let mut reader = Self {
            lines: Lines {
                input,
                decoder: options.encoding.new_decoder_with_bom_removal(),
                text: String::new(),
                at: 0,
                ended: false,
            },
            parser,
            line: 0,
            header: Vec::new(),
            width: None,
            options,
        };
        if reader.options.header
            && let Some((_, fields)) = reader.fields()?
        {
            reader.width = Some(fields.len());
            reader.header = fields;
        }
        Ok(reader)
    }

    /// The names of the columns, empty without a header.
    pub fn header(&self) -> &[String] {
        &self.header
    }

    fn fields(&mut self) -> Result<Option<(u64, Vec<String>)>, Error> {
        let start = self.line + 1;
        let mut fields = Vec::new();
        let mut size = 0;
        loop {
            let Some(line) = self.lines.next()? else {
                if self.parser.pending.is_some() {
                    return Err(invalid(start, "a quoted field is never closed"));
                }
                return Ok(None);
            };
            self.line += 1;
            size += line.len();
            if size > MAX_RECORD {
                return Err(invalid(start, "the record is too long"));
            }
            self.parser.line(&line, &mut fields);
            if self.parser.pending.is_none() {
                return Ok(Some((start, fields)));
            }
        }
    }

    /// The next record after the header.
    pub fn record(&mut self) -> Result<Option<Record>, Error> {
        let Some((line, mut fields)) = self.fields()? else {
            return Ok(None);
        };
        let width = *self.width.get_or_insert(fields.len());
        if self.options.strict && fields.len() != width {
            let message = format!("{} cells instead of {width}", fields.len());
            return Err(invalid(line, &message));
        }
        let found = fields.len();
        fields.resize(width, String::new());
        let options = &self.options;
        let cells = fields
            .into_iter()
            .enumerate()
            .map(|(place, mut cell)| {
                if place >= found {
                    return None;
                }
                if options.trim {
                    cell = cell.trim_matches(|c| c <= ' ').to_owned();
                }
                let null = options.empty_string_null && cell.is_empty()
                    || !options.null_string.is_empty() && cell == options.null_string;
                (!null).then_some(cell)
            })
            .collect();
        Ok(Some(Record { line, cells, found }))
    }
}
