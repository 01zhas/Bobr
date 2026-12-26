//! Tasks which are kept to be run again: a backup, a restore or a script of one connection, and
//! the history of their runs. The files hold no passwords.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use bobr_jdbc::execution::{Transaction, transaction};
use bobr_jdbc::protocol::Message;
use bobr_jdbc::script::Connection;
use bobr_jdbc::supervisor::Session;
use bobr_providers::pg::dump::{self, Format, Job};
use bobr_sql::analysis::Grammar;
use bobr_sql::script::{Host, Outcome, Risk, Runner, Settings, Status, Stop, Target, Variables};
use bobr_sql::{Options, Splitter};
use bobr_transfer::database::Target as _;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use super::TIMEOUT;
use crate::connection::Active;
use crate::transfer::Progress;
use crate::transfer::export::{self, Kept, Scope, Written};
use crate::transfer::import;

/// Runs which the history keeps.
const KEPT: usize = 100;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Task {
    pub name: String,
    pub project: String,
    /// The id of the connection.
    pub connection: String,
    /// The database; that of the connection when empty.
    #[serde(default)]
    pub database: String,
    /// The folder of the programs of PostgreSQL, when they are not found by themselves.
    #[serde(default)]
    pub programs: String,
    /// The folder of the list which shows the task; none when empty.
    #[serde(default)]
    pub folder: String,
    pub action: Action,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum Action {
    Backup {
        path: PathBuf,
        /// `custom`, `plain`, `tar` or `directory`.
        format: String,
        schema_only: bool,
        data_only: bool,
        #[serde(default)]
        schemas: Vec<String>,
        #[serde(default)]
        tables: Vec<String>,
    },
    BackupAll {
        path: PathBuf,
        globals_only: bool,
    },
    Restore {
        path: PathBuf,
        clean: bool,
    },
    Script {
        file: PathBuf,
    },
    /// The statement of a maintenance tool.
    Sql {
        sql: String,
    },
    /// An export of all rows of a statement into files.
    Export(Kept),
    /// An import of a file into a table.
    Import(import::Kept),
}

const FORMATS: [(Format, &str); 4] = [
    (Format::Custom, "custom"),
    (Format::Plain, "plain"),
    (Format::Tar, "tar"),
    (Format::Directory, "directory"),
];

impl Action {
    pub fn of(job: &Job) -> Self {
        match job.clone() {
            Job::Backup {
                path,
                format,
                schema_only,
                data_only,
                schemas,
                tables,
                ..
            } => Action::Backup {
                path,
                format: FORMATS
                    .iter()
                    .find(|(known, _)| *known == format)
                    .map_or("custom", |(_, name)| name)
                    .to_owned(),
                schema_only,
                data_only,
                schemas,
                tables,
            },
            Job::BackupAll {
                path, globals_only, ..
            } => Action::BackupAll { path, globals_only },
            Job::Restore { path, clean, .. } => Action::Restore { path, clean },
        }
    }

    /// The job of the programs; a script has none.
    fn job(&self, database: String) -> Result<Option<Job>, String> {
        Ok(Some(match self.clone() {
            Action::Backup {
                path,
                format,
                schema_only,
                data_only,
                schemas,
                tables,
            } => Job::Backup {
                database,
                path,
                format: FORMATS
                    .iter()
                    .find(|(_, name)| *name == format)
                    .ok_or_else(|| format!("No backup format {format}"))?
                    .0,
                schema_only,
                data_only,
                schemas,
                tables,
            },
            Action::BackupAll { path, globals_only } => Job::BackupAll {
                database,
                path,
                globals_only,
            },
            Action::Restore { path, clean } => Job::Restore {
                database,
                path,
                clean,
            },
            Action::Script { .. } | Action::Sql { .. } | Action::Export(_) | Action::Import(_) => {
                return Ok(None);
            }
        }))
    }

    /// The file or the statement of the task.
    pub fn detail(&self) -> String {
        match self {
            Action::Backup { path, .. }
            | Action::BackupAll { path, .. }
            | Action::Restore { path, .. }
            | Action::Script { file: path } => path.display().to_string(),
            Action::Sql { sql } => sql.clone(),
            Action::Export(kept) => kept.path.clone(),
            Action::Import(kept) => kept.path.display().to_string(),
        }
    }
}

/// One run of a task.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Record {
    pub task: String,
    /// Seconds since 1970.
    pub started: u64,
    pub seconds: u64,
    pub error: Option<String>,
}

/// The tasks of one data directory.
#[derive(Debug, Clone)]
pub struct Store {
    root: PathBuf,
}

