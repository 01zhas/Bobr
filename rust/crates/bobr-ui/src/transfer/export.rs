//! Export of the rows of a result: the loaded or the selected ones as they are on the screen, or
//! all of them by running the query again.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, PoisonError};

use bobr_core::{Error, ErrorCode};
use bobr_data::{LobSource, Value};
use bobr_jdbc::execution::{Event, Execution};
use bobr_jdbc::script::{Connection, next_page};
use bobr_sql::analysis::{Grammar, parse};
use bobr_sql::ast::{SetExpr, Statement};
use bobr_sql::script::Outcome;
use bobr_transfer::convert::{Conversion, Converted};
use bobr_transfer::csv::{CsvExport, ExportOptions, HeaderPosition, QuoteStrategy, bom};
use bobr_transfer::formats::{self, Kind, Property};
use bobr_transfer::{Column, Destination, Format, Options, Source, run};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{ActiveTheme as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{Context, Entity, EventEmitter, Window, div};
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::pragma::Pragma;
use super::{
    ENCODINGS, Job, Load, Progress, State, choice, encoding, keep, keep_template, load,
    load_controls, row, running_text, steps, templates,
};
use crate::grid::Grid;
use crate::i18n::tr;

/// Rows of the preview.
const PREVIEW: usize = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    Selection,
    Loaded,
    /// The statement runs again and all of its rows are written.
    Query,
}

impl Scope {
    fn key(self) -> &'static str {
        match self {
            Scope::Selection => "transfer.selection",
            Scope::Loaded => "transfer.loaded",
            Scope::Query => "transfer.query",
        }
    }
}

/// Whether running `sql` again only reads. A function which it calls may still write, so the
/// dialog shows the statement.
pub fn repeatable(sql: &str) -> bool {
    let Ok(Some(statements)) = parse(Grammar::PostgreSql, sql) else {
        return false;
    };
    let [Statement::Query(query)] = statements.as_slice() else {
        return false;
    };
    query.with.is_none()
        && matches!(
            query.body.as_ref(),
            SetExpr::Select(_) | SetExpr::SetOperation { .. }
        )
}

/// Rows which are copied from the screen.
pub struct Snapshot {
    columns: Vec<Column>,
    rows: std::vec::IntoIter<Vec<Value>>,
}

/// The visible columns of all loaded rows, or the selected part of them. The error is the key of
/// a message.
pub fn snapshot(grid: &Grid, selection_only: bool) -> Result<Snapshot, &'static str> {
    let mut columns = grid.columns.visible();
    let ids: Vec<_> = match &grid.selection {
        Some(selection) if selection_only => {
            columns.retain(|c| selection.all_columns().contains(c));
            selection.row_ids(&grid.table).collect()
        }
        _ if selection_only => return Err("transfer.no_selection"),
        _ => grid.table.order().to_vec(),
    };
    let rows: Vec<Vec<Value>> = ids
        .into_iter()
        .map(|id| {
            let row = grid.table.row(id).ok_or("console.export_partial")?;
            Ok(columns.iter().map(|&c| row[c].clone()).collect())
        })
        .collect::<Result<_, &'static str>>()?;
    Ok(Snapshot {
        columns: columns
            .iter()
            .map(|&c| Column {
                name: grid.columns.names[c].clone(),
            })
            .collect(),
        rows: rows.into_iter(),
    })
}

/// A large value of which only the beginning is here cannot be read.
fn no_lob() -> Result<usize, Error> {
    Ok(0)
}

impl LobSource for Snapshot {
    fn read(&mut self, _: u64, _: u64, _: &mut [u8]) -> Result<usize, Error> {
        no_lob()
    }
}

impl Source for Snapshot {
    fn columns(&self) -> &[Column] {
        &self.columns
    }

    fn next_rows(&mut self) -> Result<Option<Vec<Vec<Value>>>, Error> {
        let batch: Vec<_> = self.rows.by_ref().take(500).collect();
        Ok((!batch.is_empty()).then_some(batch))
    }
}

fn failed(outcome: Outcome) -> Option<Error> {
    let message = match outcome {
        Outcome::Completed { .. } => return None,
        Outcome::Failed(failure) => failure.message,
        Outcome::Canceled => tr("console.canceled"),
        Outcome::Unknown(message) => message,
    };
    Some(Error::new(ErrorCode::Database, message))
}

/// The pages of a statement which is run for the export.
pub struct Query<'a> {
    sql: String,
    columns: Vec<Column>,
    /// The columns of a JSON type.
    pub json: Vec<usize>,
    page: Option<Vec<Vec<Value>>>,
    open: Option<Execution>,
    canceled: &'a dyn Fn() -> bool,
}

impl<'a> Query<'a> {
    /// A statement which already ran up to its first page.
    pub(crate) fn resume(
        sql: String,
        columns: Vec<Column>,
        rows: Vec<Vec<Value>>,
        mut open: Option<Execution>,
        canceled: &'a dyn Fn() -> bool,
    ) -> Self {
        if let Some(open) = &mut open {
            open.read_ahead();
        }
        Self {
            sql,
            columns,
            json: Vec::new(),
            page: Some(rows),
            open,
            canceled,
        }
    }

    /// Runs the statement up to its first page.
    pub fn start(
        connection: &mut Connection<'_>,
        sql: String,
        canceled: &'a dyn Fn() -> bool,
    ) -> Result<Self, Error> {
        let mut columns = Vec::new();
        let mut json = Vec::new();
        let mut rows = Vec::new();
        let (outcome, open) = connection.execute_whole(&sql, canceled, &mut |event| match event {
            Event::Columns(found) => {
                json = (0..found.len())
                    .filter(|&i| found[i].type_name.to_ascii_lowercase().contains("json"))
                    .collect();
                columns = found.into_iter().map(|c| Column { name: c.name }).collect();
            }
            Event::Rows(page) => rows.extend(page),
            _ => {}
        });
        if let Some(error) = failed(outcome) {
            return Err(error);
        }
        let mut open = open;
        if let Some(open) = &mut open {
            open.read_ahead();
        }
        Ok(Self {
            sql,
            columns,
            json,
            page: Some(rows),
            open,
            canceled,
        })
    }

    /// Closes a result which was not read to its end.
    pub fn close(&mut self) {
        if let Some(mut open) = self.open.take() {
            open.close();
        }
    }
}

impl LobSource for Query<'_> {
    fn read(&mut self, _: u64, _: u64, _: &mut [u8]) -> Result<usize, Error> {
        no_lob()
    }
}

impl Source for Query<'_> {
    fn columns(&self) -> &[Column] {
        &self.columns
    }

    fn next_rows(&mut self) -> Result<Option<Vec<Vec<Value>>>, Error> {
        if let Some(page) = self.page.take() {
            return Ok(Some(page));
        }
        let Some(open) = self.open.take() else {
            return Ok(None);
        };
        let mut rows = Vec::new();
        let (outcome, open) = next_page(&self.sql, open, self.canceled, &mut |event| {
            if let Event::Rows(page) = event {
                rows.extend(page);
            }
        });
        self.open = open;
        match failed(outcome) {
            Some(error) => Err(error),
            None => Ok(Some(rows)),
        }
    }
}

