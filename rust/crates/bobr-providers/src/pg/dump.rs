//! Backup and restore with the programs of PostgreSQL: `pg_dump`, `pg_restore` and `psql`.
//!
//! The password goes to the program in its environment, never in its arguments. A restore runs
//! in one transaction, so a failed or canceled one leaves the database as it was. One backup
//! file and one database take one job at a time.

use std::collections::{BTreeSet, VecDeque};
use std::ffi::OsString;
use std::fs;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError, mpsc};
use std::thread;
use std::time::Duration;

use bobr_core::{Error, ErrorCode};
use bobr_jdbc::supervisor::{Session, Supervisor};

use super::rows;
use crate::{Password, Settings};

/// Lines of a failed program which its error repeats.
const LAST_LINES: usize = 12;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    /// The compressed archive of `pg_restore`.
    Custom,
    /// SQL for `psql`.
    Plain,
    Tar,
    Directory,
}

impl Format {
    fn argument(self) -> &'static str {
        match self {
            Format::Custom => "--format=custom",
            Format::Plain => "--format=plain",
            Format::Tar => "--format=tar",
            Format::Directory => "--format=directory",
        }
    }
}

/// Where the programs connect to.
#[derive(Debug, Clone)]
pub struct Server {
    host: String,
    port: Option<String>,
    user: Option<String>,
    password: Option<Password>,
    /// SSL settings as the variables of libpq.
    ssl: Vec<(&'static str, String)>,
}

fn invalid(message: impl Into<String>) -> Error {
    Error::new(ErrorCode::InvalidArgument, message.into())
}

impl Server {
    pub fn new(settings: &Settings, password: Option<&Password>) -> Result<Self, Error> {
        let given = |value: &Option<String>| value.clone().filter(|v| !v.is_empty());
        let host = given(&settings.host)
            .ok_or_else(|| invalid("Give host and port: a connection by address is not enough"))?;
        let property = |name: &str| {
            let found = settings.properties.iter().find(|(key, _)| key == name);
            found.map(|(_, value)| value.clone())
        };
        let variables = [
            ("sslmode", "PGSSLMODE"),
            ("sslrootcert", "PGSSLROOTCERT"),
            ("options", "PGOPTIONS"),
            ("sslcert", "PGSSLCERT"),
            ("sslkey", "PGSSLKEY"),
        ]
        .into_iter()
        .filter_map(|(name, variable)| Some((variable, property(name)?)))
        .collect();
        Ok(Self {
            host,
            port: given(&settings.port),
            user: given(&settings.user),
            password: password.cloned(),
            ssl: variables,
        })
    }

    pub fn name(&self) -> String {
        format!("{}:{}", self.host, self.port.as_deref().unwrap_or("5432"))
    }

    fn environment(&self, command: &mut Command) {
        // what the shell of the user has set would send the program elsewhere
        for name in [
            "PGSERVICE",
            "PGHOSTADDR",
            "PGDATABASE",
            "PGPASSWORD",
            "PGOPTIONS",
        ] {
            command.env_remove(name);
        }
        command
            .env("PGHOST", &self.host)
            .env("PGCONNECT_TIMEOUT", "30");
        if let Some(port) = &self.port {
            command.env("PGPORT", port);
        }
        if let Some(user) = &self.user {
            command.env("PGUSER", user);
        }
        if let Some(Password(password)) = &self.password {
            command.env("PGPASSWORD", password);
        }
        for (variable, value) in &self.ssl {
            command.env(variable, value);
        }
    }
}

/// What to do. Every path is absolute.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Job {
    Backup {
        database: String,
        path: PathBuf,
        format: Format,
        schema_only: bool,
        data_only: bool,
        /// Only these schemas, by their exact names; all when empty.
        schemas: Vec<String>,
        /// Only these tables, each as `schema.table` or `table`; all when empty.
        tables: Vec<String>,
    },
    /// Every database of the server with its roles and tablespaces, as one script.
    BackupAll {
        /// The database `pg_dumpall` connects to first.
        database: String,
        path: PathBuf,
        /// Roles and tablespaces alone.
        globals_only: bool,
    },
    /// The format of the file says which program restores it.
    Restore {
        database: String,
        path: PathBuf,
        /// Drop the objects of the archive first.
        clean: bool,
    },
}

