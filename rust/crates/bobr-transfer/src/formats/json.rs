//! `DataExporterJSON` and `DataExporterSourceCode`, which shares its escapes and dates.

use std::fmt::Write as _;
use std::io::Write;

use bobr_core::Error;
use bobr_data::{LobSource, Pattern, TimeZone, Value};

use super::{Context, Settings, Text, display, is_binary};
use crate::{Column, Format};

/// `JSONUtils.escapeJsonString`, quotes included.
fn quote_into(out: &mut String, text: &str, quote: char) {
    out.push(quote);
    for c in text.chars() {
        match c {
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{c}' => out.push_str("\\f"),
            '\u{8}' => out.push_str("\\b"),
            '"' | '\\' | '/' => {
                out.push('\\');
                out.push(c);
            }
            c if c < ' ' => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push(quote);
}

/// `JSONUtils.formatDate`. An instant is written in UTC with a `Z`. A date and time without a zone
/// stays as it is, where Java shifts it by the zone of the machine and adds a `Z`.
struct IsoDates {
    instant: Pattern,
    local: Pattern,
    utc: TimeZone,
}

impl IsoDates {
    fn new() -> Result<Self, Error> {
        Ok(Self {
            instant: Pattern::new("yyyy-MM-dd'T'HH:mm:ss.SSS'Z'")?,
            local: Pattern::new("yyyy-MM-dd'T'HH:mm:ss.SSS")?,
            utc: TimeZone::named("UTC")?,
        })
    }

    /// `None` when the value is not a date or time.
    fn format(&self, value: &Value) -> Result<Option<String>, Error> {
        Ok(match value {
            Value::TimestampTz { .. } => Some(self.instant.format(value, Some(&self.utc))?),
            Value::Timestamp(_) => Some(self.local.format(value, None)?),
            Value::Date(_) | Value::Time(_) | Value::TimeTz(..) => value.text(),
            _ => None,
        })
    }
}

/// A number which is not finite has no literal and becomes a string, like in PostgreSQL.
fn literal(value: &Value) -> Option<(String, bool)> {
    match value {
        Value::Bool(_) | Value::Int(_) => value.text().map(|text| (text, false)),
        Value::Decimal(_) => value
            .text()
            .map(|text| (text.clone(), text == "NaN" || text.ends_with("Infinity"))),
        Value::Float(v) => value.text().map(|text| (text, !v.is_finite())),
        Value::Double(v) => value.text().map(|text| (text, !v.is_finite())),
        _ => None,
    }
}

pub(super) struct Json {
    table: Option<String>,
    dates: Option<IsoDates>,
    /// Columns whose text is JSON and is written as it is.
    raw: Vec<usize>,
    rows: u64,
    out: Text,
}

impl Json {
    pub(super) fn new(settings: &Settings, context: Context, out: Text) -> Result<Self, Error> {
        Ok(Self {
            table: settings.on("printTableName").then_some(context.table),
            dates: settings
                .on("formatDateISO")
                .then(IsoDates::new)
                .transpose()?,
            raw: if settings.text("exportJsonValues") == "json" {
                context.json_columns
            } else {
                Vec::new()
            },
            rows: 0,
            out,
        })
    }
}

impl Format for Json {
    fn header(&mut self, _columns: &[Column], out: &mut dyn Write) -> Result<(), Error> {
        self.rows = 0;
        if let Some(table) = &self.table {
            self.out.push("{\n");
            quote_into(&mut self.out.text, table, '"');
            self.out.push(": ");
        }
        self.out.push("[\n");
        self.out.flush(out)
    }

    fn row(
        &mut self,
        columns: &[Column],
        row: &[Value],
        lobs: &mut dyn LobSource,
        out: &mut dyn Write,
    ) -> Result<(), Error> {
        if self.rows > 0 {
            self.out.push(",\n");
        }
        self.rows += 1;
        self.out.push("\t{\n");
        for (i, (column, value)) in columns.iter().zip(row).enumerate() {
            self.out.push("\t\t");
            quote_into(&mut self.out.text, &column.name, '"');
            self.out.push(" : ");
            let date = match &self.dates {
                Some(dates) => dates.format(value)?,
                None => None,
            };
            if let Some(date) = date {
                quote_into(&mut self.out.text, &date, '"');
            } else if let Some((number, quoted)) = literal(value) {
                if quoted {
                    quote_into(&mut self.out.text, &number, '"');
                } else {
                    self.out.push(&number);
                }
            } else {
                match display(value, lobs)? {
                    None => self.out.push("null"),
                    Some(text) if self.raw.contains(&i) && !is_binary(value) => {
                        self.out.push(&text);
                    }
                    Some(text) => quote_into(&mut self.out.text, &text, '"'),
                }
            }
            if i + 1 < columns.len() {
                self.out.push(",");
            }
            self.out.push("\n");
        }
        self.out.push("\t}");
        self.out.flush(out)
    }

    fn footer(&mut self, _columns: &[Column], out: &mut dyn Write) -> Result<(), Error> {
        self.out.push("\n]");
        if self.table.is_some() {
            self.out.push("}");
        }
        self.out.push("\n");
        self.out.flush(out)
    }
}

pub(super) struct Php {
    table: String,
    short: bool,
    iso: bool,
    quote: char,
    line: &'static str,
    rows: u64,
    out: Text,
}

impl Php {
    pub(super) fn new(settings: &Settings, context: Context, out: Text) -> Self {
        Self {
            table: context.table,
            short: settings.text("language") == "PHP 5.4+",
            iso: settings.on("formatDateISOPHP"),
            quote: if settings.text("quoteChar") == "'" {
                '\''
            } else {
                '"'
            },
            line: match settings.text("rowDelimiter") {
                "\\r" => "\r",
                "\\r\\n" => "\r\n",
                _ => "\n",
            },
            rows: 0,
            out,
        }
    }
}

impl Format for Php {
    fn header(&mut self, _columns: &[Column], out: &mut dyn Write) -> Result<(), Error> {
        self.rows = 0;
        let open = if self.short { "[" } else { "array(" };
        let line = self.line;
        let _ = write!(self.out.text, "<?php{line}${} = {open}{line}", self.table);
        self.out.flush(out)
    }

    fn row(
        &mut self,
        columns: &[Column],
        row: &[Value],
        lobs: &mut dyn LobSource,
        out: &mut dyn Write,
    ) -> Result<(), Error> {
        let dates = self.iso.then(IsoDates::new).transpose()?;
        let line = self.line;
        if self.rows > 0 {
            self.out.push(",");
            self.out.push(line);
        }
        self.rows += 1;
        self.out.push(if self.short { "\t[" } else { "\tarray(" });
        self.out.push(line);
        for (i, (column, value)) in columns.iter().zip(row).enumerate() {
            self.out.push("\t\t");
            quote_into(&mut self.out.text, &column.name, self.quote);
            self.out.push(" => ");
            let date = match &dates {
                Some(dates) => dates.format(value)?,
                None => None,
            };
            if let Some(date) = date {
                quote_into(&mut self.out.text, &date, self.quote);
            } else if let Some((number, _)) = literal(value) {
                self.out.push(&number);
            } else {
                match display(value, lobs)? {
                    None => self.out.push("null"),
                    Some(text) => quote_into(&mut self.out.text, &text, self.quote),
                }
            }
            if i + 1 < columns.len() {
                self.out.push(",");
            }
            self.out.push(line);
        }
        self.out.push(if self.short { "\t]" } else { "\t)" });
        self.out.flush(out)
    }

    fn footer(&mut self, _columns: &[Column], out: &mut dyn Write) -> Result<(), Error> {
        let line = self.line;
        let close = if self.short { "]" } else { ")" };
        let _ = write!(self.out.text, "{line}{close};{line}?>");
        self.out.flush(out)
    }
}
