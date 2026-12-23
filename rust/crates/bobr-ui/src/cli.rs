//! The client without a window: saved connections, and scripts whose results go to the standard
//! output or to files. No part of the interface is started, so it works without a display.
//!
//! Passwords come only from the credential store of the system, where the client keeps them; they
//! are never read from arguments, variables or files, and nothing is asked on the terminal.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use bobr_jdbc::execution::{Event, Transaction, transaction};
use bobr_jdbc::script::Connection;
use bobr_providers::DriverRegistry;
use bobr_sql::analysis::Grammar;
use bobr_sql::script::{
    ErrorHandling, Host, Outcome, Risk, Runner, Settings, Status, Stop, Target, Variables,
};
use bobr_sql::{Options as SplitOptions, Splitter};
use bobr_transfer::csv::{CsvExport, ExportOptions};
use bobr_transfer::formats::{self, Context, Kind};
use bobr_transfer::{Column, Destination, Format, Options, run};
use bobr_workspace::behavior::{Behavior, Event as Moment};

use crate::connection::events::{self, Hooks};
use crate::connection::{self, Active, Java, Profile};
use crate::layout::data::Data;
use crate::tasks::saved::Store;
use crate::transfer::export::Query;

const HELP: &str = "\
bobr-cli [--data <directory>] <command>

  help                 this text
  connections          the saved connections: project, name, driver
  drivers              the drivers of the client
  run -c <connection>  runs a script on a saved connection
  task [<name>]        lists the saved tasks, or runs one; a restore and a script which
                       drops or changes much need --yes

Options of run:
  -c, --connection <name or id>
  -p, --project <name>       when two projects have a connection of this name
  -f, --file <script.sql>    the script; without -f and -e it is read from the standard input
  -e, --execute <sql>        the script as an argument
  -o, --out <file>           results go to this file, the second one to <name>_2 and so on;
                             without it to the standard output
      --format <name>        csv (default), tsv, sql, json, xml, html, markdown, txt, dbunit,
                             sourcecode or xlsx
      --set <name>=<value>   a setting of the format; for csv and tsv only delimiter
      --replace              files which exist are replaced
      --continue-on-error    the statements after a failed one still run
      --yes                  do not stop at a statement which drops or changes much
      --commit               commit at the end on a connection with manual commit

The password of a connection is the one saved in the credential store of the system.
Commands of connection events run when they were allowed in the window.
Java and the worker: JAVA_HOME, BOBR_JDBC_WORKER, BOBR_JDBC_DRIVERS.

Exit codes: 0 done, 1 a statement failed, 2 wrong arguments, 3 no such connection,
4 not connected, 5 a statement needs --yes or values, 6 a result could not be written,
130 interrupted.";

/// What went wrong, as the exit code says it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Code {
    Sql = 1,
    Usage = 2,
    NoConnection = 3,
    NotConnected = 4,
    Refused = 5,
    Output = 6,
    Interrupted = 130,
}

struct Failed(Code, String);

fn usage(message: impl Into<String>) -> Failed {
    Failed(Code::Usage, message.into())
}

/// Runs the command of `args`, the program name left out.
pub fn main(args: impl Iterator<Item = OsString>) -> ExitCode {
    match command(args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(Failed(code, message)) => {
            eprintln!("bobr-cli: {message}");
            ExitCode::from(code as u8)
        }
    }
}

#[derive(Default)]
struct Run {
    connection: Option<String>,
    project: Option<String>,
    file: Option<PathBuf>,
    sql: Option<String>,
    out: Option<PathBuf>,
    format: Option<String>,
    set: BTreeMap<String, String>,
    replace: bool,
    continue_on_error: bool,
    yes: bool,
    commit: bool,
}