impl Job {
    pub fn database(&self) -> &str {
        match self {
            Job::Backup { database, .. }
            | Job::BackupAll { database, .. }
            | Job::Restore { database, .. } => database,
        }
    }

    pub fn path(&self) -> &Path {
        match self {
            Job::Backup { path, .. } | Job::BackupAll { path, .. } | Job::Restore { path, .. } => {
                path
            }
        }
    }

    /// The name of the program which does it.
    pub fn program(&self) -> Result<&'static str, Error> {
        match self {
            Job::Backup { .. } => Ok("pg_dump"),
            Job::BackupAll { .. } => Ok("pg_dumpall"),
            Job::Restore { path, .. } => Ok(if archive(path)? { "pg_restore" } else { "psql" }),
        }
    }

    fn arguments(&self, program: &str) -> Vec<OsString> {
        // a name with `=` would be read as a whole connection text
        let database = self.database().replace('\\', "\\\\").replace('\'', "\\'");
        let database: OsString = format!("--dbname=dbname='{database}'").into();
        let file = |option: &str| {
            let mut argument = OsString::from(option);
            argument.push(self.path());
            argument
        };
        let mut arguments: Vec<OsString> = vec!["--no-password".into(), database];
        match self {
            Job::Backup {
                format,
                schema_only,
                data_only,
                schemas,
                tables,
                ..
            } => {
                arguments.extend([
                    "--verbose".into(),
                    format.argument().into(),
                    file("--file="),
                ]);
                if *schema_only {
                    arguments.push("--schema-only".into());
                }
                if *data_only {
                    arguments.push("--data-only".into());
                }
                arguments.extend(
                    schemas
                        .iter()
                        .map(|schema| format!("--schema={}", exact(schema)).into()),
                );
                arguments.extend(tables.iter().map(|table| {
                    let parts: Vec<String> = table.split('.').map(exact).collect();
                    format!("--table={}", parts.join(".")).into()
                }));
            }
            Job::BackupAll { globals_only, .. } => {
                arguments.extend(["--verbose".into(), file("--file=")]);
                if *globals_only {
                    arguments.push("--globals-only".into());
                }
            }
            Job::Restore { clean, .. } if program == "pg_restore" => {
                arguments.extend([
                    "--verbose".into(),
                    "--single-transaction".into(),
                    "--exit-on-error".into(),
                ]);
                if *clean {
                    arguments.extend(["--clean".into(), "--if-exists".into()]);
                }
                arguments.push(self.path().into());
            }
            Job::Restore { .. } => arguments.extend([
                "--no-psqlrc".into(),
                "--echo-errors".into(),
                "--set=ON_ERROR_STOP=1".into(),
                "--single-transaction".into(),
                file("--file="),
            ]),
        }
        arguments
    }
}

/// A name as a pattern of `pg_dump` which matches only it.
fn exact(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

/// Whether the file is an archive for `pg_restore` and not a script.
fn archive(path: &Path) -> Result<bool, Error> {
    if path.is_dir() {
        return Ok(true);
    }
    let unread = |error: std::io::Error| invalid(format!("The file cannot be read: {error}"));
    let mut start = Vec::new();
    fs::File::open(path)
        .and_then(|file| file.take(512).read_to_end(&mut start))
        .map_err(unread)?;
    // the mark of a custom archive, and of a tar one at its fixed place
    Ok(start.starts_with(b"PGDMP") || start.get(257..262) == Some(b"ustar"))
}

/// The folders which may hold the programs: the given one, those of `PATH`, then the usual ones
/// of Linux and macOS, newer versions first. An application of macOS gets a short `PATH`.
fn folders(chosen: Option<&Path>) -> Vec<PathBuf> {
    if let Some(folder) = chosen {
        return vec![folder.to_path_buf()];
    }
    let mut folders: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|path| std::env::split_paths(&path).collect())
        .unwrap_or_default();
    for (parent, prefix) in [
        ("/usr/lib/postgresql", ""),
        ("/opt/homebrew/opt", "postgresql@"),
        ("/usr/local/opt", "postgresql@"),
    ] {
        let entries = fs::read_dir(parent).into_iter().flatten().flatten();
        let mut found: Vec<(u32, PathBuf)> = entries
            .filter_map(|entry| {
                let name = entry.file_name().into_string().ok()?;
                let version = name.strip_prefix(prefix)?.parse().ok()?;
                Some((version, entry.path().join("bin")))
            })
            .collect();
        found.sort_by(|a, b| b.cmp(a));
        folders.extend(found.into_iter().map(|(_, folder)| folder));
    }
    folders.extend(
        [
            "/opt/homebrew/opt/libpq/bin",
            "/usr/local/opt/libpq/bin",
            "/opt/homebrew/bin",
            "/usr/local/bin",
            "/Applications/Postgres.app/Contents/Versions/latest/bin",
        ]
        .map(PathBuf::from),
    );
    folders
}