fn read<T: DeserializeOwned + Default>(path: &Path) -> Result<T, String> {
    match fs::read(path) {
        Ok(bytes) => {
            serde_json::from_slice(&bytes).map_err(|error| format!("{}: {error}", path.display()))
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(T::default()),
        Err(error) => Err(format!("{}: {error}", path.display())),
    }
}

/// Writes beside the file first, so that a full disk does not leave half of it.
fn write(path: &Path, value: &impl Serialize) -> Result<(), String> {
    let beside = path.with_extension("json.new");
    serde_json::to_vec_pretty(value)
        .map_err(std::io::Error::from)
        .and_then(|bytes| fs::write(&beside, bytes))
        .and_then(|()| fs::rename(&beside, path))
        .map_err(|error| format!("{}: {error}", path.display()))
}

impl Store {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    pub fn tasks(&self) -> Result<Vec<Task>, String> {
        read(&self.root.join("tasks.json"))
    }

    /// Adds the task, or replaces the one of its name.
    pub fn save(&self, task: Task) -> Result<(), String> {
        if task.name.trim().is_empty() {
            return Err("A task needs a name".to_owned());
        }
        let mut tasks = self.tasks()?;
        match tasks.iter_mut().find(|old| old.name == task.name) {
            Some(old) => {
                // saved again from a form, the task stays in its folder
                let folder = match task.folder.is_empty() {
                    true => std::mem::take(&mut old.folder),
                    false => task.folder.clone(),
                };
                *old = Task { folder, ..task };
            }
            None => tasks.push(task),
        }
        write(&self.root.join("tasks.json"), &tasks)
    }

    pub fn remove(&self, name: &str) -> Result<(), String> {
        let mut tasks = self.tasks()?;
        tasks.retain(|task| task.name != name);
        write(&self.root.join("tasks.json"), &tasks)
    }

    /// Adds a copy of the task under a free name.
    pub fn copy(&self, name: &str) -> Result<(), String> {
        let tasks = self.tasks()?;
        let task = tasks.iter().find(|task| task.name == name);
        let task = task.ok_or_else(|| format!("No task {name}"))?;
        let free = (2..)
            .map(|number| format!("{name} {number}"))
            .find(|free| tasks.iter().all(|task| task.name != *free))
            .expect("some number is free");
        self.save(Task {
            name: free,
            ..task.clone()
        })
    }

    /// Moves the task into the folder; an empty one is the top of the list.
    pub fn move_to(&self, name: &str, folder: &str) -> Result<(), String> {
        if !folder.is_empty() {
            self.add_folder(folder)?;
        }
        let mut tasks = self.tasks()?;
        for task in tasks.iter_mut().filter(|task| task.name == name) {
            task.folder = folder.to_owned();
        }
        write(&self.root.join("tasks.json"), &tasks)
    }

    /// The folders of the list, also the empty ones.
    pub fn folders(&self) -> Result<Vec<String>, String> {
        let mut folders: Vec<String> = read(&self.root.join("task-folders.json"))?;
        folders.extend(self.tasks()?.into_iter().map(|task| task.folder));
        folders.retain(|folder| !folder.is_empty());
        folders.sort();
        folders.dedup();
        Ok(folders)
    }

    pub fn add_folder(&self, folder: &str) -> Result<(), String> {
        if folder.trim().is_empty() {
            return Err("A folder needs a name".to_owned());
        }
        let mut folders: Vec<String> = read(&self.root.join("task-folders.json"))?;
        if !folders.iter().any(|old| old == folder) {
            folders.push(folder.to_owned());
        }
        write(&self.root.join("task-folders.json"), &folders)
    }

    /// Removes the folder; its tasks move to the top of the list.
    pub fn remove_folder(&self, folder: &str) -> Result<(), String> {
        let mut folders: Vec<String> = read(&self.root.join("task-folders.json"))?;
        folders.retain(|old| old != folder);
        write(&self.root.join("task-folders.json"), &folders)?;
        let mut tasks = self.tasks()?;
        for task in tasks.iter_mut().filter(|task| task.folder == folder) {
            task.folder.clear();
        }
        write(&self.root.join("tasks.json"), &tasks)
    }

    /// Forgets the runs of the task, or of all tasks.
    pub fn clear_history(&self, task: Option<&str>) -> Result<(), String> {
        let mut history = self.history()?;
        history.retain(|run| task.is_some_and(|task| run.task != task));
        write(&self.root.join("task-history.json"), &history)
    }

    /// The oldest first.
    pub fn history(&self) -> Result<Vec<Record>, String> {
        read(&self.root.join("task-history.json"))
    }

    fn record(&self, record: Record) -> Result<(), String> {
        let mut history = self.history()?;
        history.push(record);
        let drop = history.len().saturating_sub(KEPT);
        history.drain(..drop);
        write(&self.root.join("task-history.json"), &history)
    }

    /// Runs the task on the open connection and writes it into the history. `agreed` allows a
    /// restore, and a script which drops or changes much. The call blocks until the end.
    pub fn run(
        &self,
        task: &Task,
        active: &Active,
        agreed: bool,
        cancel: &AtomicBool,
        line: &mut dyn FnMut(&str),
    ) -> Result<(), String> {
        let started = SystemTime::now();
        let result = perform(task, active, agreed, cancel, line);
        let kept = self.record(Record {
            task: task.name.clone(),
            started: started
                .duration_since(UNIX_EPOCH)
                .map_or(0, |time| time.as_secs()),
            seconds: started.elapsed().map_or(0, |time| time.as_secs()),
            error: result.as_ref().err().cloned(),
        });
        // the task itself has ended as it did, whatever became of the history
        if let Err(message) = kept {
            line(&message);
        }
        result
    }
}

fn perform(
    task: &Task,
    active: &Active,
    agreed: bool,
    cancel: &AtomicBool,
    line: &mut dyn FnMut(&str),
) -> Result<(), String> {
    let database = match task.database.as_str() {
        "" => active.database(),
        named => named.to_owned(),
    };
    if let Some(job) = task.action.job(database)? {
        if matches!(job, Job::Restore { .. }) && !agreed {
            return Err("A restore changes the database and needs to be confirmed".to_owned());
        }
        let server = active.server()?;
        let session = active.monitor_session()?;
        let needed = dump::server_major(&active.worker, session, TIMEOUT)
            .map_err(|error| error.to_string())?;
        let programs = (!task.programs.is_empty()).then(|| Path::new(&task.programs));
        return dump::run(&job, &server, needed, programs, cancel, line)
            .map_err(|error| error.to_string());
    }
    if let Action::Export(kept) = &task.action {
        return export_rows(task, kept, active, cancel, line);
    }
    if let Action::Import(kept) = &task.action {
        if !agreed {
            return Err("An import changes the database and needs to be confirmed".to_owned());
        }
        return import_rows(task, kept, active, cancel, line);
    }
    script(task, active, agreed, cancel, line)
}

struct Lines<'a> {
    statements: Connection<'a>,
    agreed: bool,
    cancel: &'a AtomicBool,
}