fn command(mut args: impl Iterator<Item = OsString>) -> Result<(), Failed> {
    let mut root = None;
    let mut name = None;
    let mut wanted = None;
    let mut run = Run::default();
    while let Some(arg) = args.next() {
        let text = arg.to_string_lossy().into_owned();
        let mut value = || {
            args.next()
                .ok_or_else(|| usage(format!("{text} needs a value")))
        };
        let string = |value: OsString| {
            value
                .into_string()
                .map_err(|_| usage(format!("{text}: not a text")))
        };
        match text.as_str() {
            "-h" | "--help" => name = Some("help".to_owned()),
            "--data" => root = Some(PathBuf::from(value()?)),
            "-c" | "--connection" => run.connection = Some(string(value()?)?),
            "-p" | "--project" => run.project = Some(string(value()?)?),
            "-f" | "--file" => run.file = Some(value()?.into()),
            "-e" | "--execute" => run.sql = Some(string(value()?)?),
            "-o" | "--out" => run.out = Some(value()?.into()),
            "--format" => run.format = Some(string(value()?)?),
            "--set" => {
                let pair = string(value()?)?;
                let (name, value) = pair
                    .split_once('=')
                    .ok_or_else(|| usage("--set takes name=value"))?;
                run.set.insert(name.to_owned(), value.to_owned());
            }
            "--replace" => run.replace = true,
            "--continue-on-error" => run.continue_on_error = true,
            "--yes" => run.yes = true,
            "--commit" => run.commit = true,
            _ if name.is_none() && !text.starts_with('-') => name = Some(text.clone()),
            _ if name.as_deref() == Some("task") && wanted.is_none() && !text.starts_with('-') => {
                wanted = Some(text.clone())
            }
            // the argument is not repeated: it may be a password given in vain
            _ => return Err(usage("unknown argument, see bobr-cli help")),
        }
    }
    let name = name.ok_or_else(|| usage("no command, see bobr-cli help"))?;
    match name.as_str() {
        "help" => print(HELP),
        "drivers" => {
            let drivers = DriverRegistry::built_in();
            let lines: Vec<_> = drivers
                .iter()
                .map(|driver| format!("{}\t{}", driver.id, driver.label))
                .collect();
            print(&lines.join("\n"))
        }
        "connections" => {
            let data = open(root)?;
            let lines: Vec<_> = data
                .profiles()
                .iter()
                .map(|p| format!("{}\t{}\t{}", p.project, p.name, p.driver))
                .collect();
            print(&lines.join("\n"))
        }
        "run" => script(&open(root)?, &run),
        "task" => task(&open(root)?, wanted.as_deref(), run.yes),
        _ => Err(usage("unknown command, see bobr-cli help")),
    }
}

/// A closed pipe, as of `head`, is not a failure.
fn print(text: &str) -> Result<(), Failed> {
    match writeln!(std::io::stdout(), "{text}") {
        Err(error) if error.kind() != std::io::ErrorKind::BrokenPipe => {
            Err(Failed(Code::Output, error.to_string()))
        }
        _ => Ok(()),
    }
}

fn open(root: Option<PathBuf>) -> Result<Data, Failed> {
    let root = root
        .or_else(Data::default_root)
        .ok_or_else(|| usage("no home directory, pass --data <directory>"))?;
    // a mistyped directory must not be made and then found empty
    if !root.is_dir() {
        return Err(usage(format!("no data directory {}", root.display())));
    }
    Data::open(root).map_err(|error| usage(error.to_string()))
}

fn choose(profiles: Vec<Profile>, run: &Run) -> Result<Profile, Failed> {
    let wanted = run
        .connection
        .as_deref()
        .ok_or_else(|| usage("run needs --connection"))?;
    let mut found: Vec<_> = profiles
        .into_iter()
        .filter(|p| run.project.as_ref().is_none_or(|x| *x == p.project))
        .filter(|p| p.id == wanted || p.name == wanted)
        .collect();
    match found.len() {
        1 => Ok(found.remove(0)),
        0 => Err(Failed(
            Code::NoConnection,
            format!("no connection {wanted}"),
        )),
        _ => Err(Failed(
            Code::NoConnection,
            format!("{wanted} is the name of several connections, give --project or the id"),
        )),
    }
}

/// How results are written.
enum Form {
    Csv(ExportOptions),
    Other(Kind),
}

