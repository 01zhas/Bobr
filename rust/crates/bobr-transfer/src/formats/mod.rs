//! The formats of CE besides CSV, ported from the `DataExporter*` classes of
//! `data.transfer`, and the registry which builds any of them from the property ids and defaults of
//! `plugin.xml`.
//!
//! Binary values are written as hex text, as in the CSV export, where Java writes the raw bytes
//! into a text file.

mod json;
mod markup;
mod sql;
mod text;
mod xlsx;

use std::collections::BTreeMap;
use std::io::Write;

use bobr_core::{Error, ErrorCode};
use bobr_data::{LobPreview, LobSource, Value};
use encoding_rs::{Encoding, UTF_8};

use crate::csv::export::{whole, write_text};
use crate::{Column, Format};

/// A format of this module.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Sql,
    Json,
    Xml,
    Html,
    Markdown,
    Txt,
    DbUnit,
    SourceCode,
    Xlsx,
}

/// A setting of a format, as `plugin.xml` declares it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Property {
    pub id: &'static str,
    pub default: &'static str,
    /// The allowed values; empty for free text. `["true", "false"]` is a switch.
    pub values: &'static [&'static str],
}

const SWITCH: &[&str] = &["true", "false"];
const CASES: &[&str] = &["upper", "lower"];

const fn free(id: &'static str, default: &'static str) -> Property {
    Property {
        id,
        default,
        values: &[],
    }
}

const fn switch(id: &'static str, on: bool) -> Property {
    Property {
        id,
        default: if on { "true" } else { "false" },
        values: SWITCH,
    }
}

const fn choice(
    id: &'static str,
    default: &'static str,
    values: &'static [&'static str],
) -> Property {
    Property {
        id,
        default,
        values,
    }
}

impl Kind {
    pub const ALL: [Kind; 9] = [
        Kind::Sql,
        Kind::Json,
        Kind::Xml,
        Kind::Html,
        Kind::Markdown,
        Kind::Txt,
        Kind::DbUnit,
        Kind::SourceCode,
        Kind::Xlsx,
    ];

    /// The id of the processor in the Java registry.
    pub fn id(self) -> &'static str {
        match self {
            Self::Sql => "stream.sql",
            Self::Json => "stream.json",
            Self::Xml => "stream.xml",
            Self::Html => "stream.html",
            Self::Markdown => "stream.markdown.table",
            Self::Txt => "stream.txt",
            Self::DbUnit => "stream.dbunit",
            Self::SourceCode => "stream.source.code",
            Self::Xlsx => "stream.xlsx",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.id() == id)
    }

    /// The extension of its files.
    pub fn extension(self) -> &'static str {
        match self {
            Self::Sql => "sql",
            Self::Json => "json",
            Self::Xml | Self::DbUnit => "xml",
            Self::Html => "html",
            Self::Markdown => "md",
            Self::Txt => "txt",
            Self::SourceCode => "php",
            Self::Xlsx => "xlsx",
        }
    }

    /// A binary file has no encoding and no byte order mark.
    pub fn binary(self) -> bool {
        self == Self::Xlsx
    }

    /// The settings which change the output.
    pub fn properties(self) -> &'static [Property] {
        const SQL: &[Property] = &[
            free("userTableName", ""),
            switch("omitSchema", false),
            free("rowsInStatement", "10"),
            switch("lineBeforeRows", true),
            choice("keywordCase", "upper", CASES),
            choice("identifierCase", "as is", &["as is", "upper", "lower"]),
            choice(
                "upsertKeyword",
                "INSERT",
                &[
                    "INSERT",
                    "UPDATE OR",
                    "UPSERT INTO",
                    "REPLACE INTO",
                    "ON DUPLICATE KEY UPDATE",
                    "ON CONFLICT",
                ],
            ),
            free("insertOnConflict", ""),
        ];
        const JSON: &[Property] = &[
            switch("printTableName", true),
            switch("formatDateISO", true),
            choice("exportJsonValues", "string", &["string", "json"]),
        ];
        const XML: &[Property] = &[switch("includeDoctype", false)];
        const HTML: &[Property] = &[switch("tableHeader", true), switch("columnHeaders", true)];
        const MARKDOWN: &[Property] = &[
            free("nullString", ""),
            switch("showHeaderSeparator", true),
            switch("confluenceFormat", false),
            switch("escapeCellContent", false),
        ];
        const TXT: &[Property] = &[
            free("batchSize", "200"),
            free("minColumnLength", "3"),
            free("maxColumnLength", "0"),
            switch("showNulls", false),
            switch("delimHeader", true),
            switch("delimLeading", true),
            switch("delimTrailing", true),
            free("delimBetween", "|"),
            switch("showHeader", true),
        ];
        const DBUNIT: &[Property] = &[
            switch("upperCaseTableName", true),
            switch("upperCaseColumnNames", true),
            switch("includeNullValues", true),
            free("nullValueString", "[NULL]"),
        ];
        const SOURCE: &[Property] = &[
            choice("language", "PHP < 5.4", &["PHP < 5.4", "PHP 5.4+"]),
            switch("formatDateISOPHP", true),
            choice("quoteChar", "\"", &["\"", "'"]),
            choice(
                "rowDelimiter",
                "default",
                &["default", "\\n", "\\r", "\\r\\n"],
            ),
        ];
        const XLSX: &[Property] = &[
            switch("rownumber", false),
            choice("border", "THIN", &["NONE", "THIN", "THICK"]),
            free("nullString", ""),
            choice("header", "label", &["label", "description", "both", "none"]),
            choice(
                "headerfont",
                "BOLD",
                &["NONE", "BOLD", "ITALIC", "STRIKEOUT", "UNDERLINE"],
            ),
            free("trueString", "true"),
            free("falseString", "false"),
            switch("trimString", false),
            free("splitByRowCount", "1048575"),
            free("splitByColNum", "0"),
            choice(
                "dateFormat",
                "MM/dd/yy",
                &[
                    "MM/dd/yy",
                    "d-MMM-yy",
                    "d-MMM",
                    "MMM-yy",
                    "h:mm:ss",
                    "MM/dd/yy h:mm",
                ],
            ),
            switch("useDefaultSpreadsheetNames", true),
            free("sheetNamePattern", ""),
        ];
        match self {
            Self::Sql => SQL,
            Self::Json => JSON,
            Self::Xml => XML,
            Self::Html => HTML,
            Self::Markdown => MARKDOWN,
            Self::Txt => TXT,
            Self::DbUnit => DBUNIT,
            Self::SourceCode => SOURCE,
            Self::Xlsx => XLSX,
        }
    }
}

