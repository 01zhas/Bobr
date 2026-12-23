//! Records of a CSV file, or rows of another connection, into one table of PostgreSQL.
//!
//! The values go as text literals and the database converts them itself, so decimals, dates and
//! the rest mean what they mean in SQL. A statement is sent once, whatever happens to it.

use std::io::Read;
use std::time::Duration;

use bobr_core::{Error, ErrorCode};
use bobr_data::Value;
use bobr_data::changes::{Dialect, literal};
use bobr_jdbc::execution::{Transaction, transaction};
use bobr_jdbc::protocol::Outcome as Sent;
use bobr_jdbc::script::Connection;
use bobr_sql::script::Outcome;

use crate::Source;
use crate::csv::export::whole;
use crate::csv::{CsvReader, Record};

/// Rows which are not written are listed up to this number; all of them are counted.
const LISTED: usize = 100;
/// The worker is stopped when a commit or rollback takes longer, and the outcome is unknown.
const WAIT: Duration = Duration::from_secs(300);
const SAVEPOINT: &str = "bobr_import";

/// A column of the table and the column of the file which fills it. A column without one is left
/// out of the statement, so it gets its default.
#[derive(Debug, Clone)]
pub struct Column {
    pub name: String,
    pub type_name: String,
    pub source: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Text,
    /// Hex. An empty cell is NULL.
    Binary,
    /// An empty cell is NULL.
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OnError {
    /// Stop and take back the rows which are not committed.
    #[default]
    Stop,
    /// Leave the row out and go on. Rows are sent one by one, behind a savepoint each.
    Skip,
}

#[derive(Debug, Clone)]
pub struct Settings {
    /// Rows of one `INSERT`.
    pub batch_rows: usize,
    /// Commit after this many rows. `None` commits once, at the end.
    pub commit_rows: Option<u64>,
    pub on_error: OnError,
    /// A record with another number of cells than this is an error.
    pub cells: Option<usize>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            batch_rows: 100,
            commit_rows: None,
            on_error: OnError::Stop,
            cells: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum End {
    Done,
    /// The database holds the committed rows only.
    Stopped {
        first_line: u64,
        last_line: u64,
        message: String,
    },
    Canceled,
    /// The database may also hold the rows of these lines. Nothing is to be sent again without
    /// looking at it.
    Unknown {
        first_line: u64,
        last_line: u64,
        message: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Imported {
    /// Rows which the database has committed.
    pub committed: u64,
    pub skipped: u64,
    /// Line and reason of the first skipped rows.
    pub errors: Vec<(u64, String)>,
    pub end: End,
}

#[derive(Debug, Clone)]
pub enum Fault {
    Failed(String),
    Unknown(String),
}

/// The connection of the import. It has no other work, and it commits by itself before and after.
pub trait Target {
    fn execute(&mut self, sql: &str, canceled: &dyn Fn() -> bool) -> Outcome;
    fn transaction(&mut self, action: Transaction) -> Result<(), Fault>;
}

impl Target for Connection<'_> {
    fn execute(&mut self, sql: &str, canceled: &dyn Fn() -> bool) -> Outcome {
        Connection::execute(self, sql, canceled, &mut |_| {})
    }

    fn transaction(&mut self, action: Transaction) -> Result<(), Fault> {
        match transaction(self.worker, self.session, action, WAIT) {
            Ok(()) | Err((Sent::Applied, _)) => Ok(()),
            Err((Sent::Unknown, problem)) => Err(Fault::Unknown(format!("{problem:?}"))),
            Err((_, problem)) => Err(Fault::Failed(format!("{problem:?}"))),
        }
    }
}

fn invalid(message: impl AsRef<str>) -> Error {
    Error::new(ErrorCode::InvalidArgument, message)
}

fn quoted(name: &str) -> Result<String, Error> {
    if name.contains('\0') {
        return Err(invalid("A name holds a NUL"));
    }
    Ok(format!("\"{}\"", name.replace('"', "\"\"")))
}

/// Where the rows of an import come from.
pub trait Records {
    fn record(&mut self) -> Result<Option<Record>, Error>;
}

impl<R: Read> Records for CsvReader<R> {
    fn record(&mut self) -> Result<Option<Record>, Error> {
        CsvReader::record(self)
    }
}

/// An array as PostgreSQL reads it. The text of the exports is the one CE shows, which cannot be
/// read back.
pub(crate) fn array(items: &[Value]) -> String {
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

/// The rows of a query on another connection as records; lines are the numbers of the rows. The
/// values go as text which PostgreSQL reads back. A plan for them is made by [`Plan::copy`].
pub struct Copied<'a> {
    source: &'a mut dyn Source,
    batch: std::vec::IntoIter<Vec<Value>>,
    row: u64,
}

impl<'a> Copied<'a> {
    pub fn new(source: &'a mut dyn Source) -> Self {
        Self {
            source,
            batch: Vec::new().into_iter(),
            row: 0,
        }
    }

    fn cell(&mut self, value: &Value) -> Result<Option<String>, Error> {
        Ok(match value {
            Value::Null => None,
            Value::Array(items) => Some(array(items)),
            Value::Struct { .. } => return Err(invalid("A composite value cannot be copied")),
            // the name of the zone is not a part of what PostgreSQL reads
            Value::TimestampTz { local, offset, .. } => Some(format!("{local}{offset}")),
            Value::Lob(lob) => Some(whole(lob, self.source)?),
            value => value.text(),
        })
    }
}

impl Records for Copied<'_> {
    fn record(&mut self) -> Result<Option<Record>, Error> {
        let values = loop {
            if let Some(values) = self.batch.next() {
                break values;
            }
            match self.source.next_rows()? {
                Some(rows) => self.batch = rows.into_iter(),
                None => return Ok(None),
            }
        };
        self.row += 1;
        let cells = values
            .iter()
            .map(|value| self.cell(value))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Some(Record {
            line: self.row,
            found: cells.len(),
            cells,
        }))
    }
}

/// What happens to a row whose key the table already has.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Duplicates {
    /// It is an error like any other.
    #[default]
    Fail,
    /// The row of the table stays, and the new one counts as skipped.
    Skip,
    /// The row of the table gets the new values.
    Update,
}

