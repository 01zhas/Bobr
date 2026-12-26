//! Import of a CSV or TSV file into one table: the file, its columns and the preview, then the
//! rows with progress and a report.

use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;

use bobr_jdbc::execution::Event;
use bobr_jdbc::script::Connection as Statements;
use bobr_sql::script::Outcome;
use bobr_transfer::csv::{CsvReader, ImportOptions};
use bobr_transfer::database::{self, End, Imported, OnError, Plan, Settings, Target};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{App, Context, Entity, EventEmitter, PathPromptOptions, Window, div, px};
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{
    ENCODINGS, Job, Load, Progress, State, choice, encoding, keep, keep_template, load,
    load_controls, row, running_text, steps, templates,
};
use crate::i18n::tr;

/// Records of the preview.
const PREVIEW: usize = 5;
/// Records from which the types of a new table are taken, as in CE.
const SAMPLE: usize = 100;
/// Skipped rows which the report names.
const NAMED: usize = 5;
const DELIMITERS: [(&str, &str); 4] = [(",", ","), (";", ";"), ("Tab", "\t"), ("|", "|")];

/// The table which gets the rows.
#[derive(Debug, Clone)]
pub struct IntoTable {
    pub schema: String,
    pub name: String,
    /// Name and type of each column.
    pub columns: Vec<(String, String)>,
}

/// The beginning of the file.
#[derive(Debug, Clone, Default)]
struct Head {
    path: PathBuf,
    /// The names of its columns, or their numbers without a header.
    names: Vec<String>,
    records: Vec<Vec<Option<String>>>,
}

fn head(path: &Path, options: ImportOptions) -> Result<Head, String> {
    let file = File::open(path).map_err(|e| e.to_string())?;
    let mut reader = CsvReader::new(file, options).map_err(|e| e.to_string())?;
    let mut records = Vec::new();
    while records.len() < SAMPLE {
        let Some(record) = reader.record().map_err(|e| e.to_string())? else {
            break;
        };
        records.push(record.cells);
    }
    let mut names = reader.header().to_vec();
    if names.is_empty() {
        let width = records.first().map_or(0, Vec::len);
        names = (1..=width).map(|n| format!("Column{n}")).collect();
    }
    Ok(Head {
        path: path.to_owned(),
        names,
        records,
    })
}

/// Whether PostgreSQL reads `text` as the type without changing it.
fn reads_as(type_name: &str, text: &str) -> bool {
    match type_name {
        // a leading zero is a part of a code, not of a number
        "int8" => text.parse::<i64>().is_ok_and(|v| v.to_string() == text),
        "numeric" => {
            let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
            let unsigned = text.strip_prefix('-').unwrap_or(text);
            let (whole, fraction) = unsigned.split_once('.').unwrap_or((unsigned, "0"));
            digits(whole) && digits(fraction) && (whole == "0" || !whole.starts_with('0'))
        }
        "bool" => matches!(text, "true" | "false"),
        "date" => text.len() == 10 && text.parse::<jiff::civil::Date>().is_ok(),
        "timestamp" => {
            text.len() >= 19
                && !text.contains(['Z', '+', '['])
                && text[10..].matches('-').count() == 0
                && text.parse::<jiff::civil::DateTime>().is_ok()
        }
        _ => true,
    }
}

/// The narrowest type which reads every value of the sample; text without one.
fn type_of<'a>(values: impl Iterator<Item = &'a str> + Clone) -> &'static str {
    let mut values = values.filter(|v| !v.is_empty()).peekable();
    if values.peek().is_none() {
        return "text";
    }
    ["int8", "numeric", "bool", "date", "timestamp"]
        .into_iter()
        .find(|t| values.clone().all(|v| reads_as(t, v)))
        .unwrap_or("text")
}

/// What the dialog asks for.
#[derive(Debug, Clone)]
pub struct ImportJob {
    pub path: PathBuf,
    pub csv: ImportOptions,
    pub settings: Settings,
    pub plan: std::sync::Arc<Plan>,
    pub load: Load,
}