/// The format of the file.
#[derive(Debug, Clone)]
pub enum Written {
    Csv(ExportOptions),
    /// A table of another open connection, not a file.
    Table {
        connection: u64,
        /// `table` or `schema.table`, with the names as the database has them.
        table: String,
        /// The statement which creates it first, as the dialog showed it, and the name and
        /// type of each column of the source.
        create: Option<(String, Vec<(String, String)>)>,
        load: Load,
        /// Columns of the source which get another name in the table; an empty name leaves
        /// the column out.
        renames: Vec<(String, String)>,
    },
    Other {
        kind: Kind,
        properties: BTreeMap<String, String>,
        context: formats::Context,
    },
}

impl Written {
    pub(crate) fn format(&self) -> Result<Box<dyn Format>, Error> {
        Ok(match self {
            Written::Csv(options) => Box::new(CsvExport::new(options.clone())?),
            Written::Table { .. } => {
                return Err(Error::new(
                    ErrorCode::InvalidArgument,
                    "A table is not a file",
                ));
            }
            Written::Other {
                kind,
                properties,
                context,
            } => formats::create(*kind, properties, context.clone())?,
        })
    }
}

/// One more table of the same export.
#[derive(Debug, Clone)]
pub struct Also {
    pub table: String,
    pub sql: String,
    pub path: PathBuf,
}

/// The source without the columns which are left out.
struct Without<'a> {
    inner: &'a mut dyn Source,
    /// The places of the columns which stay.
    keep: Vec<usize>,
    columns: Vec<Column>,
}

impl<'a> Without<'a> {
    fn new(inner: &'a mut dyn Source, skip: &[String]) -> Self {
        let columns = inner.columns();
        let keep: Vec<usize> = (0..columns.len())
            .filter(|&at| !skip.contains(&columns[at].name))
            .collect();
        let columns = keep.iter().map(|&at| columns[at].clone()).collect();
        Self {
            inner,
            keep,
            columns,
        }
    }
}

impl LobSource for Without<'_> {
    fn read(&mut self, id: u64, offset: u64, buffer: &mut [u8]) -> Result<usize, Error> {
        self.inner.read(id, offset, buffer)
    }
}

impl Source for Without<'_> {
    fn columns(&self) -> &[Column] {
        &self.columns
    }

    fn next_rows(&mut self) -> Result<Option<Vec<Vec<Value>>>, Error> {
        let Some(mut rows) = self.inner.next_rows()? else {
            return Ok(None);
        };
        for row in &mut rows {
            // the places only grow, so each value moves to where it is not needed any more
            for (to, &from) in self.keep.iter().enumerate() {
                row.swap(to, from);
            }
            row.truncate(self.keep.len());
        }
        Ok(Some(rows))
    }
}

/// What the dialog asks for.
#[derive(Debug, Clone)]
pub struct ExportJob {
    pub scope: Scope,
    pub path: PathBuf,
    pub format: Written,
    pub files: Options,
    /// The text goes to the clipboard instead of a file.
    pub clipboard: bool,
    pub reveal: bool,
    /// Run once for each written file, which `${file}` stands for. No shell reads it.
    pub command: String,
    /// The form of dates and numbers, and where large values go.
    pub conversion: Conversion,
    /// Tables which are written after the statement, each to its own file.
    pub also: Vec<Also>,
    /// Columns which are not written, by name.
    pub skip: Vec<String>,
    /// The first written file is opened by the program of the system.
    pub open: bool,
}

/// A name of the database as SQL reads it.
fn quoted(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

/// Starts `command` for `file` and leaves it running.
fn start_command(command: &str, file: &Path) -> Result<(), String> {
    let file = file.to_string_lossy();
    // the words are split before the file is put in, so a space in its path stays in one
    let mut words = command
        .split_whitespace()
        .map(|word| word.replace("${file}", &file));
    let Some(program) = words.next() else {
        return Ok(());
    };
    let mut child = std::process::Command::new(&program)
        .args(words)
        .spawn()
        .map_err(|error| format!("{program}: {error}"))?;
    // collects the process when it ends
    std::thread::spawn(move || child.wait());
    Ok(())
}

/// Writes the rows of `source` and says what was written, or why nothing was.
pub fn write(job: &ExportJob, source: &mut dyn Source, progress: &Progress) -> String {
    let canceled = || progress.cancel.load(Ordering::Relaxed);
    written_by(job, source, progress, &canceled).unwrap_or_else(|why| why)
}

/// [`write`] which tells a failure from a report.
pub fn written_by(
    job: &ExportJob,
    source: &mut dyn Source,
    progress: &Progress,
    canceled: &dyn Fn() -> bool,
) -> Result<String, String> {
    let mut without = Without::new(source, &job.skip);
    let mut written = job.format.clone();
    // the places of the JSON columns are those of the columns which stay
    if let Written::Other { context, .. } = &mut written {
        context.json_columns = without
            .keep
            .iter()
            .enumerate()
            .filter(|(_, from)| context.json_columns.contains(from))
            .map(|(to, _)| to)
            .collect();
    }
    let source: &mut dyn Source = &mut without;
    let mut format = written.format().map_err(|error| error.to_string())?;
    let stem = job.path.file_stem().unwrap_or_default().to_string_lossy();
    let folder = job.path.with_file_name(format!("{stem}_files"));
    let mut converted = Converted::new(source, &job.conversion, folder, job.files.replace)
        .map_err(|error| error.to_string())?;
    let source = &mut converted;
    if job.clipboard {
        let mut out = Vec::new();
        let written = run(
            source,
            format.as_mut(),
            Destination::Stream(&mut out),
            &job.files,
            canceled,
            &mut |rows| progress.rows.store(rows, Ordering::Relaxed),
        );
        return match written {
            Ok(report) => {
                let mut kept = progress
                    .clipboard
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner);
                *kept = Some(String::from_utf8_lossy(&out).into_owned());
                Ok(format!("{} {}.", tr("transfer.copied"), report.rows))
            }
            Err(failed) if failed.canceled => Err(tr("transfer.export_canceled")),
            Err(failed) => Err(failed.error.to_string()),
        };
    }
    let written = run(
        source,
        format.as_mut(),
        Destination::File(job.path.clone()),
        &job.files,
        canceled,
        &mut |rows| progress.rows.store(rows, Ordering::Relaxed),
    );
    match written {
        Ok(report) => {
            let files: Vec<_> = report
                .files
                .iter()
                .map(|file| file.display().to_string())
                .collect();
            let mut said = format!(
                "{} {}. {} {}",
                tr("transfer.written"),
                report.rows,
                tr("console.exported"),
                files.join(", ")
            );
            for file in &report.files {
                if let Err(error) = start_command(&job.command, file) {
                    said = format!("{said}\n{error}");
                }
            }
            if job.open {
                let mut kept = progress.open.lock().unwrap_or_else(PoisonError::into_inner);
                *kept = report.files.first().cloned();
            }
            if job.reveal {
                let mut kept = progress
                    .reveal
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner);
                *kept = report.files.first().cloned();
            }
            Ok(said)
        }
        Err(failed) if failed.canceled => Err(tr("transfer.export_canceled")),
        Err(failed) => Err(format!("{}: {}", job.path.display(), failed.error)),
    }
}