/// The statement of an import, checked before anything is sent.
#[derive(Debug, Clone)]
pub struct Plan {
    head: String,
    columns: Vec<(usize, Kind)>,
    /// An empty value is itself, not NULL: the source tells the two apart.
    exact: bool,
    /// The quoted name of the table and of each column.
    table: String,
    names: Vec<String>,
    /// Statements which run first, in the transaction of the rows.
    first: Vec<String>,
    /// The end of each `INSERT`.
    tail: String,
    /// The database may leave rows out without an error.
    skips: bool,
}

impl Plan {
    /// The plan for the records of a CSV file.
    pub fn new(schema: Option<&str>, table: &str, columns: &[Column]) -> Result<Self, Error> {
        Self::of(schema, table, columns, false)
    }

    /// The plan for the rows of [`Copied`]: empty values stay empty, and arrays can go.
    pub fn copy(schema: Option<&str>, table: &str, columns: &[Column]) -> Result<Self, Error> {
        Self::of(schema, table, columns, true)
    }

    fn of(
        schema: Option<&str>,
        table: &str,
        columns: &[Column],
        exact: bool,
    ) -> Result<Self, Error> {
        if columns.is_empty() {
            return Err(invalid("No column is chosen"));
        }
        let mut names = Vec::new();
        let mut kinds = Vec::new();
        for column in columns {
            let type_name = column.type_name.to_ascii_lowercase();
            // the CSV form of an array, {'a','b'}, is not what PostgreSQL reads
            if !exact && (type_name.starts_with('_') || type_name.ends_with("[]")) {
                return Err(invalid(format!(
                    "Arrays cannot be imported: {}",
                    column.name
                )));
            }
            let kind = match type_name.as_str() {
                "bytea" => Kind::Binary,
                "text" | "varchar" | "bpchar" | "char" | "name" | "citext" => Kind::Text,
                _ => Kind::Other,
            };
            names.push(quoted(&column.name)?);
            kinds.push((column.source, kind));
        }
        let schema = match schema {
            Some(schema) => format!("{}.", quoted(schema)?),
            None => String::new(),
        };
        let table = format!("{schema}{}", quoted(table)?);
        Ok(Self {
            head: format!("INSERT INTO {table} ({}) VALUES ", names.join(", ")),
            columns: kinds,
            exact,
            table,
            names,
            first: Vec::new(),
            tail: String::new(),
            skips: false,
        })
    }