pub(crate) fn said(report: &Imported) -> String {
    let mut lines = vec![format!("{} {}", tr("transfer.committed"), report.committed)];
    if report.skipped > 0 {
        lines.push(format!("{} {}", tr("transfer.skipped"), report.skipped));
        lines.extend(
            report
                .errors
                .iter()
                .take(NAMED)
                .map(|(line, message)| format!("  {} {line}: {message}", tr("transfer.line"))),
        );
    }
    match &report.end {
        End::Done => {}
        End::Canceled => lines.push(tr("transfer.import_canceled")),
        End::Stopped {
            first_line,
            last_line,
            message,
        } => lines.push(format!(
            "{} {first_line}–{last_line}: {message}",
            tr("transfer.stopped")
        )),
        End::Unknown {
            first_line,
            last_line,
            message,
        } => lines.push(format!(
            "{} {first_line}–{last_line}: {message}",
            tr("transfer.unknown")
        )),
    }
    lines.join("\n")
}

/// The plan with what the dialog asks to do with the rows of the table.
pub(crate) fn loaded(
    plan: Plan,
    load: Load,
    connection: &mut Statements<'_>,
) -> Result<Plan, String> {
    let plan = if load.truncate {
        plan.truncating()
    } else {
        plan
    };
    let mut key = Vec::new();
    if load.duplicates == database::Duplicates::Update {
        let sql = plan.key_query().map_err(|error| error.to_string())?;
        let outcome = connection.execute(&sql, &|| false, &mut |event| {
            if let Event::Rows(rows) = event {
                key.extend(rows.iter().filter_map(|row| row.first()?.text()));
            }
        });
        match outcome {
            Outcome::Completed { .. } => {}
            Outcome::Failed(failure) => return Err(failure.message),
            Outcome::Unknown(message) => return Err(message),
            Outcome::Canceled => return Err(tr("console.canceled")),
        }
    }
    plan.on_duplicate(load.duplicates, &key)
        .map_err(|error| error.to_string())
}

/// An import which can be started again: the file, the table and the settings of the dialog.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Kept {
    pub path: PathBuf,
    pub schema: String,
    pub table: String,
    pub columns: Vec<KeptColumn>,
    /// The number of cells of a record, for a file without a header.
    pub cells: usize,
    #[serde(default)]
    pub truncate: bool,
    /// `skip` or `update`; anything else makes such a row an error.
    #[serde(default)]
    pub duplicates: String,
    pub settings: serde_json::Value,
}

/// A column of the table and the column of the file which fills it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeptColumn {
    pub name: String,
    pub type_name: String,
    /// The name in the header of the file, when it has one.
    #[serde(default)]
    pub from: Option<String>,
    /// The place in the record.
    pub source: usize,
}

/// Keeps an import as a task with the name.
pub type Saver = Arc<dyn Fn(&str, Kept) -> Result<(), String>>;

fn options_of(settings: &serde_json::Value) -> ImportOptions {
    let text = |name: &str| settings[name].as_str();
    ImportOptions {
        delimiter: text("delimiter").unwrap_or(",").to_owned(),
        header: settings["header"] != false,
        null_string: text("null").unwrap_or_default().to_owned(),
        encoding: encoding(text("encoding").unwrap_or_default()),
        quote: text("quote").unwrap_or("\"").to_owned(),
        escape: text("escape").unwrap_or_default().to_owned(),
        empty_string_null: settings["empty_null"] == true,
        trim: settings["trim"] == true,
        ..ImportOptions::default()
    }
}

/// The rows of a transaction, when the settings ask for more than one of them.
fn commit_rows(text: &str) -> Result<Option<u64>, String> {
    match text.parse::<u64>() {
        Ok(rows) if rows > 0 => Ok(Some(rows)),
        _ if text.is_empty() => Ok(None),
        _ => Err(tr("transfer.bad_number")),
    }
}