/// The variables of CE in the name of the file: `${table}`, `${timestamp}` and so on. Only the
/// name is expanded, not the folders.
fn expand(
    path: &Path,
    schema: Option<&str>,
    table: &str,
    variables: &[(&str, String)],
    now: &jiff::ZonedDateTime,
) -> PathBuf {
    let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
        return path.to_owned();
    };
    let mut name = name.to_owned();
    for (variable, pattern) in [
        ("timestamp", "%Y%m%d%H%M"),
        ("date", "%Y%m%d"),
        ("year", "%Y"),
        ("month", "%m"),
        ("day", "%d"),
        ("hour", "%H"),
        ("minute", "%M"),
    ] {
        let value = now.strftime(pattern).to_string();
        name = name.replace(&format!("${{{variable}}}"), &value);
    }
    // names of the database must not name other folders
    let safe = |value: &str| value.replace(['/', '\\'], "_");
    name = name.replace("${table}", &safe(table));
    name = name.replace("${schema}", &safe(schema.unwrap_or_default()));
    for (variable, value) in variables {
        name = name.replace(&format!("${{{variable}}}"), &safe(value));
    }
    path.with_file_name(name)
}

/// `from=to, from=` as the pairs of [`Written::Table::renames`].
fn renames(text: &str) -> Result<Vec<(String, String)>, String> {
    text.split(',')
        .map(str::trim)
        .filter(|pair| !pair.is_empty())
        .map(|pair| {
            let (from, to) = pair
                .split_once('=')
                .ok_or_else(|| tr("transfer.bad_rename"))?;
            Ok((from.trim().to_owned(), to.trim().to_owned()))
        })
        .collect()
}

/// The settings of CSV and TSV, by the ids of CE. An empty delimiter is that of the format.
const CSV: [Property; 5] = [
    Property {
        id: "delimiter",
        default: "",
        values: &[],
    },
    Property {
        id: "quoteChar",
        default: "\"",
        values: &[],
    },
    Property {
        id: "quoteStrategy",
        default: "disabled",
        values: &[
            "disabled",
            "all",
            "strings",
            "allButNumbers",
            "allIncludingNulls",
        ],
    },
    Property {
        id: "windowsLineFeed",
        default: "false",
        values: &["true", "false"],
    },
    Property {
        id: "escapeFormulas",
        default: "true",
        values: &["true", "false"],
    },
];

/// All settings of all formats, those of CSV first.
/// The form of dates and numbers in every format of files. Empty ones change nothing.
const CONVERSION: [Property; 4] = [
    Property {
        id: "formatDate",
        default: "",
        values: &[],
    },
    Property {
        id: "formatTime",
        default: "",
        values: &[],
    },
    Property {
        id: "formatTimestamp",
        default: "",
        values: &[],
    },
    Property {
        id: "decimalSeparator",
        default: "",
        values: &[],
    },
];

fn all_properties() -> impl Iterator<Item = &'static Property> {
    CONVERSION
        .iter()
        .chain(CSV.iter())
        .chain(Kind::ALL.iter().flat_map(|kind| kind.properties()))
}

/// `table` or `schema.table` as the two names.
pub fn split_name(table: &str) -> (Option<&str>, &str) {
    match table.split_once('.') {
        Some((schema, name)) => (Some(schema), name),
        None => (None, table),
    }
}

/// The formats of the dialog: CSV, TSV and those of [`Kind`].
fn format_name(at: usize) -> &'static str {
    match at {
        // never kept: the connections of the next run are others
        TABLE => "",
        0 => "CSV",
        1 => "TSV",
        at => match Kind::ALL[at - 2] {
            Kind::Sql => "SQL",
            Kind::Json => "JSON",
            Kind::Xml => "XML",
            Kind::Html => "HTML",
            Kind::Markdown => "Markdown",
            Kind::Txt => "TXT",
            Kind::DbUnit => "DbUnit",
            Kind::SourceCode => "PHP",
            Kind::Xlsx => "XLSX",
        },
    }
}

const FORMATS: usize = Kind::ALL.len() + 2;
/// The place of the table of another connection, after the formats of files.
const TABLE: usize = FORMATS;

fn kind_of(at: usize) -> Option<Kind> {
    at.checked_sub(2).and_then(|at| Kind::ALL.get(at)).copied()
}

fn extension(at: usize) -> &'static str {
    match kind_of(at) {
        Some(kind) => kind.extension(),
        None if at == 1 => "tsv",
        None => "csv",
    }
}

/// An export which can be started again: the statement and the settings of the dialog.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Kept {
    pub sql: String,
    pub schema: Option<String>,
    /// The name of the table, or of a result.
    pub name: String,
    /// The path of the file, with its variables.
    pub path: String,
    /// Other tables of the schema, separated by commas.
    #[serde(default)]
    pub also: String,
    #[serde(default)]
    pub overwrite: bool,
    /// Columns which are not written, by name.
    #[serde(default)]
    pub skip: Vec<String>,
    pub settings: serde_json::Value,
}

/// Keeps an export as a task with the name.
pub type Saver = Arc<dyn Fn(&str, Kept) -> Result<(), String>>;

fn format_of(settings: &serde_json::Value) -> usize {
    (0..FORMATS)
        .find(|&at| settings["format"] == format_name(at))
        .unwrap_or(0)
}

/// The extension of the file of the format which the settings name.
pub fn extension_of(settings: &serde_json::Value) -> &'static str {
    extension(format_of(settings))
}

fn text_of<'a>(settings: &'a serde_json::Value, name: &str) -> &'a str {
    settings[name].as_str().unwrap_or_default()
}

fn options_of(settings: &serde_json::Value) -> ExportOptions {
    let mut options = ExportOptions {
        encoding: encoding(text_of(settings, "encoding")),
        null_string: text_of(settings, "null").to_owned(),
        ..ExportOptions::default()
    };
    if format_of(settings) == 1 {
        options.delimiter = "\t".to_owned();
    }
    let value = |id: &str| settings["properties"][id].as_str();
    if let Some(delimiter) = value("delimiter").filter(|d| !d.is_empty()) {
        options.delimiter = delimiter.replace("\\t", "\t");
    }
    if let Some(quote) = value("quoteChar") {
        options.quote = quote.to_owned();
    }
    options.quote_strategy = match value("quoteStrategy") {
        Some("all") => QuoteStrategy::All,
        Some("strings") => QuoteStrategy::Strings,
        Some("allButNumbers") => QuoteStrategy::AllButNumbers,
        Some("allIncludingNulls") => QuoteStrategy::AllIncludingNulls,
        _ => QuoteStrategy::Disabled,
    };
    if value("windowsLineFeed") == Some("true") {
        options.row_delimiter = "\r\n".to_owned();
    }
    options.escape_formulas = value("escapeFormulas") != Some("false");
    if settings["header"] == false {
        options.header = HeaderPosition::None;
    }
    options
}

fn format_with(settings: &serde_json::Value, schema: Option<&str>, name: &str) -> Written {
    let Some(kind) = kind_of(format_of(settings)) else {
        return Written::Csv(options_of(settings));
    };
    let properties = kind
        .properties()
        .iter()
        .filter_map(|property| {
            let value = settings["properties"][property.id].as_str()?;
            Some((property.id.to_owned(), value.to_owned()))
        })
        .collect();
    Written::Other {
        kind,
        properties,
        context: formats::Context {
            schema: schema.map(str::to_owned),
            table: name.to_owned(),
            json_columns: Vec::new(),
            encoding: encoding(text_of(settings, "encoding")),
        },
    }
}