    /// The table is created first, by this statement. A failure before the first commit takes
    /// the table back too.
    pub fn creating(mut self, statement: String) -> Self {
        self.first.push(statement);
        self
    }

    /// The rows of the table are removed first; a failure before the first commit keeps them.
    pub fn truncating(mut self) -> Self {
        self.first.push(format!("TRUNCATE TABLE {}", self.table));
        self
    }

    /// The query which names the columns of the primary key, for [`Plan::on_duplicate`].
    pub fn key_query(&self) -> Result<String, Error> {
        let table = literal(&Value::Text(self.table.clone()), Dialect::Postgres)
            .ok_or_else(|| invalid("A name holds a NUL"))?;
        Ok(format!(
            "SELECT a.attname FROM pg_catalog.pg_index i JOIN pg_catalog.pg_attribute a \
             ON a.attrelid = i.indrelid AND a.attnum = ANY (i.indkey) \
             WHERE i.indrelid = {table}::pg_catalog.regclass AND i.indisprimary"
        ))
    }

    /// `key` is the primary key of the table; only [`Duplicates::Update`] needs it.
    pub fn on_duplicate(mut self, duplicates: Duplicates, key: &[String]) -> Result<Self, Error> {
        match duplicates {
            Duplicates::Fail => {}
            Duplicates::Skip => {
                self.tail = " ON CONFLICT DO NOTHING".to_owned();
                self.skips = true;
            }
            Duplicates::Update => {
                if key.is_empty() {
                    return Err(invalid("The table has no primary key to update by"));
                }
                let key = key
                    .iter()
                    .map(|name| quoted(name))
                    .collect::<Result<Vec<_>, _>>()?;
                let set: Vec<_> = self
                    .names
                    .iter()
                    .filter(|name| !key.contains(name))
                    .map(|name| format!("{name} = EXCLUDED.{name}"))
                    .collect();
                let action = if set.is_empty() {
                    self.skips = true;
                    "NOTHING".to_owned()
                } else {
                    format!("UPDATE SET {}", set.join(", "))
                };
                self.tail = format!(" ON CONFLICT ({}) DO {action}", key.join(", "));
            }
        }
        Ok(self)
    }

    /// The values of a record in parentheses.
    fn row(&self, record: &Record, cells: Option<usize>) -> Result<String, String> {
        if let Some(cells) = cells
            && record.found != cells
        {
            return Err(format!("{} cells instead of {cells}", record.found));
        }
        let mut row = String::from("(");
        for (place, &(source, kind)) in self.columns.iter().enumerate() {
            let cell = record.cells.get(source).and_then(Option::as_deref);
            let value = match (cell, kind) {
                (None, _) => Value::Null,
                // the export writes NULL and empty bytes alike; NULL is the usual one
                (Some(""), Kind::Binary | Kind::Other) if !self.exact => Value::Null,
                (Some(hex), Kind::Binary) => Value::parse_hex(hex).map_err(|e| e.to_string())?,
                (Some(text), _) => Value::Text(text.to_owned()),
            };
            if place > 0 {
                row.push_str(", ");
            }
            row.push_str(
                &literal(&value, Dialect::Postgres).ok_or("A value holds a NUL character")?,
            );
        }
        row.push(')');
        Ok(row)
    }
}