/// The major version which `program --version` names.
fn major_of(path: &Path) -> Option<u32> {
    let output = Command::new(path).arg("--version").output().ok()?;
    let text = String::from_utf8(output.stdout).ok()?;
    let version = text
        .split_whitespace()
        .find(|word| word.starts_with(|c: char| c.is_ascii_digit()))?;
    version
        .split(|c: char| !c.is_ascii_digit())
        .next()?
        .parse()
        .ok()
}

/// The program `name` of at least the major version `needed`.
pub fn find_program(name: &str, chosen: Option<&Path>, needed: u32) -> Result<PathBuf, Error> {
    let mut older = None;
    for folder in folders(chosen) {
        let path = folder.join(name);
        if !path.is_file() {
            continue;
        }
        match major_of(&path) {
            Some(major) if major >= needed => return Ok(path),
            Some(major) => older = older.max(Some(major)),
            None => {}
        }
    }
    Err(invalid(match older {
        Some(major) => format!("{name} is version {major}, the server needs {needed} or newer"),
        None => format!("{name} is not found. Install the client programs of PostgreSQL"),
    }))
}

/// The major version of the server, which `pg_dump` must not be older than.
pub fn server_major(
    worker: &Supervisor,
    session: Session,
    timeout: Duration,
) -> Result<u32, Error> {
    let sql = "select current_setting('server_version_num')".to_owned();
    let found = rows::run(worker, session, sql, timeout).map_err(super::plan::error_of)?;
    let number = found.rows.first().and_then(|row| rows::text(row.first()?));
    let number: Option<u32> = number.and_then(|text| text.parse().ok());
    number
        .map(|number| number / 10_000)
        .ok_or_else(|| Error::new(ErrorCode::Database, "The server did not name its version"))
}

static RUNNING: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

/// Holds the file or the database of a job while it runs.
struct Claim(String);

impl Claim {
    fn take(key: String) -> Result<Self, Error> {
        let mut running = RUNNING.lock().unwrap_or_else(PoisonError::into_inner);
        if !running.insert(key.clone()) {
            return Err(invalid("This job is running already"));
        }
        Ok(Self(key))
    }
}

impl Drop for Claim {
    fn drop(&mut self) {
        let mut running = RUNNING.lock().unwrap_or_else(PoisonError::into_inner);
        running.remove(&self.0);
    }
}