/// The export into files, or into the clipboard, which the settings ask for. `connection` has
/// the variables of the name of the file.
pub fn job_of(
    kept: &Kept,
    scope: Scope,
    clipboard: bool,
    connection: &[(&str, String)],
) -> Result<ExportJob, String> {
    let settings = &kept.settings;
    let binary = kind_of(format_of(settings)).is_some_and(Kind::binary);
    let clipboard = clipboard && !binary;
    let mut written = format_with(settings, kept.schema.as_deref(), &kept.name);
    if clipboard {
        match &mut written {
            Written::Csv(options) => options.encoding = bobr_transfer::csv::UTF_8,
            Written::Other { context, .. } => context.encoding = bobr_transfer::csv::UTF_8,
            Written::Table { .. } => {}
        }
    }
    written.format().map_err(|error| error.to_string())?;
    let property = |id: &str| {
        let value = settings["properties"][id].as_str();
        value.unwrap_or_default().to_owned()
    };
    let conversion = Conversion {
        date: property("formatDate"),
        time: property("formatTime"),
        timestamp: property("formatTimestamp"),
        decimal_separator: property("decimalSeparator"),
        large_to_files: settings["large_to_files"] == true && !clipboard,
    };
    // a wrong pattern is told before anything runs
    let mut none = Snapshot {
        columns: Vec::new(),
        rows: Vec::new().into_iter(),
    };
    Converted::new(&mut none, &conversion, PathBuf::new(), false)
        .map_err(|error| error.to_string())?;
    let split = text_of(settings, "split_mb").trim();
    let split_bytes = match split.parse::<u64>() {
        // a workbook is written at its end, so its size cannot be watched
        _ if binary || clipboard => None,
        Ok(megabytes) if megabytes > 0 => Some(megabytes.saturating_mul(1 << 20)),
        _ if split.is_empty() => None,
        _ => return Err(tr("transfer.bad_number")),
    };
    let files = Options {
        split_bytes,
        zip: settings["zip"] == true && !clipboard,
        prefix: if settings["bom"] == true && !binary && !clipboard {
            bom(encoding(text_of(settings, "encoding"))).to_vec()
        } else {
            Vec::new()
        },
        replace: kept.overwrite,
    };
    let path = PathBuf::from(&kept.path);
    let now = jiff::ZonedDateTime::now();
    let variables = |index: usize| {
        let mut variables = connection.to_vec();
        variables.push(("index", index.to_string()));
        variables
    };
    let also: Vec<&str> = kept
        .also
        .split(',')
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .collect();
    let also = match &kept.schema {
        _ if also.is_empty() => Vec::new(),
        // each table is read by a statement of its own, so the first one is read so too
        Some(schema) if scope == Scope::Query && !clipboard && kept.path.contains("${table}") => {
            also.iter()
                .zip(2..)
                .map(|(&table, index)| Also {
                    table: table.to_owned(),
                    sql: format!("SELECT * FROM {}.{}", quoted(schema), quoted(table)),
                    path: expand(&path, Some(schema), table, &variables(index), &now),
                })
                .collect()
        }
        _ => return Err(tr("transfer.also_needs")),
    };
    Ok(ExportJob {
        scope,
        path: expand(
            &path,
            kept.schema.as_deref(),
            &kept.name,
            &variables(1),
            &now,
        ),
        format: written,
        files,
        clipboard,
        reveal: settings["reveal"] == true && !clipboard,
        command: text_of(settings, "command").trim().to_owned(),
        conversion,
        also,
        skip: kept.skip.clone(),
        open: false,
    })
}

const STEPS: usize = 3;

#[derive(Debug, Clone)]
pub struct ExportRequested(pub ExportJob);

pub struct ExportForm {
    root: PathBuf,
    /// The rows of the screen, when the export comes from a result.
    grid: Option<Entity<crate::grid::GridView>>,
    /// The statement which can run again.
    sql: Option<String>,
    scopes: Vec<Scope>,
    scope: Scope,
    /// The result has rows which are not loaded.
    more: bool,
    /// The place of the format in the list of [`format_name`].
    format: usize,
    /// The other open connections, which can get the rows.
    targets: Vec<(u64, String)>,
    target: usize,
    table: Entity<InputState>,
    /// Name and type of each column of the source.
    types: Vec<(String, String)>,
    create: bool,
    renames: Entity<InputState>,
    /// Other tables of the schema which are exported in the same run, by name.
    also: Entity<InputState>,
    /// Columns which are not written, by name.
    skip: std::collections::BTreeSet<String>,
    /// The export of "Open with".
    open_after: bool,
    /// `datasource`, `catalog` and `project` of the connection, for the name of the file.
    connection: Vec<(&'static str, String)>,
    load: Load,
    step: usize,
    /// The schema and name of the exported table, for the formats which write them.
    schema: Option<String>,
    name: String,
    /// The chosen values of the settings which are switches or lists.
    values: BTreeMap<String, String>,
    /// The inputs of the free settings, by the id of the setting.
    inputs: BTreeMap<&'static str, Entity<InputState>>,
    template: Entity<InputState>,
    /// The name under which the export is saved as a task, and what saves it.
    task: Entity<InputState>,
    saver: Option<Saver>,
    message: Option<String>,
    header: bool,
    bom: bool,
    zip: bool,
    clipboard: bool,
    reveal: bool,
    large_to_files: bool,
    command: Entity<InputState>,
    overwrite: bool,
    encoding: usize,
    path: Entity<InputState>,
    null: Entity<InputState>,
    split: Entity<InputState>,
    pending: Option<Pending>,
    state: State,
}

impl EventEmitter<ExportRequested> for ExportForm {}

/// A choice of a menu which needs the window to change inputs; it is made at the next drawing.
enum Pending {
    Format(usize),
    Template(String),
}

impl Job for ExportForm {
    fn state(&mut self) -> &mut State {
        &mut self.state
    }
}

/// Where the rows of an export come from.
pub struct ExportFrom {
    pub grid: Option<Entity<crate::grid::GridView>>,
    pub sql: Option<String>,
    pub more: bool,
    pub schema: Option<String>,
    /// The name of the table, or of a result; also the suggested name of the file.
    pub name: String,
    /// Generation and name of the other open connections.
    pub targets: Vec<(u64, String)>,
    /// Name and type of each column, when they are known.
    pub columns: Vec<(String, String)>,
}

impl ExportForm {
    pub fn new(root: &Path, from: ExportFrom, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let kept = load(root, "export");
        let selected = from.grid.as_ref().is_some_and(|grid| {
            let grid = &grid.read(cx).state.read(cx).delegate().grid;
            // one cell is where the cursor is, not a choice of rows
            grid.selection.as_ref().is_some_and(|s| {
                s.all_columns().len() > 1 || s.row_ids(&grid.table).nth(1).is_some()
            })
        });
        let mut scopes = Vec::new();
        if from.grid.is_some() {
            scopes.extend([Scope::Loaded, Scope::Selection]);
        }
        if from.sql.is_some() {
            scopes.push(Scope::Query);
        }
        let scope = match scopes.first() {
            _ if selected => Scope::Selection,
            Some(&first) => first,
            None => Scope::Loaded,
        };
        let format = (0..FORMATS)
            .find(|&at| kept["format"] == format_name(at))
            .unwrap_or(0);
        let folder = std::env::home_dir().unwrap_or_default();
        // the default of CE
        let suggested = folder.join(format!("${{table}}_${{timestamp}}.{}", extension(format)));
        let mut input =
            |value: String| cx.new(|cx| InputState::new(window, cx).default_value(value));
        let path = input(suggested.to_string_lossy().into_owned());
        let null = input(String::new());
        let split = input(String::new());
        let template = input(String::new());
        let task = cx.new(|cx| InputState::new(window, cx).placeholder(tr("tasks.name")));
        let mut input =
            |value: String| cx.new(|cx| InputState::new(window, cx).default_value(value));
        let command = input(kept["command"].as_str().unwrap_or_default().to_owned());
        let into = match &from.schema {
            Some(schema) => format!("{schema}.{}", from.name),
            None => String::new(),
        };
        let table = input(into);
        let renames = input(String::new());
        let also = input(String::new());
        let mut inputs = BTreeMap::new();
        for property in all_properties() {
            if property.values.is_empty() {
                inputs
                    .entry(property.id)
                    .or_insert_with(|| input(property.default.to_owned()));
            }
        }
        let mut form = Self {
            root: root.to_owned(),
            grid: from.grid,
            sql: from.sql,
            scopes,
            scope,
            more: from.more,
            format,
            targets: from.targets,
            target: 0,
            table,
            types: from.columns,
            create: false,
            renames,
            also,
            skip: Default::default(),
            open_after: false,
            connection: Vec::new(),
            load: Load::default(),
            step: 0,
            schema: from.schema,
            name: from.name,
            values: BTreeMap::new(),
            inputs,
            template,
            task,
            saver: None,
            message: None,
            header: true,
            bom: false,
            zip: false,
            clipboard: false,
            reveal: false,
            large_to_files: false,
            command,
            overwrite: false,
            encoding: 0,
            path,
            null,
            split,
            pending: None,
            state: State::Editing,
        };
        form.apply(&kept, window, cx);
        form
    }