/// A type of a column as `CREATE TABLE` takes it. The names are those of the metadata of
/// PostgreSQL JDBC; one which is not a plain word is quoted, so that it stays one name.
fn type_in_ddl(name: &str) -> Result<String, Error> {
    Ok(match name {
        // a copy must not create sequences of its own
        "smallserial" => "int2".to_owned(),
        "serial" => "int4".to_owned(),
        "bigserial" => "int8".to_owned(),
        name if !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') => {
            name.to_owned()
        }
        // `"schema"."type"`, as the driver writes a type outside the search path
        name if name.len() > 1
            && name.starts_with('"')
            && name.ends_with('"')
            && name[1..name.len() - 1]
                .split("\".\"")
                .all(|part| !part.contains('"')) =>
        {
            name.to_owned()
        }
        name => quoted(name)?,
    })
}

/// The statement which creates a table with columns of these names and types.
pub fn create_table(
    schema: Option<&str>,
    table: &str,
    columns: &[(String, String)],
) -> Result<String, Error> {
    if columns.is_empty() {
        return Err(invalid("No column is chosen"));
    }
    let columns = columns
        .iter()
        .map(|(name, type_name)| Ok(format!("{} {}", quoted(name)?, type_in_ddl(type_name)?)))
        .collect::<Result<Vec<_>, Error>>()?;
    let schema = match schema {
        Some(schema) => format!("{}.", quoted(schema)?),
        None => String::new(),
    };
    Ok(format!(
        "CREATE TABLE {schema}{} ({})",
        quoted(table)?,
        columns.join(", ")
    ))
}

/// How the sending of a batch ended, when not with its rows written.
enum Halt {
    Stopped(String),
    Canceled,
    Unknown(String),
}

impl From<Fault> for Halt {
    fn from(fault: Fault) -> Self {
        match fault {
            Fault::Failed(message) => Self::Stopped(message),
            Fault::Unknown(message) => Self::Unknown(message),
        }
    }
}

struct Run<'a> {
    target: &'a mut dyn Target,
    canceled: &'a dyn Fn() -> bool,
    report: Imported,
    /// Rows which the open transaction holds.
    open: u64,
    /// The first and the last line which are not committed.
    lines: Option<(u64, u64)>,
}

impl Run<'_> {
    /// Sends an `INSERT` of `rows` rows and says how many were written.
    fn insert(&mut self, sql: &str, rows: u64, skips: bool) -> Result<u64, Halt> {
        match self.target.execute(sql, self.canceled) {
            Outcome::Completed {
                updated: Some(updated),
            } if skips && updated <= rows => Ok(updated),
            Outcome::Completed { updated } if updated == Some(rows) => Ok(rows),
            Outcome::Completed { updated } => Err(Halt::Stopped(format!(
                "The database wrote {updated:?} rows instead of {rows}"
            ))),
            Outcome::Failed(failure) => Err(Halt::Stopped(failure.message)),
            Outcome::Canceled => Err(Halt::Canceled),
            Outcome::Unknown(message) => Err(Halt::Unknown(message)),
        }
    }

    fn statement(&mut self, sql: &str) -> Result<(), Halt> {
        match self.target.execute(sql, self.canceled) {
            Outcome::Completed { .. } => Ok(()),
            Outcome::Failed(failure) => Err(Halt::Stopped(failure.message)),
            Outcome::Canceled => Err(Halt::Canceled),
            Outcome::Unknown(message) => Err(Halt::Unknown(message)),
        }
    }

    fn skip(&mut self, line: u64, message: String) {
        self.report.skipped += 1;
        if self.report.errors.len() < LISTED {
            self.report.errors.push((line, message));
        }
    }

    fn commit(&mut self) -> Result<(), Halt> {
        self.target.transaction(Transaction::Commit)?;
        self.report.committed += self.open;
        self.open = 0;
        self.lines = None;
        Ok(())
    }

    fn sent(&mut self, first: u64, last: u64) {
        let start = self.lines.map_or(first, |(start, _)| start);
        self.lines = Some((start, last));
    }
}