impl Host for Lines<'_> {
    fn confirm(&mut self, _: &[Risk]) -> bool {
        self.agreed
    }

    fn execute(&mut self, sql: &str) -> Outcome {
        let cancel = self.cancel;
        self.statements
            .execute(sql, &move || cancel.load(Ordering::Relaxed), &mut |_| {})
    }

    fn echo(&mut self, _: &str) {}

    fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }
}

/// The script runs on a session of its own, which stops at the first failure. With manual commit
/// it is committed only when every statement ran.
fn script(
    task: &Task,
    active: &Active,
    agreed: bool,
    cancel: &AtomicBool,
    line: &mut dyn FnMut(&str),
) -> Result<(), String> {
    let text = match &task.action {
        Action::Sql { sql } => sql.clone(),
        Action::Script { file } => {
            fs::read_to_string(file).map_err(|error| format!("{}: {error}", file.display()))?
        }
        _ => return Err("The task has no script".to_owned()),
    };
    let dialect = active.driver.dialect.unwrap_or(bobr_sql::Dialect::Basic);
    let splitter = Splitter::new(dialect, Options::default());
    let runner = Runner {
        splitter: &splitter,
        dialect,
        settings: Settings::default(),
    };
    let session = Own::open(task, active)?;
    let mut host = Lines {
        statements: session.statements(),
        agreed,
        cancel,
    };
    let report = runner.run(&text, &Target::Script, &mut Variables::default(), &mut host);
    for (number, step) in report.steps.iter().enumerate() {
        let number = number + 1;
        match &step.status {
            Status::Completed { updated } => match updated {
                Some(count) => line(&format!("{number}: rows changed: {count}")),
                None => line(&format!("{number}: done")),
            },
            Status::Failed(failure) => return Err(format!("{number}: {}", failure.message)),
            Status::Unknown(message) => {
                return Err(format!(
                    "The connection was lost, a statement may have run: {message}"
                ));
            }
            _ => {}
        }
    }
    if cancel.load(Ordering::Relaxed) {
        return Err("Canceled".to_owned());
    }
    if report.stopped == Some(Stop::Declined) {
        return Err(
            "Not run: a statement drops or changes much, or has parameters without values"
                .to_owned(),
        );
    }
    if !active.behavior.auto_commit {
        commit(active, session.session)?;
    }
    Ok(())
}