    /// Takes the settings of the last run or of a template. The file keeps its folder and name.
    fn apply(&mut self, kept: &serde_json::Value, window: &mut Window, cx: &mut Context<Self>) {
        let flag = |name: &str, default| kept[name].as_bool().unwrap_or(default);
        if let Some(format) = (0..FORMATS).find(|&at| kept["format"] == format_name(at)) {
            self.set_format(format, window, cx);
        }
        self.header = flag("header", true);
        self.bom = flag("bom", false);
        self.zip = flag("zip", false);
        self.reveal = flag("reveal", false);
        self.large_to_files = flag("large_to_files", false);
        let name = kept["encoding"].as_str().unwrap_or_default();
        self.encoding = ENCODINGS.iter().position(|e| *e == name).unwrap_or(0);
        for (input, value) in [(&self.null, "null"), (&self.split, "split_mb")] {
            let value = kept[value].as_str().unwrap_or_default().to_owned();
            input.update(cx, |input, cx| input.set_value(value, window, cx));
        }
        let command = kept["command"].as_str().unwrap_or_default().to_owned();
        self.command
            .update(cx, |input, cx| input.set_value(command, window, cx));
        self.values.clear();
        for property in all_properties() {
            let value = kept["properties"][property.id].as_str();
            match self.inputs.get(property.id) {
                Some(input) => {
                    let value = value.unwrap_or(property.default).to_owned();
                    input.update(cx, |input, cx| input.set_value(value, window, cx));
                }
                None => {
                    if let Some(value) = value {
                        self.values.insert(property.id.to_owned(), value.to_owned());
                    }
                }
            }
        }
        cx.notify();
    }

    /// Fills the dialog as `@export` of a script asks. Nothing is written before the user
    /// starts the export.
    pub fn apply_pragma(&mut self, pragma: &Pragma, window: &mut Window, cx: &mut Context<Self>) {
        self.apply(&pragma.settings, window, cx);
        let home = std::env::home_dir().unwrap_or_default();
        let folder = pragma.folder.as_deref().map_or(home, PathBuf::from);
        let pattern = pragma.pattern.as_deref().unwrap_or("${table}_${timestamp}");
        let path = folder.join(format!("{pattern}.{}", extension(self.format)));
        self.set_path(&path.to_string_lossy(), window, cx);
        self.clipboard = pragma.clipboard;
    }

    /// The settings which a later export can start with.
    fn settings(&self, cx: &gpui_kit::App) -> serde_json::Value {
        let mut properties: serde_json::Map<String, serde_json::Value> = self
            .values
            .iter()
            .map(|(id, value)| (id.clone(), value.clone().into()))
            .collect();
        for (id, input) in &self.inputs {
            properties.insert((*id).to_owned(), input.read(cx).value().to_string().into());
        }
        json!({
            "format": format_name(self.format),
            "header": self.header,
            "bom": self.bom,
            "zip": self.zip,
            "reveal": self.reveal,
            "large_to_files": self.large_to_files,
            "command": self.command.read(cx).value().trim(),
            "null": self.null.read(cx).value().to_string(),
            "split_mb": self.split.read(cx).value().trim(),
            "encoding": ENCODINGS[self.encoding],
            "properties": properties,
        })
    }

    /// Chooses the format; a suggested extension of the file follows it.
    pub fn set_format(&mut self, format: usize, window: &mut Window, cx: &mut Context<Self>) {
        let old = format!(".{}", extension(self.format));
        let path = self.path.read(cx).value().to_string();
        if format == TABLE || self.format == TABLE {
            self.step = 0;
        } else if let Some(stem) = path.strip_suffix(&old) {
            let path = format!("{stem}.{}", extension(format));
            self.set_path(&path, window, cx);
        }
        self.format = format;
        cx.notify();
    }

    /// Chooses a format by its name in the list, such as `JSON`.
    pub fn choose_format(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(format) = (0..FORMATS).find(|&at| format_name(at) == name) {
            self.set_format(format, window, cx);
        }
    }

    /// Exports into a temporary file of the format and opens it with the program which the
    /// system has for such files ("Open with" of CE).
    pub fn open_with(&mut self, format: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.apply(&json!({"format": format}), window, cx);
        // a folder of its own for each time, so that no file of another run is replaced
        let now = jiff::Timestamp::now().as_nanosecond();
        let folder = std::env::temp_dir().join(format!("bobr-open-{}-{now}", std::process::id()));
        if let Err(error) = std::fs::create_dir_all(&folder) {
            return self.finished(error.to_string(), cx);
        }
        let name = format!("{}.{}", self.name, extension(self.format)).replace(['/', '\\'], "_");
        self.set_path(&folder.join(name).to_string_lossy(), window, cx);
        self.open_after = true;
        self.start(cx);
    }

    /// The names of the columns, when they are known before the export.
    fn column_names(&self, cx: &gpui_kit::App) -> Vec<String> {
        match &self.grid {
            _ if !self.types.is_empty() => self.types.iter().map(|(n, _)| n.clone()).collect(),
            Some(grid) => {
                let columns = &grid.read(cx).state.read(cx).delegate().grid.columns;
                let visible = columns.visible().into_iter();
                visible.map(|c| columns.names[c].clone()).collect()
            }
            None => Vec::new(),
        }
    }

    /// Leaves the column out of the file, or takes it back.
    pub fn set_column(&mut self, name: &str, written: bool, cx: &mut Context<Self>) {
        if written {
            self.skip.remove(name);
        } else {
            self.skip.insert(name.to_owned());
        }
        cx.notify();
    }

    /// Keeps the current settings under the typed name.
    pub fn save_template(&mut self, name: &str, cx: &mut Context<Self>) {
        let name = name.trim();
        if !name.is_empty() {
            keep_template(&self.root, "export", name, self.settings(cx));
            cx.notify();
        }
    }