fn settings_of(settings: &serde_json::Value, cells: usize) -> Result<Settings, String> {
    let every = settings["commit_every"].as_str().unwrap_or_default();
    Ok(Settings {
        commit_rows: commit_rows(every)?,
        on_error: if settings["skip"] == true {
            OnError::Skip
        } else {
            OnError::Stop
        },
        cells: Some(cells),
        ..Settings::default()
    })
}

/// The job of a saved import. The columns of a file with a header are found by their names
/// again, so a file whose columns moved does not fill the wrong ones.
pub fn job_of(kept: &Kept) -> Result<ImportJob, String> {
    let csv = options_of(&kept.settings);
    let found = csv
        .header
        .then(|| head(&kept.path, csv.clone()))
        .transpose()?;
    let columns = kept
        .columns
        .iter()
        .map(|column| {
            let source = match (&found, &column.from) {
                (Some(head), Some(from)) => head
                    .names
                    .iter()
                    .position(|name| name == from)
                    .ok_or_else(|| format!("{} {from}", tr("transfer.no_column")))?,
                _ => column.source,
            };
            Ok(database::Column {
                name: column.name.clone(),
                type_name: column.type_name.clone(),
                source,
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    let cells = found.map_or(kept.cells, |head| head.names.len());
    let plan = Plan::new(Some(&kept.schema), &kept.table, &columns).map_err(|e| e.to_string())?;
    Ok(ImportJob {
        path: kept.path.clone(),
        csv,
        settings: settings_of(&kept.settings, cells)?,
        plan: Arc::new(plan),
        load: Load {
            truncate: kept.truncate,
            duplicates: match kept.duplicates.as_str() {
                "skip" => database::Duplicates::Skip,
                "update" => database::Duplicates::Update,
                _ => database::Duplicates::Fail,
            },
        },
    })
}

/// Runs the import and says how it ended.
pub fn write(job: &ImportJob, target: &mut dyn Target, progress: &Progress) -> String {
    let canceled = || progress.cancel.load(Ordering::Relaxed);
    written_by(job, target, progress, &canceled).unwrap_or_else(|why| why)
}

/// [`write`] which tells an import that did not reach the end of the file.
pub fn written_by(
    job: &ImportJob,
    target: &mut dyn Target,
    progress: &Progress,
    canceled: &dyn Fn() -> bool,
) -> Result<String, String> {
    let file = File::open(&job.path).map_err(|e| e.to_string())?;
    let mut reader = CsvReader::new(file, job.csv.clone()).map_err(|e| e.to_string())?;
    let report = database::import(
        &mut reader,
        &job.plan,
        &job.settings,
        target,
        canceled,
        &mut |rows| progress.rows.store(rows, Ordering::Relaxed),
    );
    match report.end {
        End::Done => Ok(said(&report)),
        _ => Err(said(&report)),
    }
}

const STEPS: usize = 3;

#[derive(Debug, Clone)]
pub struct ImportRequested(pub ImportJob);

pub struct ImportForm {
    root: PathBuf,
    table: IntoTable,
    path: Entity<InputState>,
    null: Entity<InputState>,
    every: Entity<InputState>,
    delimiter: usize,
    quote: Entity<InputState>,
    escape: Entity<InputState>,
    empty_null: bool,
    trim: bool,
    encoding: usize,
    header: bool,
    skip: bool,
    load: Load,
    /// The rows go into a table which is created, of this name in the schema of the target.
    new_table: bool,
    new_name: Entity<InputState>,
    head: Option<Head>,
    /// For each column of the table the column of the file which fills it.
    sources: Vec<Option<usize>>,
    message: Option<String>,
    step: usize,
    state: State,
    /// The name under which the import is saved as a task, and what saves it.
    task: Entity<InputState>,
    saver: Option<Saver>,
    template: Entity<InputState>,
    /// A chosen template, which is applied when the window can change the inputs.
    pending: Option<String>,
}

impl EventEmitter<ImportRequested> for ImportForm {}

impl Job for ImportForm {
    fn state(&mut self) -> &mut State {
        &mut self.state
    }
}

impl ImportForm {
    pub fn new(root: &Path, table: IntoTable, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let kept = load(root, "import");
        let mut input = |value: &str| {
            let value = value.to_owned();
            cx.new(|cx| InputState::new(window, cx).default_value(value))
        };
        let path = input("");
        let new_name = input("");
        let task = cx.new(|cx| InputState::new(window, cx).placeholder(tr("tasks.name")));
        let template = cx.new(|cx| InputState::new(window, cx));
        let mut input = |value: &str| {
            let value = value.to_owned();
            cx.new(|cx| InputState::new(window, cx).default_value(value))
        };
        let null = input(kept["null"].as_str().unwrap_or_default());
        let every = input(kept["commit_every"].as_str().unwrap_or_default());
        let quote = input(kept["quote"].as_str().unwrap_or("\""));
        // none by default: what the export writes comes back as it was
        let escape = input(kept["escape"].as_str().unwrap_or_default());
        let delimiter = kept["delimiter"].as_str().unwrap_or(",");
        let name = kept["encoding"].as_str().unwrap_or_default();
        Self {
            root: root.to_owned(),
            sources: vec![None; table.columns.len()],
            table,
            path,
            null,
            every,
            quote,
            escape,
            empty_null: kept["empty_null"].as_bool().unwrap_or(false),
            trim: kept["trim"].as_bool().unwrap_or(false),
            delimiter: DELIMITERS
                .iter()
                .position(|d| d.1 == delimiter)
                .unwrap_or(0),
            encoding: ENCODINGS.iter().position(|e| *e == name).unwrap_or(0),
            header: kept["header"].as_bool().unwrap_or(true),
            skip: kept["skip"].as_bool().unwrap_or(false),
            load: Load::default(),
            new_table: false,
            new_name,
            head: None,
            message: None,
            step: 0,
            state: State::Editing,
            task,
            saver: None,
            template,
            pending: None,
        }
    }

    pub fn set_load(&mut self, load: Load, cx: &mut Context<Self>) {
        self.load = load;
        cx.notify();
    }

    /// Loads into a new table of this name instead of the table of the dialog.
    pub fn set_new_table(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.new_table = true;
        let name = name.to_owned();
        self.new_name
            .update(cx, |input, cx| input.set_value(name, window, cx));
        cx.notify();
    }

    /// The columns of a new table and the statement which creates it, from the file.
    fn creation(&self, cx: &App) -> Result<(String, Vec<database::Column>), String> {
        let head = self
            .head
            .as_ref()
            .ok_or_else(|| tr("transfer.read_first"))?;
        let name = self.new_name.read(cx).value().trim().to_owned();
        if name.is_empty() {
            return Err(tr("transfer.no_table_name"));
        }
        let columns: Vec<database::Column> = head
            .names
            .iter()
            .enumerate()
            .map(|(source, name)| {
                let records = head.records.iter();
                let values = records.filter_map(|r| r.get(source)?.as_deref());
                database::Column {
                    name: name.clone(),
                    type_name: type_of(values).to_owned(),
                    source,
                }
            })
            .collect();
        let types: Vec<_> = columns
            .iter()
            .map(|c| (c.name.clone(), c.type_name.clone()))
            .collect();
        let statement = database::create_table(Some(&self.table.schema), &name, &types)
            .map_err(|e| e.to_string())?;
        Ok((statement, columns))
    }

    /// Moves to another page; the pages after the first need the file.
    fn go(&mut self, step: usize, cx: &mut Context<Self>) {
        if step > 0 && self.head.is_none() {
            self.read(cx);
        }
        if step == 0 || self.head.is_some() {
            self.step = step;
        }
        cx.notify();
    }

    /// What the last action said, or the report of the run.
    pub fn report(&self) -> Option<&str> {
        match &self.state {
            State::Done(report) => Some(report),
            _ => self.message.as_deref(),
        }
    }

    pub fn set_path(&mut self, path: &str, window: &mut Window, cx: &mut Context<Self>) {
        let path = path.to_owned();
        self.path
            .update(cx, |input, cx| input.set_value(path, window, cx));
    }

    fn options(&self, cx: &App) -> ImportOptions {
        options_of(&self.settings(cx))
    }

    /// The settings which a later import can start with.
    fn settings(&self, cx: &App) -> serde_json::Value {
        json!({
            "delimiter": DELIMITERS[self.delimiter].1,
            "header": self.header,
            "null": self.null.read(cx).value().to_string(),
            "encoding": ENCODINGS[self.encoding],
            "skip": self.skip,
            "quote": self.quote.read(cx).value().to_string(),
            "escape": self.escape.read(cx).value().to_string(),
            "empty_null": self.empty_null,
            "trim": self.trim,
            "commit_every": self.every.read(cx).value().trim(),
        })
    }

    /// Keeps the current settings under the typed name.
    pub fn save_template(&mut self, name: &str, cx: &mut Context<Self>) {
        let name = name.trim();
        if !name.is_empty() {
            keep_template(&self.root, "import", name, self.settings(cx));
            cx.notify();
        }
    }

    /// Takes the settings of a template and reads the chosen file again with them.
    pub fn apply_template(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let found = templates(&self.root, "import");
        let Some((_, kept)) = found.into_iter().find(|(n, _)| n == name) else {
            return;
        };
        let text = |key: &str, default: &str| kept[key].as_str().unwrap_or(default).to_owned();
        for (input, key, default) in [
            (&self.null, "null", ""),
            (&self.every, "commit_every", ""),
            (&self.quote, "quote", "\""),
            (&self.escape, "escape", ""),
        ] {
            let value = text(key, default);
            input.update(cx, |input, cx| input.set_value(value, window, cx));
        }
        let flag = |key: &str, default| kept[key].as_bool().unwrap_or(default);
        self.header = flag("header", true);
        self.skip = flag("skip", false);
        self.empty_null = flag("empty_null", false);
        self.trim = flag("trim", false);
        let delimiter = text("delimiter", ",");
        let at = DELIMITERS.iter().position(|d| d.1 == delimiter);
        self.delimiter = at.unwrap_or(0);
        let encoding = text("encoding", "");
        let at = ENCODINGS.iter().position(|e| *e == encoding);
        self.encoding = at.unwrap_or(0);
        if !self.path.read(cx).value().trim().is_empty() {
            self.read(cx);
        }
        cx.notify();
    }

    /// Reads the beginning of the file and matches its columns with those of the table: by name
    /// with a header, by place without one.
    pub fn read(&mut self, cx: &mut Context<Self>) {
        let path = PathBuf::from(self.path.read(cx).value().trim());
        self.head = None;
        self.message = None;
        match head(&path, self.options(cx)) {
            Ok(head) => {
                self.sources = self
                    .table
                    .columns
                    .iter()
                    .enumerate()
                    .map(|(at, (name, _))| {
                        if self.header {
                            head.names.iter().position(|n| n.eq_ignore_ascii_case(name))
                        } else {
                            (at < head.names.len()).then_some(at)
                        }
                    })
                    .collect();
                self.head = Some(head);
            }
            Err(message) => self.message = Some(message),
        }
        cx.notify();
    }

    fn browse(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: None,
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else {
                return;
            };
            let Some(path) = paths.first().map(|p| p.to_string_lossy().into_owned()) else {
                return;
            };
            _ = this.update_in(cx, |this, window, cx| {
                this.set_path(&path, window, cx);
                this.read(cx);
            });
        })
        .detach();
    }

    fn job(&self, cx: &App) -> Result<ImportJob, String> {
        let head = self
            .head
            .as_ref()
            .ok_or_else(|| tr("transfer.read_first"))?;
        let columns: Vec<database::Column> = self
            .table
            .columns
            .iter()
            .zip(&self.sources)
            .filter_map(|((name, type_name), source)| {
                Some(database::Column {
                    name: name.clone(),
                    type_name: type_name.clone(),
                    source: (*source)?,
                })
            })
            .collect();
        let schema = Some(self.table.schema.as_str());
        let plan = if self.new_table {
            let (statement, columns) = self.creation(cx)?;
            let name = self.new_name.read(cx).value().trim().to_owned();
            Plan::new(schema, &name, &columns).map(|plan| plan.creating(statement))
        } else {
            Plan::new(schema, &self.table.name, &columns)
        };
        let plan = plan.map_err(|e| e.to_string())?;
        let job = ImportJob {
            path: head.path.clone(),
            csv: self.options(cx),
            settings: settings_of(&self.settings(cx), head.names.len())?,
            plan: Arc::new(plan),
            load: self.load,
        };
        Ok(job)
    }

    /// Checks the settings and asks the window to run them.
    pub fn start(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.state, State::Editing) {
            return;
        }
        let job = match self.job(cx) {
            Ok(job) => job,
            Err(message) => {
                self.message = Some(message);
                return cx.notify();
            }
        };
        self.message = None;
        keep(&self.root, "import", self.settings(cx));
        cx.emit(ImportRequested(job));
    }

    pub fn set_saver(&mut self, saver: Saver, cx: &mut Context<Self>) {
        self.saver = Some(saver);
        cx.notify();
    }

    /// Keeps the import of the read file as a task with the name. A new table cannot be
    /// created twice, so such an import is not kept.
    pub fn save_task(&mut self, name: &str, cx: &mut Context<Self>) {
        let (Some(saver), false) = (self.saver.clone(), self.new_table) else {
            return;
        };
        let saved = self.kept(cx).and_then(|kept| {
            // wrong settings are told now, not when the task runs
            job_of(&kept)?;
            saver(name.trim(), kept)
        });
        self.message = Some(saved.err().unwrap_or_else(|| tr("tasks.saved")));
        cx.notify();
    }

    fn kept(&self, cx: &App) -> Result<Kept, String> {
        let head = self
            .head
            .as_ref()
            .ok_or_else(|| tr("transfer.read_first"))?;
        let columns = self
            .table
            .columns
            .iter()
            .zip(&self.sources)
            .filter_map(|((name, type_name), source)| {
                let source = (*source)?;
                Some(KeptColumn {
                    name: name.clone(),
                    type_name: type_name.clone(),
                    from: head.names.get(source).filter(|_| self.header).cloned(),
                    source,
                })
            })
            .collect();
        let duplicates = match self.load.duplicates {
            database::Duplicates::Fail => "fail",
            database::Duplicates::Skip => "skip",
            database::Duplicates::Update => "update",
        };
        Ok(Kept {
            path: head.path.clone(),
            schema: self.table.schema.clone(),
            table: self.table.name.clone(),
            columns,
            cells: head.names.len(),
            truncate: self.load.truncate,
            duplicates: duplicates.to_owned(),
            settings: self.settings(cx),
        })
    }

    fn mapping(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let head = self.head.as_ref()?;
        let this = cx.entity();
        let muted = cx.theme().muted_foreground;
        let mut options = vec![tr("transfer.not_imported")];
        options.extend(head.names.iter().cloned());
        let columns = self.table.columns.iter().enumerate();
        let rows = columns.map(|(at, (name, type_name))| {
            let current = self.sources[at].map_or(0, |source| source + 1);
            // the values of the first records, as the preview of the column
            let example = self.sources[at].map_or_else(String::new, |source| {
                let records = head.records.iter().take(PREVIEW);
                let values = records.filter_map(|record| record.get(source));
                let shown: Vec<_> = values.map(|v| v.as_deref().unwrap_or("NULL")).collect();
                shown.join(" · ")
            });
            h_flex()
                .gap_2()
                .items_center()
                .child(
                    div()
                        .w(px(210.))
                        .flex_none()
                        .child(format!("{name} ({type_name})")),
                )
                .child(choice(
                    format!("source-{at}"),
                    options.clone(),
                    current,
                    this.clone(),
                    move |this: &mut Self, picked: usize, _| {
                        this.sources[at] = picked.checked_sub(1);
                    },
                ))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_xs()
                        .text_color(muted)
                        .child(example),
                )
        });
        Some(
            v_flex()
                .id("mapping")
                .gap_1()
                .max_h(px(220.))
                .overflow_y_scroll()
                .children(rows),
        )
    }
}