impl Form {
    fn read(run: &Run) -> Result<Self, Failed> {
        let name = run.format.as_deref().unwrap_or("csv");
        if name == "csv" || name == "tsv" {
            let mut options = ExportOptions::default();
            if name == "tsv" {
                options.delimiter = "\t".to_owned();
            }
            for (key, value) in &run.set {
                if key != "delimiter" {
                    return Err(usage("csv and tsv have only the setting delimiter"));
                }
                options.delimiter = value.clone();
            }
            return Ok(Form::Csv(options));
        }
        [
            ("sql", Kind::Sql),
            ("json", Kind::Json),
            ("xml", Kind::Xml),
            ("html", Kind::Html),
            ("markdown", Kind::Markdown),
            ("txt", Kind::Txt),
            ("dbunit", Kind::DbUnit),
            ("sourcecode", Kind::SourceCode),
            ("xlsx", Kind::Xlsx),
        ]
        .into_iter()
        .find(|(id, _)| *id == name)
        .map(|(_, kind)| Form::Other(kind))
        .ok_or_else(|| usage(format!("no format {name}")))
    }

    fn format(&self, run: &Run, json: Vec<usize>) -> Result<Box<dyn Format>, bobr_core::Error> {
        Ok(match self {
            Form::Csv(options) => Box::new(CsvExport::new(options.clone())?),
            Form::Other(kind) => formats::create(
                *kind,
                &run.set,
                Context {
                    schema: None,
                    table: "result".to_owned(),
                    json_columns: json,
                    encoding: encoding_rs::UTF_8,
                },
            )?,
        })
    }
}

/// `out.csv`, then `out_2.csv`, `out_3.csv`.
fn numbered(path: &Path, number: u32) -> PathBuf {
    if number == 1 {
        return path.to_owned();
    }
    let mut name = path.file_stem().unwrap_or_default().to_owned();
    name.push(format!("_{number}"));
    if let Some(extension) = path.extension() {
        name.push(".");
        name.push(extension);
    }
    path.with_file_name(name)
}

/// The command line as the host of the script runner.
struct Terminal<'a> {
    statements: Connection<'a>,
    run: &'a Run,
    form: Form,
    interrupted: &'a AtomicBool,
    results: u32,
    /// Why a result was not written; the script stops there.
    output: Option<String>,
}

impl Host for Terminal<'_> {
    fn confirm(&mut self, _: &[Risk]) -> bool {
        self.run.yes
    }

    fn execute(&mut self, sql: &str) -> Outcome {
        let mut columns = Vec::new();
        let mut json = Vec::new();
        let mut rows = Vec::new();
        let interrupted = self.interrupted;
        let canceled = move || interrupted.load(Ordering::Relaxed);
        let (outcome, open) =
            self.statements
                .execute_whole(sql, &canceled, &mut |event| match event {
                    Event::Columns(found) => {
                        json = (0..found.len())
                            .filter(|&i| found[i].type_name.to_ascii_lowercase().contains("json"))
                            .collect();
                        columns = found.into_iter().map(|c| Column { name: c.name }).collect();
                    }
                    Event::Rows(page) => rows.extend(page),
                    Event::Warnings(warnings) => {
                        for warning in warnings.0 {
                            eprintln!("{warning}");
                        }
                    }
                    _ => {}
                });
        if !matches!(outcome, Outcome::Completed { .. }) || columns.is_empty() {
            if let Some(mut open) = open {
                open.close();
            }
            return outcome;
        }
        self.results += 1;
        let mut source = Query::resume(sql.to_owned(), columns, rows, open, &canceled);
        let written = self.form.format(self.run, json).and_then(|mut format| {
            let options = Options {
                replace: self.run.replace,
                ..Default::default()
            };
            let mut stdout = std::io::stdout().lock();
            let destination = match &self.run.out {
                Some(path) => Destination::File(numbered(path, self.results)),
                None => Destination::Stream(&mut stdout),
            };
            run(
                &mut source,
                format.as_mut(),
                destination,
                &options,
                &canceled,
                &mut |_| {},
            )
            .map_err(|failed| failed.error)
        });
        source.close();
        match written {
            Ok(_) => outcome,
            Err(_) if canceled() => Outcome::Canceled,
            Err(error) => {
                self.output = Some(error.to_string());
                outcome
            }
        }
    }

    fn echo(&mut self, text: &str) {
        eprintln!("{text}");
    }

    fn cancelled(&self) -> bool {
        self.interrupted.load(Ordering::Relaxed) || self.output.is_some()
    }
}