    pub fn apply_template(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let found = templates(&self.root, "export");
        if let Some((_, settings)) = found.iter().find(|(n, _)| n == name) {
            self.apply(settings, window, cx);
        }
    }

    pub fn set_scope(&mut self, scope: Scope, cx: &mut Context<Self>) {
        if self.scopes.contains(&scope) {
            self.scope = scope;
            cx.notify();
        }
    }

    pub fn scope(&self) -> Scope {
        self.scope
    }

    pub fn set_path(&mut self, path: &str, window: &mut Window, cx: &mut Context<Self>) {
        let path = path.to_owned();
        self.path
            .update(cx, |input, cx| input.set_value(path, window, cx));
    }

    /// The report, when the run has ended.
    pub fn report(&self) -> Option<&str> {
        match &self.state {
            State::Done(report) => Some(report),
            _ => None,
        }
    }

    fn written(&self, cx: &gpui_kit::App) -> Written {
        format_with(&self.settings(cx), self.schema.as_deref(), &self.name)
    }

    fn binary(&self) -> bool {
        kind_of(self.format).is_some_and(Kind::binary)
    }

    /// Chooses a table of the connection with the name to get the rows.
    pub fn choose_table(
        &mut self,
        connection: &str,
        table: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(at) = self.targets.iter().position(|(_, name)| name == connection) else {
            return;
        };
        self.target = at;
        self.set_format(TABLE, window, cx);
        let table = table.to_owned();
        self.table
            .update(cx, |input, cx| input.set_value(table, window, cx));
    }

    pub fn set_load(&mut self, load: Load, cx: &mut Context<Self>) {
        self.load = load;
        cx.notify();
    }

    /// Names of columns in the table, as `from=to, from=`.
    pub fn set_renames(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let text = text.to_owned();
        self.renames
            .update(cx, |input, cx| input.set_value(text, window, cx));
    }

    /// Whether the table is to be created: the confirmation of the statement below it.
    pub fn set_create(&mut self, create: bool, cx: &mut Context<Self>) {
        self.create = create;
        cx.notify();
    }

    /// The typed table and the statement which creates it, with the columns of the rows which
    /// the copy takes.
    fn creation(&self, cx: &gpui_kit::App) -> Result<(String, Vec<(String, String)>), String> {
        let table = self.table.read(cx).value().trim().to_owned();
        let taken = match (&self.grid, self.scope) {
            (Some(grid), Scope::Loaded | Scope::Selection) => {
                let grid = &grid.read(cx).state.read(cx).delegate().grid;
                let rows = snapshot(grid, self.scope == Scope::Selection).map_err(tr)?;
                let taken = rows.columns.iter();
                taken
                    .filter_map(|c| self.types.iter().find(|(name, _)| *name == c.name))
                    .cloned()
                    .collect()
            }
            _ => self.types.clone(),
        };
        let renamed = renames(&self.renames.read(cx).value())?;
        let taken: Vec<(String, String)> = taken;
        let named: Vec<_> = taken
            .iter()
            .filter_map(|(column, type_name)| {
                let name = renamed.iter().find(|(from, _)| from == column);
                let name = name.map_or(column, |(_, to)| to);
                (!name.is_empty()).then(|| (name.clone(), type_name.clone()))
            })
            .collect();
        let (schema, name) = split_name(&table);
        let statement = bobr_transfer::database::create_table(schema, name, &named)
            .map_err(|error| error.to_string())?;
        Ok((statement, taken))
    }

    /// Sets a setting of the format by its id.
    pub fn set_property(
        &mut self,
        id: &str,
        value: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let value = value.to_owned();
        match self.inputs.get(id) {
            Some(input) => input.update(cx, |input, cx| input.set_value(value, window, cx)),
            None => _ = self.values.insert(id.to_owned(), value),
        }
        cx.notify();
    }

    /// What `${datasource}`, `${catalog}` and `${project}` of the file name stand for.
    pub fn set_connection(&mut self, datasource: &str, catalog: &str, project: &str) {
        self.connection = vec![
            ("datasource", datasource.to_owned()),
            ("catalog", catalog.to_owned()),
            ("project", project.to_owned()),
        ];
    }

    /// Other tables of the schema, separated by commas.
    pub fn set_also(&mut self, tables: &str, window: &mut Window, cx: &mut Context<Self>) {
        let tables = tables.to_owned();
        self.also
            .update(cx, |input, cx| input.set_value(tables, window, cx));
    }

    /// Binary values and long texts go to files beside the result.
    pub fn set_large_to_files(&mut self, on: bool, cx: &mut Context<Self>) {
        self.large_to_files = on;
        cx.notify();
    }

    /// The text goes to the clipboard instead of a file.
    pub fn set_clipboard(&mut self, clipboard: bool, cx: &mut Context<Self>) {
        self.clipboard = clipboard;
        cx.notify();
    }

    /// Checks the settings and asks the window to run them.
    pub fn start(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.state, State::Editing) {
            return;
        }
        if self.format == TABLE {
            let table = self.table.read(cx).value().trim().to_owned();
            let Some(&(connection, _)) = self.targets.get(self.target) else {
                return;
            };
            if table.is_empty() {
                return self.finished(tr("transfer.no_table"), cx);
            }
            let create = match self.create.then(|| self.creation(cx)).transpose() {
                Ok(create) => create,
                Err(message) => return self.finished(message, cx),
            };
            let renames = match renames(&self.renames.read(cx).value()) {
                Ok(renames) => renames,
                Err(message) => return self.finished(message, cx),
            };
            cx.emit(ExportRequested(ExportJob {
                scope: self.scope,
                path: PathBuf::new(),
                format: Written::Table {
                    connection,
                    table,
                    create,
                    load: self.load,
                    renames,
                },
                files: Options::default(),
                clipboard: false,
                reveal: false,
                command: String::new(),
                conversion: Conversion::default(),
                also: Vec::new(),
                skip: Vec::new(),
                open: false,
            }));
            return;
        }
        let kept = self.kept(self.sql.clone().unwrap_or_default(), cx);
        match job_of(&kept, self.scope, self.clipboard, &self.connection) {
            Ok(mut job) => {
                // "Open with" is not the choice of the user for the next export
                job.open = self.open_after;
                if !self.open_after {
                    keep(&self.root, "export", kept.settings);
                }
                cx.emit(ExportRequested(job));
            }
            Err(message) => self.finished(message, cx),
        }
    }

    fn kept(&self, sql: String, cx: &gpui_kit::App) -> Kept {
        Kept {
            sql,
            schema: self.schema.clone(),
            name: self.name.clone(),
            path: self.path.read(cx).value().to_string(),
            also: self.also.read(cx).value().to_string(),
            overwrite: self.overwrite,
            skip: self.skip.iter().cloned().collect(),
            settings: self.settings(cx),
        }
    }

    pub fn set_saver(&mut self, saver: Saver, cx: &mut Context<Self>) {
        self.saver = Some(saver);
        cx.notify();
    }

    /// Whether the export reads a statement again into files, which a task can repeat.
    fn can_be_task(&self) -> bool {
        self.saver.is_some()
            && self.sql.as_deref().is_some_and(repeatable)
            && self.format != TABLE
            && !(self.clipboard && !self.binary())
    }

