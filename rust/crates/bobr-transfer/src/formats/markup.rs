//! `DataExporterXML`, `DataExporterDbUnit` and `DataExporterHTML`.

use std::collections::HashSet;
use std::fmt::Write as _;
use std::io::Write;

use bobr_core::Error;
use bobr_data::{LobSource, Value};
use encoding_rs::Encoding;

use super::{Context, Settings, Text, display, is_binary, names};
use crate::csv::export::content;
use crate::{Column, Format};

/// `XMLUtils.escapeXml`. Characters which XML 1.0 does not have at all are dropped, or no reader
/// would open the file; Java writes them.
fn escape(out: &mut String, text: &str) {
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '\t' | '\n' | '\r' => out.push(c),
            c if c < ' ' || matches!(c, '\u{fffe}' | '\u{ffff}') => {}
            c => out.push(c),
        }
    }
}

/// `DTUtils.escapeXmlElementName`.
fn element(name: &str, encoding: &'static Encoding) -> String {
    let mut out = String::new();
    let mut replaced = false;
    for c in name.chars() {
        let mut one = [0; 4];
        let kept = c.is_alphanumeric()
            && !('\u{80}'..='\u{bf}').contains(&c)
            && !encoding.encode(c.encode_utf8(&mut one)).2;
        if kept {
            out.push(c);
        } else if !replaced {
            out.push('_');
        }
        replaced = !kept;
    }
    if !out.starts_with(|c: char| c.is_alphabetic() || c == '_') {
        out.insert(0, '_');
    }
    out
}

fn declaration(out: &mut Text) {
    let name = out.encoding.name();
    let _ = writeln!(out.text, "<?xml version=\"1.0\" encoding=\"{name}\"?>");
}

pub(super) struct Xml {
    table: String,
    doctype: bool,
    out: Text,
}

impl Xml {
    pub(super) fn new(settings: &Settings, context: Context, out: Text) -> Self {
        Self {
            table: element(&context.table, context.encoding),
            doctype: settings.on("includeDoctype"),
            out,
        }
    }
}

impl Format for Xml {
    fn header(&mut self, columns: &[Column], out: &mut dyn Write) -> Result<(), Error> {
        declaration(&mut self.out);
        let table = &self.table;
        if self.doctype {
            let names: Vec<_> = names(columns)
                .map(|name| element(name, self.out.encoding))
                .collect();
            let _ = write!(
                self.out.text,
                "<!DOCTYPE {table} [\n  <!ELEMENT {table} (DATA_RECORD*)>\n  \
                 <!ELEMENT DATA_RECORD ({}?)+>\n",
                names.join("?,")
            );
            for name in &names {
                let _ = writeln!(self.out.text, "  <!ELEMENT {name} (#PCDATA)>");
            }
            self.out.push("]>\n");
        }
        let _ = writeln!(self.out.text, "<{table}>");
        self.out.flush(out)
    }

    fn row(
        &mut self,
        columns: &[Column],
        row: &[Value],
        lobs: &mut dyn LobSource,
        out: &mut dyn Write,
    ) -> Result<(), Error> {
        self.out.push("  <DATA_RECORD>\n");
        for (column, value) in columns.iter().zip(row) {
            let name = element(&column.name, self.out.encoding);
            let _ = write!(self.out.text, "    <{name}>");
            if let Some(text) = display(value, lobs)? {
                escape(&mut self.out.text, &text);
            }
            let _ = writeln!(self.out.text, "</{name}>");
        }
        self.out.push("  </DATA_RECORD>\n");
        self.out.flush(out)
    }

    fn footer(&mut self, _columns: &[Column], out: &mut dyn Write) -> Result<(), Error> {
        let _ = writeln!(self.out.text, "</{}>", self.table);
        self.out.flush(out)
    }
}

pub(super) struct DbUnit {
    table: String,
    upper_columns: bool,
    nulls: bool,
    null_text: String,
    columns: Vec<String>,
    out: Text,
}

impl DbUnit {
    pub(super) fn new(settings: &Settings, context: Context, out: Text) -> Self {
        let table = if settings.on("upperCaseTableName") {
            context.table.to_uppercase()
        } else {
            context.table
        };
        Self {
            table: element(&table, context.encoding),
            upper_columns: settings.on("upperCaseColumnNames"),
            nulls: settings.on("includeNullValues"),
            null_text: settings.text("nullValueString").to_owned(),
            columns: Vec::new(),
            out,
        }
    }

    /// The attribute names; a name which comes twice gets a number.
    fn attributes(&self, columns: &[Column]) -> Vec<String> {
        let mut found: Vec<String> = names(columns)
            .map(|name| {
                let name = if self.upper_columns {
                    name.to_uppercase()
                } else {
                    name.to_owned()
                };
                element(&name, self.out.encoding)
            })
            .collect();
        let reserved: HashSet<String> = found.iter().cloned().collect();
        let mut used = HashSet::new();
        for name in &mut found {
            if used.insert(name.clone()) {
                continue;
            }
            let mut suffix = 2;
            loop {
                let unique = format!("{name}_{suffix}");
                suffix += 1;
                if !reserved.contains(&unique) && used.insert(unique.clone()) {
                    *name = unique;
                    break;
                }
            }
        }
        found
    }
}