fn script(data: &Data, run: &Run) -> Result<(), Failed> {
    let mut profile = choose(data.profiles(), run)?;
    let form = Form::read(run)?;
    // a wrong setting is told before anything is run
    form.format(run, Vec::new())
        .map_err(|error| usage(error.to_string()))?;
    let text = match (&run.sql, &run.file) {
        (Some(_), Some(_)) => return Err(usage("give --execute or --file, not both")),
        (Some(sql), None) => sql.clone(),
        (None, Some(file)) => std::fs::read_to_string(file)
            .map_err(|error| usage(format!("{}: {error}", file.display())))?,
        (None, None) => {
            let mut text = String::new();
            std::io::stdin()
                .read_to_string(&mut text)
                .map_err(|error| usage(format!("standard input: {error}")))?;
            text
        }
    };

    let interrupted = interrupts()?;
    let behavior = profile.behavior.clone();
    connected(data, &mut profile, |active| {
        execute(active, &behavior, run, form, &text, &interrupted)
    })
}

/// Set by Ctrl+C.
fn interrupts() -> Result<Arc<AtomicBool>, Failed> {
    let interrupted = Arc::new(AtomicBool::new(false));
    // a second Ctrl+C ends the program when the first one is not answered
    for signal in [signal_hook::consts::SIGINT, signal_hook::consts::SIGTERM] {
        signal_hook::flag::register_conditional_shutdown(signal, 130, interrupted.clone())
            .and_then(|_| signal_hook::flag::register(signal, interrupted.clone()))
            .map_err(|error| usage(error.to_string()))?;
    }
    Ok(interrupted)
}

/// Lists the saved tasks, or runs the one of `name`.
fn task(data: &Data, name: Option<&str>, agreed: bool) -> Result<(), Failed> {
    let store = Store::new(data.root());
    let tasks = store.tasks().map_err(usage)?;
    let Some(name) = name else {
        let names: Vec<_> = tasks.iter().map(|task| task.name.as_str()).collect();
        return print(&names.join("\n"));
    };
    let task = tasks
        .iter()
        .find(|task| task.name == name)
        .ok_or_else(|| usage("no task of this name"))?;
    let mut profile = data
        .profiles()
        .into_iter()
        .find(|p| p.project == task.project && p.id == task.connection)
        .ok_or_else(|| Failed(Code::NoConnection, "the connection is gone".to_owned()))?;
    let interrupted = interrupts()?;
    connected(data, &mut profile, |active| {
        let result = store.run(task, active, agreed, &interrupted, &mut |line| {
            eprintln!("{line}")
        });
        result.map_err(|message| {
            let code = match interrupted.load(Ordering::Relaxed) {
                true => Code::Interrupted,
                false => Code::Sql,
            };
            Failed(code, message)
        })
    })
}

/// Opens the connection of `profile`, runs `then` on it and closes it again.
fn connected(
    data: &Data,
    profile: &mut Profile,
    then: impl FnOnce(&Active) -> Result<(), Failed>,
) -> Result<(), Failed> {
    // without a credential store the connection is tried without a password
    let saved = connection::model::Saved::open(data.root(), bobr_credentials::system_store())
        .map_err(|error| Failed(Code::NotConnected, error.to_string()))?;
    saved.unlock(profile);
    let password = saved.password(&profile.id);
    // the commands of the connection run as in the window, after they were allowed there
    if !events::unapproved(data.root(), profile).is_empty() {
        return Err(Failed(
            Code::Refused,
            "the connection runs commands which are not allowed yet: connect once in Bobr"
                .to_owned(),
        ));
    }
    let mut hooks = Hooks::new(profile);
    let said = |lines: Vec<String>| lines.iter().for_each(|line| eprintln!("{line}"));
    said(hooks.run(Moment::BeforeConnect));
    let java = Java::from_environment(data.root());
    match connection::open(&java, profile, password, 1) {
        Ok(active) => {
            said(hooks.run(Moment::AfterConnect));
            let result = then(&active);
            said(hooks.run(Moment::BeforeDisconnect));
            drop(active);
            hooks.stop();
            said(hooks.run(Moment::AfterDisconnect));
            result
        }
        Err(message) => {
            hooks.stop();
            Err(Failed(Code::NotConnected, message))
        }
    }
}