    /// Keeps the export of all rows of the statement as a task with the name.
    pub fn save_task(&mut self, name: &str, cx: &mut Context<Self>) {
        let (Some(saver), Some(sql)) = (self.saver.clone(), self.sql.clone()) else {
            return;
        };
        if !self.can_be_task() {
            return;
        }
        let kept = self.kept(sql, cx);
        // wrong settings are told now, not when the task runs
        let saved = job_of(&kept, Scope::Query, false, &self.connection)
            .and_then(|_| saver(name.trim(), kept));
        self.message = Some(saved.err().unwrap_or_else(|| tr("tasks.saved")));
        cx.notify();
    }

    /// The first lines of the file, of the rows which are loaded.
    fn preview(&self, cx: &gpui_kit::App) -> Option<String> {
        if self.format == TABLE {
            return None;
        }
        let grid = self.grid.as_ref()?;
        let grid = &grid.read(cx).state.read(cx).delegate().grid;
        let mut rows = snapshot(grid, self.scope == Scope::Selection).ok()?;
        rows.rows = rows.rows.take(PREVIEW).collect::<Vec<_>>().into_iter();
        if self.binary() {
            return None;
        }
        // the preview is shown as UTF-8 whatever the file will be
        let mut written = self.written(cx);
        match &mut written {
            Written::Csv(options) => options.encoding = bobr_transfer::csv::UTF_8,
            Written::Other { context, .. } => context.encoding = bobr_transfer::csv::UTF_8,
            Written::Table { .. } => return None,
        }
        let mut format = written.format().ok()?;
        let skip: Vec<String> = self.skip.iter().cloned().collect();
        let mut rows = Without::new(&mut rows, &skip);
        let mut out = Vec::new();
        let options = Options::default();
        run(
            &mut rows,
            format.as_mut(),
            Destination::Stream(&mut out),
            &options,
            &|| false,
            &mut |_| {},
        )
        .ok()?;
        Some(String::from_utf8_lossy(&out).into_owned())
    }
}

impl Render for ExportForm {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        match self.pending.take() {
            Some(Pending::Format(at)) => self.set_format(at, window, cx),
            Some(Pending::Template(name)) => self.apply_template(&name, window, cx),
            None => {}
        }
        let close = Button::new("close")
            .label(tr("transfer.close"))
            .on_click(|_, window, cx| window.close_dialog(cx));
        let buttons = h_flex().gap_2().justify_end();
        let form = v_flex().gap_2();
        match &self.state {
            State::Done(report) => return form.child(report.clone()).child(buttons.child(close)),
            State::Running(progress) => {
                let cancel = progress.cancel.clone();
                return form.child(running_text(progress)).child(
                    buttons.child(
                        Button::new("stop")
                            .label(tr("button.cancel"))
                            .on_click(move |_, _, _| cancel.store(true, Ordering::Relaxed)),
                    ),
                );
            }
            State::Editing => {}
        }
        // made before `flag`, which keeps `cx` borrowed
        let csv = match kind_of(self.format) {
            Some(_) => Vec::new(),
            None => self.properties(&CSV, cx),
        };
        let this = cx.entity();
        let flag = |id: gpui_kit::SharedString, key: &str, on: bool, set: fn(&mut Self, bool)| {
            Checkbox::new(id)
                .label(tr(key))
                .checked(on)
                .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                    set(this, *checked);
                    cx.notify();
                }))
        };
        let scopes = self.scopes.iter().map(|s| tr(s.key())).collect();
        let current = self.scopes.iter().position(|s| *s == self.scope);
        let scope = choice(
            "scope",
            scopes,
            current.unwrap_or(0),
            this.clone(),
            |this: &mut Self, at, cx| this.set_scope(this.scopes[at], cx),
        );
        let muted = cx.theme().muted_foreground;
        let form = match self.step {
            0 => {
                let mut formats: Vec<_> =
                    (0..FORMATS).map(|at| format_name(at).to_owned()).collect();
                if !self.targets.is_empty() {
                    formats.push(tr("transfer.database"));
                }
                let format = choice(
                    "format",
                    formats,
                    self.format,
                    this.clone(),
                    |this: &mut Self, at, _| this.pending = Some(Pending::Format(at)),
                );
                let found: Vec<String> = templates(&self.root, "export")
                    .into_iter()
                    .map(|(name, _)| name)
                    .collect();
                let template = (!found.is_empty()).then(|| {
                    let mut names = vec![tr("transfer.no_template")];
                    names.extend(found.iter().cloned());
                    let pick = choice("template", names, 0, this.clone(), move |this, at, _| {
                        let name: Option<&String> = at.checked_sub(1).and_then(|at| found.get(at));
                        if let Some(name) = name {
                            this.pending = Some(Pending::Template(name.clone()));
                        }
                    });
                    row(tr("transfer.template"), pick)
                });
                let note = match self.scope {
                    Scope::Query => self.sql.clone(),
                    Scope::Loaded if self.more => Some(tr("transfer.more_rows")),
                    _ => None,
                };
                form.child(row(tr("transfer.source"), scope))
                    .children(note.map(|note| div().text_xs().text_color(muted).child(note)))
                    .child(row(tr("transfer.format"), format))
                    .children((self.format == TABLE).then(|| {
                        let names = self.targets.iter().map(|(_, n)| n.clone()).collect();
                        let connection = choice(
                            "target",
                            names,
                            self.target,
                            this.clone(),
                            |this: &mut Self, at, _| this.target = at,
                        );
                        let statement = self.create.then(|| match self.creation(cx) {
                            Ok((statement, _)) => statement,
                            Err(message) => message,
                        });
                        let load =
                            load_controls(self.load, this.clone(), |t: &mut Self| &mut t.load);
                        v_flex()
                            .gap_2()
                            .children(load)
                            .child(row(tr("transfer.connection"), connection))
                            .child(row(tr("transfer.table"), Input::new(&self.table)))
                            .child(row(tr("transfer.renames"), Input::new(&self.renames)))
                            .child(flag(
                                "create".into(),
                                "transfer.create",
                                self.create,
                                |t, on| t.create = on,
                            ))
                            .children(statement.map(|text| {
                                div()
                                    .id("ddl")
                                    .text_xs()
                                    .max_h(gpui_kit::px(120.))
                                    .overflow_y_scroll()
                                    .child(text)
                            }))
                    }))
                    .children(template.filter(|_| self.format != TABLE))
            }
            1 => {
                let preview = (self.scope != Scope::Query)
                    .then(|| self.preview(cx))
                    .flatten();
                let encodings = ENCODINGS.map(str::to_owned).to_vec();
                let encoding = choice(
                    "encoding",
                    encodings,
                    self.encoding,
                    this.clone(),
                    |this: &mut Self, at, _| this.encoding = at,
                );
                let settings = v_flex()
                    .id("settings")
                    .gap_2()
                    .max_h(gpui_kit::px(320.))
                    .overflow_y_scroll();
                let settings = match kind_of(self.format) {
                    Some(kind) => settings.children(self.properties(kind.properties(), cx)),
                    None => settings
                        .children(csv)
                        .child(row(tr("transfer.null"), Input::new(&self.null)))
                        .child(flag(
                            "header".into(),
                            "transfer.header",
                            self.header,
                            |t, on| t.header = on,
                        )),
                };
                let names = self.column_names(cx);
                let columns = (!names.is_empty()).then(|| {
                    let checks = names.into_iter().enumerate().map(|(at, name)| {
                        let written = !self.skip.contains(&name);
                        Checkbox::new(("column", at))
                            .label(name.clone())
                            .checked(written)
                            .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                                this.set_column(&name, *checked, cx);
                            }))
                    });
                    let list = h_flex()
                        .id("columns")
                        .flex_wrap()
                        .gap_2()
                        .max_h(gpui_kit::px(90.))
                        .overflow_y_scroll()
                        .children(checks);
                    row(tr("transfer.columns"), list)
                });
                form.children((!self.binary()).then(|| row(tr("transfer.encoding"), encoding)))
                    .children(columns)
                    .child(settings)
                    .children(preview.map(|text| {
                        div()
                            .text_xs()
                            .text_color(muted)
                            .max_h(gpui_kit::px(120.))
                            .overflow_hidden()
                            .child(text)
                    }))
            }
            _ => {
                let summary = format!(
                    "{}: {}, {}",
                    tr(self.scope.key()),
                    format_name(self.format),
                    self.path.read(cx).value()
                );
                let binary = self.binary();
                let save = h_flex()
                    .gap_2()
                    .child(div().flex_1().child(Input::new(&self.template)))
                    .child(
                        Button::new("save-template")
                            .label(tr("transfer.save_template"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                let name = this.template.read(cx).value().to_string();
                                this.save_template(&name, cx);
                            })),
                    );
                form.child(row(tr("transfer.file"), Input::new(&self.path)))
                    .children(
                        self.schema
                            .is_some()
                            .then(|| row(tr("transfer.also"), Input::new(&self.also))),
                    )
                    .children((!binary).then(|| row(tr("transfer.split"), Input::new(&self.split))))
                    .child(
                        h_flex()
                            .gap_3()
                            .children((!binary).then(|| {
                                flag("bom".into(), "transfer.bom", self.bom, |t, on| t.bom = on)
                            }))
                            .child(flag("zip".into(), "transfer.zip", self.zip, |t, on| {
                                t.zip = on
                            })),
                    )
                    .child(flag(
                        "overwrite".into(),
                        "transfer.overwrite",
                        self.overwrite,
                        |t, on| t.overwrite = on,
                    ))
                    .child(flag(
                        "reveal".into(),
                        "transfer.reveal",
                        self.reveal,
                        |t, on| t.reveal = on,
                    ))
                    .child(row(tr("transfer.command"), Input::new(&self.command)))
                    .children(CONVERSION.iter().filter_map(|property| {
                        let input = self.inputs.get(property.id)?;
                        let label = tr(&format!("transfer.property.{}", property.id));
                        Some(row(label, Input::new(input)))
                    }))
                    .child(flag(
                        "large-files".into(),
                        "transfer.large_files",
                        self.large_to_files,
                        |t, on| t.large_to_files = on,
                    ))
                    .children((!binary).then(|| {
                        flag(
                            "clipboard".into(),
                            "transfer.clipboard",
                            self.clipboard,
                            |t, on| t.clipboard = on,
                        )
                    }))
                    .child(row(tr("transfer.template"), save))
                    .children(self.can_be_task().then(|| {
                        h_flex()
                            .gap_2()
                            .child(div().flex_1().child(Input::new(&self.task)))
                            .child(Button::new("save-task").label(tr("tasks.save")).on_click(
                                cx.listener(|this, _, _, cx| {
                                    let name = this.task.read(cx).value().to_string();
                                    this.save_task(&name, cx);
                                }),
                            ))
                    }))
                    .children(self.message.clone())
                    .child(div().text_xs().text_color(muted).child(summary))
            }
        };
        // a table needs no settings of a file
        let count = if self.format == TABLE { 1 } else { STEPS };
        let last = self.step + 1 == count;
        let mut bar = if count == 1 {
            vec![div().flex_1().into_any_element()]
        } else {
            steps(self.step, count, this, |this: &mut Self, step, _| {
                this.step = step;
            })
        };
        if last {
            bar.push(
                Button::new("export")
                    .label(tr("results.export"))
                    .primary()
                    .on_click(cx.listener(|this, _, _, cx| this.start(cx)))
                    .into_any_element(),
            );
        }
        form.child(buttons.children(bar).child(close))
    }
}