/// The date and number forms of DbUnit.
fn dbunit_text(value: &Value, lobs: &mut dyn LobSource) -> Result<Option<String>, Error> {
    if is_binary(value) {
        return Ok(Some(match value {
            Value::Bytes(bytes) => base64(bytes),
            Value::Lob(lob) => base64(&content(lob, lobs)?),
            _ => String::new(),
        }));
    }
    Ok(match value {
        // at least one digit after the point, as `%.1f` of Java
        Value::Decimal(_) | Value::Float(_) | Value::Double(_) => value.text().map(|text| {
            let plain = !text.contains(['.', 'E', 'e', 'N', 'I']);
            if plain { text + ".0" } else { text }
        }),
        // Java writes the nanoseconds as a number: 0 stays "0", 5 ms reads "5000000"
        Value::Timestamp(local) | Value::TimestampTz { local, .. } => {
            let time = local.time;
            Some(format!(
                "{} {:02}:{:02}:{:02}.{}",
                local.date,
                time.hour(),
                time.minute(),
                time.second(),
                time.nanosecond()
            ))
        }
        Value::Time(time) | Value::TimeTz(time, _) => Some(format!(
            "{:02}:{:02}:{:02}",
            time.hour(),
            time.minute(),
            time.second()
        )),
        _ => display(value, lobs)?,
    })
}

fn base64(bytes: &[u8]) -> String {
    const DIGITS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let mut three = [0_u8; 3];
        three[..chunk.len()].copy_from_slice(chunk);
        let bits = u32::from_be_bytes([0, three[0], three[1], three[2]]);
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(char::from(DIGITS[(bits >> (18 - 6 * i) & 63) as usize]));
            } else {
                out.push('=');
            }
        }
    }
    out
}

impl Format for DbUnit {
    fn header(&mut self, columns: &[Column], out: &mut dyn Write) -> Result<(), Error> {
        self.columns = self.attributes(columns);
        declaration(&mut self.out);
        self.out.push("<dataset>\n");
        self.out.flush(out)
    }

    fn row(
        &mut self,
        _columns: &[Column],
        row: &[Value],
        lobs: &mut dyn LobSource,
        out: &mut dyn Write,
    ) -> Result<(), Error> {
        let _ = write!(self.out.text, "    <{}", self.table);
        for (name, value) in self.columns.iter().zip(row) {
            let text = dbunit_text(value, lobs)?;
            if text.is_none() && !self.nulls {
                continue;
            }
            let _ = write!(self.out.text, " {name}=\"");
            escape(
                &mut self.out.text,
                text.as_deref().unwrap_or(&self.null_text),
            );
            self.out.push("\"");
        }
        self.out.push("/>\n");
        self.out.flush(out)
    }

    fn footer(&mut self, _columns: &[Column], out: &mut dyn Write) -> Result<(), Error> {
        self.out.push("</dataset>\n");
        self.out.flush(out)
    }
}

const STYLE: &str = "table {border: medium solid #6495ed;border-collapse: collapse;width: 100%;} \
th{font-family: monospace;border: thin solid #6495ed;padding: 5px;background-color: #D0E3FA;}\
th{text-align: left;}td{font-family: sans-serif;border: thin solid #6495ed;padding: 5px;\
text-align: center;}.odd{background:#e8edff;}img{padding:5px; border:solid; \
border-color: #dddddd #aaaaaa #aaaaaa #dddddd; border-width: 1px 2px 2px 1px; \
background-color:white;}";

/// `CommonUtils.escapeHtml`.
fn html(out: &mut String, text: &str) {
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '\r' => {
                chars.next_if_eq(&'\n');
                out.push_str("<br>");
            }
            '\n' => out.push_str("<br>"),
            c => out.push(c),
        }
    }
}

pub(super) struct Html {
    table: String,
    title: bool,
    column_names: bool,
    rows: u64,
    out: Text,
}

impl Html {
    pub(super) fn new(settings: &Settings, context: Context, out: Text) -> Self {
        Self {
            table: context.table,
            title: settings.on("tableHeader"),
            column_names: settings.on("columnHeaders"),
            rows: 0,
            out,
        }
    }
}

impl Format for Html {
    fn header(&mut self, columns: &[Column], out: &mut dyn Write) -> Result<(), Error> {
        let charset = self.out.encoding.name();
        let _ = write!(
            self.out.text,
            "<!DOCTYPE html>\n<html>\n<head>\n<meta charset=\"{charset}\"/><style>\n\
             {STYLE}</style>\n</head>\n<body>\n<table>"
        );
        if self.title {
            let _ = write!(
                self.out.text,
                "<tr><th colspan=\"{}\"><pre><code>",
                columns.len()
            );
            html(&mut self.out.text, &self.table);
            self.out.push("</code></pre></th></tr>");
        }
        if self.column_names {
            self.out.push("<tr>");
            for name in names(columns) {
                self.out.push("<th>");
                html(&mut self.out.text, name);
                self.out.push("</th>");
            }
            self.out.push("</tr>");
        }
        self.out.flush(out)
    }

    fn row(
        &mut self,
        _columns: &[Column],
        row: &[Value],
        lobs: &mut dyn LobSource,
        out: &mut dyn Write,
    ) -> Result<(), Error> {
        self.out.push(if self.rows.is_multiple_of(2) {
            "<tr class=\"odd\">"
        } else {
            "<tr>"
        });
        self.rows += 1;
        for value in row {
            self.out.push("<td>");
            match display(value, lobs)? {
                Some(text) => html(&mut self.out.text, &text),
                None => self.out.push("&nbsp;"),
            }
            self.out.push("</td>");
        }
        self.out.push("</tr>\n");
        self.out.flush(out)
    }

    fn footer(&mut self, _columns: &[Column], out: &mut dyn Write) -> Result<(), Error> {
        self.out.push("</table></body></html>");
        self.out.flush(out)
    }
}
