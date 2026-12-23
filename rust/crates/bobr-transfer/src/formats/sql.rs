//! `DataExporterSQL` for PostgreSQL.

use std::io::Write;

use bobr_core::{Error, ErrorCode};
use bobr_data::{LobSource, Value};
use bobr_sql::Dialect;

use super::{Context, Settings, Text, display, is_binary, names};
use crate::{Column, Format};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Case {
    AsIs,
    Upper,
    Lower,
}

impl Case {
    fn of(text: &str) -> Self {
        match text {
            "upper" => Self::Upper,
            "lower" => Self::Lower,
            _ => Self::AsIs,
        }
    }

    fn apply(self, text: &str) -> String {
        match self {
            Self::AsIs => text.to_owned(),
            Self::Upper => text.to_uppercase(),
            Self::Lower => text.to_lowercase(),
        }
    }
}

/// A name as PostgreSQL reads it back. `identifierCase` changes only names which need no quotes.
fn name(text: &str, case: Case) -> Result<String, Error> {
    if text.contains('\0') {
        return Err(Error::new(ErrorCode::InvalidArgument, "A name holds a NUL"));
    }
    let plain = text.starts_with(|c: char| c == '_' || c.is_ascii_lowercase())
        && text
            .chars()
            .all(|c| c == '_' || c.is_ascii_lowercase() || c.is_ascii_digit())
        && !Dialect::PostgreSql.is_keyword(text);
    Ok(if plain {
        case.apply(text)
    } else {
        format!("\"{}\"", text.replace('"', "\"\""))
    })
}

/// An array as PostgreSQL reads it. The text of the other formats is the one CE shows, which
/// cannot be read back.
fn array(items: &[Value]) -> String {
    let items: Vec<_> = items
        .iter()
        .map(|item| match item {
            Value::Null => "NULL".to_owned(),
            Value::Array(items) => array(items),
            item => {
                let mut text = item.text().unwrap_or_default();
                if matches!(item, Value::Bytes(_)) {
                    text.insert_str(0, "\\x");
                }
                format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
            }
        })
        .collect();
    format!("{{{}}}", items.join(","))
}

fn quoted(text: &str) -> String {
    format!("'{}'", text.replace('\'', "''"))
}

pub(super) struct Sql {
    table: String,
    rows_in_statement: u64,
    line_before_rows: bool,
    keywords: Case,
    identifiers: Case,
    keyword: String,
    conflict: String,
    rows: u64,
    out: Text,
}

impl Sql {
    pub(super) fn new(settings: &Settings, context: Context, out: Text) -> Result<Self, Error> {
        let identifiers = Case::of(settings.text("identifierCase"));
        let given = settings.text("userTableName");
        let table = if given.is_empty() {
            let table = name(&context.table, identifiers)?;
            match &context.schema {
                Some(schema) if !settings.on("omitSchema") => {
                    format!("{}.{table}", name(schema, identifiers)?)
                }
                _ => table,
            }
        } else {
            given.to_owned()
        };
        let keyword = settings.text("upsertKeyword").to_owned();
        // the other clauses are written only where Java writes them
        let conflict = if matches!(
            keyword.as_str(),
            "INSERT" | "ON CONFLICT" | "ON DUPLICATE KEY UPDATE"
        ) {
            settings.text("insertOnConflict").to_owned()
        } else {
            String::new()
        };
        Ok(Self {
            table,
            rows_in_statement: settings.number("rowsInStatement").max(1) as u64,
            line_before_rows: settings.on("lineBeforeRows"),
            keywords: Case::of(settings.text("keywordCase")),
            identifiers,
            keyword,
            conflict,
            rows: 0,
            out,
        })
    }

    fn word(&self, text: &str) -> String {
        self.keywords.apply(text)
    }

    fn conflict_clause(&mut self) {
        if self.conflict.is_empty() {
            return;
        }
        self.out.push(" ");
        if self.keyword != "INSERT" {
            let word = self.word(&self.keyword);
            self.out.push(&word);
            self.out.push(" ");
        }
        self.out.push(&self.conflict.clone());
    }

    fn value(&mut self, value: &Value, lobs: &mut dyn LobSource) -> Result<(), Error> {
        if let Value::Array(items) = value {
            self.out.push(&quoted(&array(items)));
            return Ok(());
        }
        let binary = is_binary(value);
        let number = match value {
            Value::Bool(_) | Value::Int(_) => true,
            Value::Float(v) => v.is_finite(),
            Value::Double(v) => v.is_finite(),
            Value::Decimal(_) => value
                .text()
                .is_some_and(|text| text != "NaN" && !text.ends_with("Infinity")),
            _ => false,
        };
        match display(value, lobs)? {
            None => self.out.push("NULL"),
            Some(text) if number => self.out.push(&text),
            Some(text) if binary => {
                self.out.push("'\\x");
                self.out.push(&text);
                self.out.push("'");
            }
            Some(text) => self.out.push(&quoted(&text)),
        }
        Ok(())
    }
}

impl Format for Sql {
    fn header(&mut self, _columns: &[Column], _out: &mut dyn Write) -> Result<(), Error> {
        self.rows = 0;
        Ok(())
    }

    fn row(
        &mut self,
        columns: &[Column],
        row: &[Value],
        lobs: &mut dyn LobSource,
        out: &mut dyn Write,
    ) -> Result<(), Error> {
        let single = self.rows_in_statement == 1;
        let first = single || self.rows.is_multiple_of(self.rows_in_statement);
        if first {
            if self.rows > 0 {
                if !single {
                    self.conflict_clause();
                    self.out.push(";");
                }
                if self.line_before_rows {
                    self.out.push("\n");
                }
            }
            let start = match self.keyword.as_str() {
                "UPDATE OR" => "UPDATE OR INSERT INTO",
                "UPSERT INTO" => "UPSERT INTO",
                "REPLACE INTO" => "REPLACE INTO",
                _ => "INSERT INTO",
            };
            let start = self.word(start);
            let mut list = Vec::with_capacity(columns.len());
            for column in names(columns) {
                list.push(name(column, self.identifiers)?);
            }
            let values = self.word("VALUES");
            self.out.push(&format!(
                "{start} {} ({}) {values}",
                self.table,
                list.join(",")
            ));
            if single {
                self.out.push(" (");
            } else if self.line_before_rows {
                self.out.push("\n");
            }
        } else {
            self.out.push(",");
            if self.line_before_rows {
                self.out.push("\n");
            }
        }
        if !single {
            if self.line_before_rows {
                self.out.push("\t");
            }
            self.out.push(" (");
        }
        self.rows += 1;
        for (i, value) in row.iter().enumerate() {
            if i > 0 {
                self.out.push(",");
            }
            self.value(value, lobs)?;
        }
        self.out.push(")");
        if single {
            self.conflict_clause();
            self.out.push(";");
        }
        self.out.flush(out)
    }

    fn footer(&mut self, _columns: &[Column], out: &mut dyn Write) -> Result<(), Error> {
        if self.rows > 0 {
            if self.rows_in_statement > 1 {
                self.conflict_clause();
                self.out.push(";");
            }
            self.out.push("\n");
        }
        self.out.flush(out)
    }
}