impl ExportForm {
    /// One control for every setting of the format.
    fn properties(
        &self,
        properties: &'static [Property],
        cx: &mut Context<Self>,
    ) -> Vec<gpui_kit::AnyElement> {
        let this = cx.entity();
        properties
            .iter()
            .map(|property| {
                let id = property.id;
                let label = tr(&format!("transfer.property.{id}"));
                if let Some(input) = self.inputs.get(id) {
                    return row(label, Input::new(input)).into_any_element();
                }
                let current = self.values.get(id).map_or(property.default, String::as_str);
                if property.values == ["true", "false"] {
                    return Checkbox::new(id)
                        .label(label)
                        .checked(current == "true")
                        .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                            this.values.insert(id.to_owned(), checked.to_string());
                            cx.notify();
                        }))
                        .into_any_element();
                }
                let at = property.values.iter().position(|v| *v == current);
                let control = choice(
                    id,
                    property.values.iter().map(|v| (*v).to_owned()).collect(),
                    at.unwrap_or(0),
                    this.clone(),
                    move |this: &mut Self, at, _| {
                        let value = property.values[at].to_owned();
                        this.values.insert(id.to_owned(), value);
                    },
                );
                row(label, control).into_any_element()
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use bobr_data::Table;

    use super::*;

    #[cfg(unix)]
    #[test]
    fn the_command_gets_the_file_as_one_word() {
        let file = std::env::temp_dir().join(format!("bobr command {}", std::process::id()));
        start_command("touch ${file}", &file).unwrap();
        for _ in 0..200 {
            if file.exists() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        std::fs::remove_file(&file).expect("the command ran");
        assert!(start_command("no-such-program-of-bobr", &file).is_err());
    }

    #[test]
    fn variables_of_the_file_name_are_expanded() {
        let now: jiff::ZonedDateTime = "2026-01-02T03:04:05+00:00[UTC]".parse().unwrap();
        let path = Path::new("/a/${table}/${schema}.${table}_${timestamp}.csv");
        assert_eq!(
            expand(path, Some("s"), "a/b", &[("index", "1".to_owned())], &now),
            Path::new("/a/${table}/s.a_b_202601020304.csv")
        );
    }

    #[test]
    fn only_a_reading_statement_runs_again() {
        for sql in ["select * from t", "select 1 union select 2"] {
            assert!(repeatable(sql), "{sql}");
        }
        for sql in [
            "update t set v = 1 returning *",
            "with x as (delete from t returning *) select * from x",
            "select 1; select 2",
            "not sql",
        ] {
            assert!(!repeatable(sql), "{sql}");
        }
    }

    #[test]
    fn the_rows_of_the_screen_are_copied_as_they_are_shown() {
        let mut table = Table::new(2, 1 << 20);
        let text = |t: &str| Value::Text(t.into());
        let rows = vec![
            vec![Value::Int(1), Value::Null],
            vec![Value::Int(2), text("=1+1")],
        ];
        table.append(rows).expect("the rows fit");
        let mut grid = Grid::new(table, vec!["id".into(), "txt".into()]);
        assert_eq!(
            snapshot(&grid, true).err(),
            Some("transfer.no_selection"),
            "nothing is selected"
        );
        grid.columns.hide(0);
        let mut all = snapshot(&grid, false).expect("loaded rows");
        assert_eq!(all.columns()[0].name, "txt");
        assert_eq!(
            all.next_rows().unwrap(),
            Some(vec![vec![Value::Null], vec![text("=1+1")]])
        );
        assert_eq!(all.next_rows().unwrap(), None);
    }
}