/// Reads the records to their end and writes them into the table. `progress` gets the number of rows
/// which were sent. An error of the records themselves stops the import whatever `on_error` says.
pub fn import(
    reader: &mut dyn Records,
    plan: &Plan,
    settings: &Settings,
    target: &mut dyn Target,
    canceled: &dyn Fn() -> bool,
    progress: &mut dyn FnMut(u64),
) -> Imported {
    let mut run = Run {
        target,
        canceled,
        report: Imported {
            committed: 0,
            skipped: 0,
            errors: Vec::new(),
            end: End::Done,
        },
        open: 0,
        lines: None,
    };
    let halt = run
        .target
        .transaction(Transaction::AutoCommit(false))
        .map_err(Halt::from)
        .and_then(|()| plan.first.iter().try_for_each(|sql| run.statement(sql)))
        .and_then(|()| rows(&mut run, reader, plan, settings, progress));
    let began = run.lines;
    let (first_line, last_line) = began.unwrap_or((0, 0));
    let halt = halt.and_then(|()| run.commit()).err();
    // Auto commit comes back only after a rollback: switching it on commits
    let restored = match &halt {
        None => run.target.transaction(Transaction::AutoCommit(true)),
        Some(Halt::Unknown(_)) => Ok(()),
        Some(_) => run
            .target
            .transaction(Transaction::Rollback)
            .and_then(|()| run.target.transaction(Transaction::AutoCommit(true))),
    };
    run.report.end = match halt {
        None => End::Done,
        Some(Halt::Unknown(message)) => End::Unknown {
            first_line,
            last_line,
            message,
        },
        Some(halt) => match (halt, restored) {
            (Halt::Stopped(message), Ok(())) => End::Stopped {
                first_line,
                last_line,
                message,
            },
            (Halt::Canceled, Ok(())) => End::Canceled,
            (_, Err(Fault::Failed(message) | Fault::Unknown(message))) => End::Unknown {
                first_line,
                last_line,
                message,
            },
            (Halt::Unknown(_), Ok(())) => unreachable!("matched above"),
        },
    };
    run.report
}

fn rows(
    run: &mut Run<'_>,
    reader: &mut dyn Records,
    plan: &Plan,
    settings: &Settings,
    progress: &mut dyn FnMut(u64),
) -> Result<(), Halt> {
    let skip = settings.on_error == OnError::Skip;
    let size = if skip { 1 } else { settings.batch_rows.max(1) };
    let mut batch: Vec<String> = Vec::new();
    let (mut first, mut last) = (0, 0);
    loop {
        if (run.canceled)() {
            return Err(Halt::Canceled);
        }
        let record = reader.record().map_err(|e| Halt::Stopped(e.to_string()))?;
        let end = record.is_none();
        if let Some(record) = record {
            match plan.row(&record, settings.cells) {
                Ok(row) => {
                    if batch.is_empty() {
                        first = record.line;
                    }
                    last = record.line;
                    batch.push(row);
                }
                Err(message) if skip => run.skip(record.line, message),
                Err(message) => {
                    run.sent(record.line, record.line);
                    return Err(Halt::Stopped(message));
                }
            }
        }
        // a batch ends where a commit is due
        let due = settings
            .commit_rows
            .is_some_and(|every| run.open + batch.len() as u64 >= every);
        if !batch.is_empty() && (end || due || batch.len() >= size) {
            let rows = batch.len() as u64;
            let sql = format!("{}{}{}", plan.head, batch.join(", "), plan.tail);
            batch.clear();
            if skip {
                run.statement(&format!("SAVEPOINT {SAVEPOINT}"))?;
            }
            run.sent(first, last);
            match run.insert(&sql, rows, plan.skips) {
                Ok(written) => {
                    run.open += written;
                    run.report.skipped += rows - written;
                }
                Err(Halt::Stopped(message)) if skip => {
                    run.statement(&format!("ROLLBACK TO SAVEPOINT {SAVEPOINT}"))?;
                    run.skip(first, message);
                }
                Err(halt) => return Err(halt),
            }
            if skip {
                run.statement(&format!("RELEASE SAVEPOINT {SAVEPOINT}"))?;
            }
            progress(run.report.committed + run.open);
            if due {
                run.commit()?;
            }
        }
        if end {
            return Ok(());
        }
    }
}