/// What a format needs to know about the data besides its rows.
#[derive(Debug, Clone)]
pub struct Context {
    /// The schema of the exported table, when there is one.
    pub schema: Option<String>,
    /// The name of the exported table or result.
    pub table: String,
    /// The columns which hold JSON.
    pub json_columns: Vec<usize>,
    pub encoding: &'static Encoding,
}

impl Default for Context {
    fn default() -> Self {
        Self {
            schema: None,
            table: "export".to_owned(),
            json_columns: Vec::new(),
            encoding: UTF_8,
        }
    }
}

/// The values of the settings; a missing one has its default.
struct Settings<'a> {
    kind: Kind,
    given: &'a BTreeMap<String, String>,
}

impl Settings<'_> {
    fn text(&self, id: &str) -> &str {
        self.given.get(id).map(String::as_str).unwrap_or_else(|| {
            self.kind
                .properties()
                .iter()
                .find(|property| property.id == id)
                .map_or("", |property| property.default)
        })
    }

    fn on(&self, id: &str) -> bool {
        self.text(id).eq_ignore_ascii_case("true")
    }

    fn number(&self, id: &str) -> usize {
        self.text(id).trim().parse().unwrap_or(0)
    }
}

/// A writer of the format. Settings which cannot give a correct file are an error.
pub fn create(
    kind: Kind,
    properties: &BTreeMap<String, String>,
    context: Context,
) -> Result<Box<dyn Format>, Error> {
    let settings = Settings {
        kind,
        given: properties,
    };
    for property in kind.properties() {
        let value = settings.text(property.id);
        if !property.values.is_empty() && !property.values.contains(&value) {
            return Err(Error::new(
                ErrorCode::InvalidArgument,
                format!("{} cannot be {value}", property.id),
            ));
        }
    }
    let out = Text {
        text: String::new(),
        encoding: context.encoding,
    };
    Ok(match kind {
        Kind::Sql => Box::new(sql::Sql::new(&settings, context, out)?),
        Kind::Json => Box::new(json::Json::new(&settings, context, out)?),
        Kind::SourceCode => Box::new(json::Php::new(&settings, context, out)),
        Kind::Xml => Box::new(markup::Xml::new(&settings, context, out)),
        Kind::DbUnit => Box::new(markup::DbUnit::new(&settings, context, out)),
        Kind::Html => Box::new(markup::Html::new(&settings, context, out)),
        Kind::Markdown => Box::new(text::Markdown::new(&settings, out)),
        Kind::Txt => Box::new(text::Txt::new(&settings, out)),
        Kind::Xlsx => Box::new(xlsx::Xlsx::new(&settings, context)),
    })
}

/// The text of a format on its way out.
struct Text {
    text: String,
    encoding: &'static Encoding,
}

impl Text {
    fn push(&mut self, text: &str) {
        self.text.push_str(text);
    }

    fn flush(&mut self, out: &mut dyn Write) -> Result<(), Error> {
        let result = write_text(&self.text, self.encoding, out);
        self.text.clear();
        result
    }
}

/// A value as CE shows it, `None` for NULL.
fn display(value: &Value, lobs: &mut dyn LobSource) -> Result<Option<String>, Error> {
    Ok(match value {
        Value::Lob(lob) => Some(whole(lob, lobs)?),
        // CE writes a space where ISO has a `T`
        Value::Timestamp(_) | Value::TimestampTz { .. } => {
            value.text().map(|text| text.replacen('T', " ", 1))
        }
        _ => value.text(),
    })
}

fn is_binary(value: &Value) -> bool {
    match value {
        Value::Bytes(_) => true,
        Value::Lob(lob) => matches!(lob.preview, LobPreview::Bytes(_)),
        _ => false,
    }
}

fn names(columns: &[Column]) -> impl Iterator<Item = &str> {
    columns.iter().map(|column| column.name.as_str())
}