/// Reads the statement page by page on a session of its own and writes the files.
fn export_rows(
    task: &Task,
    kept: &Kept,
    active: &Active,
    cancel: &AtomicBool,
    line: &mut dyn FnMut(&str),
) -> Result<(), String> {
    let database = match task.database.as_str() {
        "" => active.database(),
        named => named.to_owned(),
    };
    let variables = [
        ("datasource", active.name.clone()),
        ("catalog", database),
        ("project", active.project.clone()),
    ];
    let job = export::job_of(kept, Scope::Query, false, &variables)?;
    let session = Own::open(task, active)?;
    let mut connection = session.statements();
    let canceled = || cancel.load(Ordering::Relaxed);
    // the driver of PostgreSQL reads page by page only in a transaction
    let auto_commit = active.behavior.auto_commit;
    if auto_commit {
        transaction_of(&mut connection, false)?;
    }
    let progress = Progress::default();
    let mut tables = vec![(kept.name.clone(), kept.sql.clone(), job.path.clone())];
    tables.extend(
        job.also
            .iter()
            .map(|also| (also.table.clone(), also.sql.clone(), also.path.clone())),
    );
    let mut failed = None;
    for (table, sql, path) in tables {
        if canceled() {
            break;
        }
        let written = export::Query::start(&mut connection, sql, &canceled)
            .map_err(|error| error.to_string())
            .and_then(|mut query| {
                let mut next = job.clone();
                next.path = path;
                if let Written::Other { context, .. } = &mut next.format {
                    context.table.clone_from(&table);
                    context.json_columns = query.json.clone();
                }
                let written = export::written_by(&next, &mut query, &progress, &canceled);
                query.close();
                written
            });
        match written {
            Ok(said) => line(&said),
            // one table which fails does not stop the others
            Err(why) => {
                line(&format!("{table}: {why}"));
                failed = Some(why);
            }
        }
    }
    // a function which the statement called may have written
    if auto_commit {
        transaction_of(&mut connection, true)?;
    } else {
        commit(active, session.session)?;
    }
    match failed {
        _ if canceled() => Err("Canceled".to_owned()),
        Some(why) => Err(why),
        None => Ok(()),
    }
}

/// Loads the file on a session of its own.
fn import_rows(
    task: &Task,
    kept: &import::Kept,
    active: &Active,
    cancel: &AtomicBool,
    line: &mut dyn FnMut(&str),
) -> Result<(), String> {
    let mut job = import::job_of(kept)?;
    let session = Own::open(task, active)?;
    let mut connection = session.statements();
    let plan = import::loaded((*job.plan).clone(), job.load, &mut connection)?;
    job.plan = Arc::new(plan);
    let canceled = || cancel.load(Ordering::Relaxed);
    let said = import::written_by(&job, &mut connection, &Progress::default(), &canceled)?;
    line(&said);
    Ok(())
}

fn transaction_of(connection: &mut Connection<'_>, auto_commit: bool) -> Result<(), String> {
    connection
        .transaction(Transaction::AutoCommit(auto_commit))
        .map_err(|fault| format!("{fault:?}"))
}

fn commit(active: &Active, session: Session) -> Result<(), String> {
    transaction(
        &active.worker,
        session,
        Transaction::Commit,
        Duration::from_secs(60),
    )
    .map_err(|_| "The commit failed".to_owned())
}

/// A session which is closed with the value.
struct Own<'a> {
    active: &'a Active,
    session: Session,
}

impl<'a> Own<'a> {
    fn open(task: &Task, active: &'a Active) -> Result<Self, String> {
        let database = (!task.database.is_empty()).then_some(task.database.as_str());
        Ok(Self {
            active,
            session: active.own_session(database)?,
        })
    }

    fn statements(&self) -> Connection<'a> {
        let dialect = self
            .active
            .driver
            .dialect
            .unwrap_or(bobr_sql::Dialect::Basic);
        Connection {
            worker: &self.active.worker,
            session: self.session,
            generation: self.active.generation,
            operation: 0,
            grammar: Grammar::from(dialect),
            page_rows: 1000,
        }
    }
}

impl Drop for Own<'_> {
    fn drop(&mut self) {
        let close = |request, session| Message::Disconnect { request, session };
        if let Ok(mut request) = self.active.worker.on(self.session, close) {
            _ = request.next_timeout(TIMEOUT);
        }
    }
}