impl Render for ImportForm {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(name) = self.pending.take() {
            self.apply_template(&name, window, cx);
        }
        let close = Button::new("close")
            .label(tr("transfer.close"))
            .on_click(|_, window, cx| window.close_dialog(cx));
        let buttons = h_flex().gap_2().justify_end();
        let form = v_flex().gap_2();
        match &self.state {
            State::Done(report) => {
                let lines = report.lines().map(|line| div().child(line.to_owned()));
                return form.children(lines).child(buttons.child(close));
            }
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
        let this = cx.entity();
        let delimiter = choice(
            "delimiter",
            DELIMITERS.iter().map(|d| d.0.to_owned()).collect(),
            self.delimiter,
            this.clone(),
            |this: &mut Self, at, cx| {
                this.delimiter = at;
                this.read(cx);
            },
        );
        let encoding = choice(
            "encoding",
            ENCODINGS.map(str::to_owned).to_vec(),
            self.encoding,
            this.clone(),
            |this: &mut Self, at, cx| {
                this.encoding = at;
                this.read(cx);
            },
        );
        let on_error = choice(
            "on-error",
            vec![tr("transfer.stop"), tr("transfer.skip")],
            usize::from(self.skip),
            this.clone(),
            |this: &mut Self, at, _| this.skip = at == 1,
        );
        let file = h_flex()
            .gap_2()
            .child(div().flex_1().child(Input::new(&self.path)))
            .child(
                Button::new("browse")
                    .label(tr("transfer.browse"))
                    .on_click(cx.listener(|this, _, window, cx| this.browse(window, cx))),
            )
            .child(
                Button::new("read")
                    .label(tr("transfer.read"))
                    .on_click(cx.listener(|this, _, _, cx| this.read(cx))),
            );
        let header = Checkbox::new("header")
            .label(tr("transfer.header"))
            .checked(self.header)
            .on_click(cx.listener(|this, checked: &bool, _, cx| {
                this.header = *checked;
                this.read(cx);
            }));
        let flag = |id: &'static str, key: &str, on: bool, of: fn(&mut Self) -> &mut bool| {
            Checkbox::new(id)
                .label(tr(key))
                .checked(on)
                .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                    *of(this) = *checked;
                    this.read(cx);
                }))
        };
        let empty_null = flag(
            "empty-null",
            "transfer.empty_null",
            self.empty_null,
            |t: &mut Self| &mut t.empty_null,
        );
        let trim = flag("trim", "transfer.trim", self.trim, |t: &mut Self| {
            &mut t.trim
        });
        let target = format!(
            "{} {}.{}",
            tr("transfer.target"),
            self.table.schema,
            self.table.name
        );
        let form = form.child(target);
        let found: Vec<String> = templates(&self.root, "import")
            .into_iter()
            .map(|(name, _)| name)
            .collect();
        let template = (!found.is_empty()).then(|| {
            let mut names = vec![tr("transfer.no_template")];
            names.extend(found.iter().cloned());
            let pick = choice("template", names, 0, this.clone(), move |this, at, _| {
                let name: Option<&String> = at.checked_sub(1).and_then(|at| found.get(at));
                this.pending = name.cloned();
            });
            row(tr("transfer.template"), pick)
        });
        let form = match self.step {
            0 => form
                .children(template)
                .child(row(tr("transfer.file"), file))
                .child(row(tr("transfer.delimiter"), delimiter))
                .child(row(tr("transfer.encoding"), encoding))
                .child(row(tr("transfer.null"), Input::new(&self.null)))
                .child(row(
                    tr("transfer.property.quoteChar"),
                    Input::new(&self.quote),
                ))
                .child(row(tr("transfer.escape"), Input::new(&self.escape)))
                .child(header)
                .child(empty_null)
                .child(trim),
            1 => {
                let new_table = Checkbox::new("new-table")
                    .label(tr("transfer.new_table"))
                    .checked(self.new_table)
                    .on_click(cx.listener(|this, checked: &bool, _, cx| {
                        this.new_table = *checked;
                        cx.notify();
                    }));
                let form = form.child(new_table);
                if self.new_table {
                    let statement = match self.creation(cx) {
                        Ok((statement, _)) => statement,
                        Err(message) => message,
                    };
                    form.child(row(tr("transfer.table"), Input::new(&self.new_name)))
                        .child(
                            div()
                                .id("ddl")
                                .text_xs()
                                .max_h(px(160.))
                                .overflow_y_scroll()
                                .child(statement),
                        )
                } else {
                    form.children(self.mapping(cx))
                }
            }
            _ => form
                .child(row(tr("transfer.on_error"), on_error))
                .child(row(tr("transfer.commit_every"), Input::new(&self.every)))
                .children(load_controls(self.load, this.clone(), |t: &mut Self| {
                    &mut t.load
                }))
                .child(row(
                    tr("transfer.template"),
                    h_flex()
                        .gap_2()
                        .child(div().flex_1().child(Input::new(&self.template)))
                        .child(
                            Button::new("save-template")
                                .label(tr("transfer.save_template"))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    let name = this.template.read(cx).value().to_string();
                                    this.save_template(&name, cx);
                                })),
                        ),
                ))
                .children((self.saver.is_some() && !self.new_table).then(|| {
                    h_flex()
                        .gap_2()
                        .child(div().flex_1().child(Input::new(&self.task)))
                        .child(Button::new("save-task").label(tr("tasks.save")).on_click(
                            cx.listener(|this, _, _, cx| {
                                let name = this.task.read(cx).value().to_string();
                                this.save_task(&name, cx);
                            }),
                        ))
                })),
        };
        let mut bar = steps(self.step, STEPS, this, |this: &mut Self, step, cx| {
            this.go(step, cx);
        });
        if self.step + 1 == STEPS {
            bar.push(
                Button::new("import")
                    .label(tr("transfer.import"))
                    .primary()
                    .disabled(self.head.is_none())
                    .on_click(cx.listener(|this, _, _, cx| this.start(cx)))
                    .into_any_element(),
            );
        }
        form.children(self.message.clone())
            .child(buttons.children(bar).child(close))
    }
}

#[cfg(test)]
mod tests {
    use super::type_of;

    #[test]
    fn a_type_reads_every_value_of_the_sample() {
        for (values, expected) in [
            (&["1", "", "-20"][..], "int8"),
            (&["1", "1.50"], "numeric"),
            (&["007", "1"], "text"),
            (&["true", "false"], "bool"),
            (&["2026-01-31"], "date"),
            (&["2026-02-30"], "text"),
            (
                &["2026-01-31 10:00:00.5", "2026-01-31T10:00:00"],
                "timestamp",
            ),
            (&["2026-01-31 10:00:00+05"], "text"),
            (&["", ""], "text"),
        ] {
            assert_eq!(type_of(values.iter().copied()), expected, "{values:?}");
        }
    }
}