/// Runs the job and waits for it. Blocks. `needed` is the major version of the server, which
/// `pg_dump` must not be older than. `line` takes what the program says; it may quote data, so
/// it is for the screen only. Setting `cancel` ends the program.
pub fn run(
    job: &Job,
    server: &Server,
    needed: u32,
    chosen: Option<&Path>,
    cancel: &AtomicBool,
    line: &mut dyn FnMut(&str),
) -> Result<(), Error> {
    if !job.path().is_absolute() {
        return Err(invalid("Give the full path of the file"));
    }
    let program = job.program()?;
    let backup = matches!(job, Job::Backup { .. } | Job::BackupAll { .. });
    // nothing is written over
    if backup && job.path().exists() {
        return Err(invalid("The file exists already. Give a new name"));
    }
    let _claim = Claim::take(match job {
        Job::Backup { path, .. } | Job::BackupAll { path, .. } => {
            format!("file {}", path.display())
        }
        Job::Restore { database, .. } => format!("database {database} of {}", server.name()),
    })?;
    let path = find_program(program, chosen, if backup { needed } else { 0 })?;
    let mut command = Command::new(path);
    command
        .args(job.arguments(program))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    server.environment(&mut command);
    let failed = |what: String| Error::new(ErrorCode::Database, what);
    if cancel.load(Ordering::Relaxed) {
        return Err(failed("Canceled".to_owned()));
    }
    let mut child = command
        .spawn()
        .map_err(|error| failed(format!("{program} did not start: {error}")))?;
    let stderr = child.stderr.take();
    let (sender, receiver) = mpsc::channel();
    // a thread of its own, so that a quiet program can still be canceled
    thread::spawn(move || {
        let Some(stderr) = stderr else { return };
        for text in BufReader::new(stderr).split(b'\n') {
            let Ok(text) = text else { return };
            let text = String::from_utf8_lossy(&text).into_owned();
            if sender.send(text).is_err() {
                return;
            }
        }
    });
    let mut last = VecDeque::new();
    let mut said = |text: String| {
        line(&text);
        last.push_back(text);
        if last.len() > LAST_LINES {
            last.pop_front();
        }
    };
    let mut canceled = false;
    let status = loop {
        if !canceled && cancel.load(Ordering::Relaxed) {
            canceled = true;
            // an exit which has already happened is not an error
            _ = child.kill();
        }
        match receiver.recv_timeout(Duration::from_millis(50)) {
            Ok(text) => said(text),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => thread::sleep(Duration::from_millis(10)),
        }
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {}
            Err(error) => return Err(failed(format!("{program} was lost: {error}"))),
        }
    };
    while let Ok(text) = receiver.recv_timeout(Duration::from_millis(200)) {
        said(text);
    }
    if status.success() && !canceled {
        return Ok(());
    }
    // a part of a backup looks like a whole one
    if backup {
        let path = job.path();
        _ = if path.is_dir() {
            fs::remove_dir_all(path)
        } else {
            fs::remove_file(path)
        };
    }
    Err(failed(if canceled {
        "Canceled".to_owned()
    } else {
        let lines: Vec<String> = last.into();
        format!("{program} failed ({status}):\n{}", lines.join("\n"))
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn server() -> Server {
        let settings = Settings {
            host: Some("db".into()),
            user: Some("ann".into()),
            properties: vec![("sslmode".into(), "require".into())],
            ..Settings::default()
        };
        Server::new(&settings, Some(&Password("s3cret".into()))).unwrap()
    }

    #[test]
    fn the_password_goes_into_the_environment_only() {
        let job = Job::Backup {
            database: "a'b host=evil".into(),
            path: "/tmp/x".into(),
            format: Format::Custom,
            schema_only: true,
            data_only: false,
            schemas: vec!["Sales*".into()],
            tables: vec!["public.a\"b".into()],
        };
        let mut command = Command::new("pg_dump");
        command.args(job.arguments("pg_dump"));
        server().environment(&mut command);
        let arguments: Vec<_> = command.get_args().map(|a| a.to_string_lossy()).collect();
        assert!(arguments.contains(&"--dbname=dbname='a\\'b host=evil'".into()));
        assert!(!arguments.iter().any(|a| a.contains("s3cret")));
        // the names are not patterns
        assert!(arguments.contains(&"--schema=\"Sales*\"".into()));
        assert!(arguments.contains(&"--table=\"public\".\"a\"\"b\"".into()));
        let set: Vec<_> = command.get_envs().collect();
        assert!(set.contains(&("PGPASSWORD".as_ref(), Some("s3cret".as_ref()))));
        assert!(set.contains(&("PGSSLMODE".as_ref(), Some("require".as_ref()))));
        assert!(!format!("{:?}", server()).contains("s3cret"));
    }

    #[test]
    fn a_missing_or_old_program_is_said_before_anything_runs() {
        let empty = std::env::temp_dir().join("bobr-no-programs");
        let error = find_program("pg_dump", Some(&empty), 0).unwrap_err();
        assert!(error.to_string().contains("not found"), "{error}");
        let by_url = Settings {
            url: Some("jdbc:postgresql:db".into()),
            ..Settings::default()
        };
        assert!(Server::new(&by_url, None).is_err());
    }
}