/// Runs the script on the open connection.
fn execute(
    active: &Active,
    behavior: &Behavior,
    run: &Run,
    form: Form,
    text: &str,
    interrupted: &AtomicBool,
) -> Result<(), Failed> {
    if interrupted.load(Ordering::Relaxed) {
        return Err(Failed(Code::Interrupted, "interrupted".to_owned()));
    }

    let dialect = active.driver.dialect.unwrap_or(bobr_sql::Dialect::Basic);
    let splitter = Splitter::new(dialect, SplitOptions::default());
    let runner = Runner {
        splitter: &splitter,
        dialect,
        settings: Settings {
            errors: match run.continue_on_error {
                true => ErrorHandling::Ignore,
                false => ErrorHandling::StopRollback,
            },
            ..Default::default()
        },
    };
    let mut terminal = Terminal {
        statements: Connection {
            worker: &active.worker,
            session: active.session,
            generation: active.generation,
            operation: 0,
            grammar: Grammar::from(dialect),
            page_rows: 1000,
        },
        run,
        form,
        interrupted,
        results: 0,
        output: None,
    };
    let report = runner.run(
        text,
        &Target::Script,
        &mut Variables::default(),
        &mut terminal,
    );

    let mut failed = None;
    for step in &report.steps {
        match &step.status {
            Status::Completed {
                updated: Some(count),
            } => eprintln!("rows changed: {count}"),
            Status::Failed(failure) => {
                let line = line_of(text, failure.position.unwrap_or(step.at.start));
                eprintln!("line {line}: {}", failure.message);
                failed = Some(Failed(Code::Sql, "a statement failed".to_owned()));
            }
            Status::Unknown(message) => {
                failed = Some(Failed(
                    Code::Sql,
                    format!("the connection was lost, a statement may have run: {message}"),
                ));
            }
            _ => {}
        }
    }
    if let Some(message) = terminal.output {
        return Err(Failed(Code::Output, message));
    }
    if interrupted.load(Ordering::Relaxed) {
        return Err(Failed(Code::Interrupted, "interrupted".to_owned()));
    }
    if report.stopped == Some(Stop::Declined) {
        return Err(Failed(
            Code::Refused,
            "nothing more is run: a statement drops or changes much (--yes), \
             or has parameters without values"
                .to_owned(),
        ));
    }
    if !behavior.auto_commit {
        if run.commit && failed.is_none() {
            let wait = Duration::from_secs(60);
            transaction(&active.worker, active.session, Transaction::Commit, wait)
                .map_err(|_| Failed(Code::Sql, "the commit failed".to_owned()))?;
        } else {
            eprintln!("bobr-cli: manual commit: what the script did not commit is rolled back");
        }
    }
    match failed {
        Some(failed) => Err(failed),
        None => Ok(()),
    }
}

/// The line of a position in UTF-16 code units, from 1.
fn line_of(text: &str, position: usize) -> usize {
    1 + text
        .encode_utf16()
        .take(position)
        .filter(|&unit| unit == u16::from(b'\n'))
        .count()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn further_results_go_to_numbered_files() {
        let path = Path::new("/tmp/out.csv");
        assert_eq!(numbered(path, 1), path);
        assert_eq!(numbered(path, 3), Path::new("/tmp/out_3.csv"));
        assert_eq!(numbered(Path::new("out"), 2), Path::new("out_2"));
    }

    #[test]
    fn a_line_is_counted_in_utf16() {
        assert_eq!(line_of("😀\nb\nc", 3), 2);
        assert_eq!(line_of("a", 0), 1);
    }
}
