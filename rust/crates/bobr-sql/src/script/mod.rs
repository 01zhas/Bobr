//! Running a script: the statement, the selection or the whole text, with variables, parameters,
//! client commands, consent for dangerous statements and the rules of going on after an error.
//!
//! It is the part of `SQLScriptProcessor` and `SQLQueryJob` that does not depend on a database.
//! The caller sends statements and asks the user, through [`Host`]; the same runner serves the
//! editor, the terminal and the command line. Offsets are UTF-16 code units of the script.
//!
//! Nothing is sent after a cancel, and nothing is sent twice unless the user asks to retry a
//! statement that the database has refused. After a lost connection the run ends.

mod variables;

use std::ops::Range;

use crate::analysis::{Danger, Grammar, danger};
use crate::{Dialect, Element, Kind, Script, Splitter};

pub use variables::Variables;

/// What to run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    Script,
    /// The text between two offsets, read as a script of its own.
    Selection(Range<usize>),
    /// The statement at the cursor.
    Current(usize),
}

/// `SQLScriptErrorHandling`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ErrorHandling {
    #[default]
    StopRollback,
    StopCommit,
    Ignore,
}

/// `SQLScriptCommitType`, as far as it matters here.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CommitType {
    #[default]
    Autocommit,
    AtEnd,
    NoCommit,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Settings {
    pub errors: ErrorHandling,
    pub commit: CommitType,
    /// The connection type asks before anything that is not a `SELECT`.
    pub confirm_execute: bool,
}

/// A reason to ask before the first statement is sent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Risk {
    /// The statement in the script.
    pub at: Range<usize>,
    pub kind: RiskKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RiskKind {
    Danger(Danger),
    /// A quote, comment or block is still open, so where the statement ends is a guess.
    Unfinished,
}

/// The answer to the question of a connection that confirms every change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Consent {
    Yes,
    Skip,
    YesToAll,
    Cancel,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Values {
    /// One SQL literal for each name. An empty one stands for `NULL`.
    Given(Vec<String>),
    /// Send the markers as they are, now and for the rest of the run.
    Ignore,
    Cancel,
}

/// How one statement ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    Completed {
        updated: Option<u64>,
    },
    Failed(Failure),
    Canceled,
    /// The connection was lost: the database may or may not have done it.
    Unknown(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Failure {
    pub message: String,
    /// In characters of UTF-16 from the start of the sent text, and in the report from the start
    /// of the script.
    pub position: Option<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OnError {
    /// What [`ErrorHandling`] says.
    Default,
    Stop,
    Retry,
    Skip,
    SkipAll,
}

/// The editor, terminal or command line that runs the script.
pub trait Host {
    /// Asked once, before anything is sent. `false` sends nothing.
    fn confirm(&mut self, risks: &[Risk]) -> bool;

    /// Asked for each statement that changes data when [`Settings::confirm_execute`] is set.
    fn consent(&mut self, _sql: &str) -> Consent {
        Consent::Cancel
    }

    /// Values for parameters that no variable has. Without a user there are none.
    fn values(&mut self, _names: &[&str]) -> Values {
        Values::Cancel
    }

    /// Sends one statement and waits for its end.
    fn execute(&mut self, sql: &str) -> Outcome;

    fn echo(&mut self, text: &str);

    /// A command that the runner does not do itself, such as `@export`.
    fn command(&mut self, name: &str, _parameter: &str) -> Result<(), String> {
        Err(format!("Command '{name}' not supported"))
    }

    fn on_error(&mut self, _failure: &Failure) -> OnError {
        OnError::Default
    }

    fn cancelled(&self) -> bool {
        false
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    Completed {
        updated: Option<u64>,
    },
    /// A client command was done.
    Command,
    /// The user said no to this statement.
    Skipped,
    Failed(Failure),
    Canceled,
    Unknown(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Step {
    pub at: Range<usize>,
    pub status: Status,
}

/// Why the run ended before the last statement.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stop {
    /// The user did not give consent or values.
    Declined,
    Error,
    Canceled,
    ConnectionLost,
}

/// What to do with the transaction. The caller does it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Finish {
    /// Nothing: autocommit, or the user decides.
    Leave,
    Commit,
    Rollback,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Report {
    pub steps: Vec<Step>,
    pub stopped: Option<Stop>,
    pub finish: Finish,
}

pub struct Runner<'a> {
    pub splitter: &'a Splitter,
    pub dialect: Dialect,
    pub settings: Settings,
}

impl Runner<'_> {
    /// The statements of `target`, with offsets of the whole script.
    fn elements(&self, text: &str, target: &Target) -> Vec<Element> {
        let script = Script::new(text);
        match target {
            Target::Script => self.splitter.statements(&script).collect(),
            Target::Selection(range) => {
                let start = script.byte_offset(range.start);
                let end = script.byte_offset(range.end).max(start);
                let mut elements = self.splitter.split(&text[start..end]);
                elements.iter_mut().for_each(|e| e.offset += range.start);
                elements
            }
            Target::Current(cursor) => {
                let found = self.splitter.statement_at(&script, *cursor);
                found
                    .map(|mut element| {
                        self.splitter.parameters(&script, &mut element);
                        element
                    })
                    .into_iter()
                    .collect()
            }
        }
    }

    pub fn run(
        &self,
        text: &str,
        target: &Target,
        variables: &mut Variables,
        host: &mut dyn Host,
    ) -> Report {
        let mut run = Run {
            grammar: self.dialect.into(),
            settings: self.settings,
            variables,
            host,
            steps: Vec::new(),
            stopped: None,
            failed: false,
            ignore_parameters: false,
            skip_errors: false,
            confirmed_all: false,
        };
        let elements = self.elements(text, target);
        let risks: Vec<Risk> = elements.iter().filter_map(|e| run.risk(e)).collect();
        if !risks.is_empty() && !run.host.confirm(&risks) {
            run.stopped = Some(Stop::Declined);
        } else {
            for element in &elements {
                if run.host.cancelled() {
                    run.stopped = Some(Stop::Canceled);
                }
                if run.stopped.is_some() {
                    break;
                }
                run.element(element);
            }
        }
        run.report()
    }
}

struct Run<'a> {
    grammar: Grammar,
    settings: Settings,
    variables: &'a mut Variables,
    host: &'a mut dyn Host,
    steps: Vec<Step>,
    stopped: Option<Stop>,
    /// Whether the last statement failed and nobody chose to skip the error.
    failed: bool,
    ignore_parameters: bool,
    skip_errors: bool,
    confirmed_all: bool,
}

/// A replaced parameter: where it is in the sent text and how long it was in the statement.
struct Replaced {
    at: usize,
    new: usize,
    old: usize,
}

fn range(element: &Element) -> Range<usize> {
    element.offset..element.offset + element.length
}

/// The offset in the statement of an offset in the sent text.
fn original(replaced: &[Replaced], position: usize) -> usize {
    let mut shift = 0isize;
    for r in replaced {
        if position < r.at {
            break;
        }
        if position < r.at + r.new {
            // Inside a value: the parameter itself.
            return r.at.saturating_add_signed(shift);
        }
        shift += r.old as isize - r.new as isize;
    }
    position.saturating_add_signed(shift)
}

impl Run<'_> {
    fn risk(&self, element: &Element) -> Option<Risk> {
        if !matches!(element.kind, Kind::Query { .. }) {
            return None;
        }
        let kind = if element.complete {
            RiskKind::Danger(danger(self.grammar, &element.text)?)
        } else {
            RiskKind::Unfinished
        };
        Some(Risk {
            at: range(element),
            kind,
        })
    }

    fn step(&mut self, element: &Element, status: Status) {
        self.steps.push(Step {
            at: range(element),
            status,
        });
    }

    fn element(&mut self, element: &Element) {
        match &element.kind {
            Kind::BatchDelimiter => {}
            Kind::Control { command, parameter } => {
                let done = self.command(command, parameter.as_deref().unwrap_or_default());
                match done {
                    Ok(()) => {
                        self.failed = false;
                        self.step(element, Status::Command);
                    }
                    Err(message) => {
                        let failure = Failure {
                            message,
                            position: None,
                        };
                        // A command is not sent again: it would fail the same way.
                        self.fail(element, failure, false);
                    }
                }
            }
            Kind::Query { parameters, .. } => self.query(element, parameters),
        }
    }

    fn command(&mut self, command: &str, parameter: &str) -> Result<(), String> {
        match command.to_ascii_lowercase().as_str() {
            // The splitter has already taken the new delimiter.
            "delimiter" | "" => Ok(()),
            "set" => self.variables.set_command(parameter),
            "unset" => self.variables.unset_command(parameter),
            "echo" => {
                let text = self.variables.replace(parameter);
                self.host.echo(&text);
                Ok(())
            }
            _ => self.host.command(command, parameter),
        }
    }

    /// The text to send, or `None` when the user gave no values.
    fn substitute(
        &mut self,
        element: &Element,
        parameters: &[crate::Parameter],
    ) -> Option<(String, Vec<Replaced>)> {
        if parameters.is_empty() || self.ignore_parameters {
            return Some((element.text.clone(), Vec::new()));
        }
        let mut values: Vec<Option<String>> = parameters
            .iter()
            .map(|p| self.variables.get(&p.name).map(str::to_owned))
            .collect();
        let missing: Vec<&str> = parameters
            .iter()
            .zip(&values)
            .filter(|(_, value)| value.is_none())
            .map(|(p, _)| p.name.as_str())
            .collect();
        if !missing.is_empty() {
            match self.host.values(&missing) {
                Values::Given(given) if given.len() == missing.len() => {
                    let mut given = given.into_iter();
                    for value in values.iter_mut().filter(|v| v.is_none()) {
                        *value = given.next();
                    }
                }
                Values::Ignore => {
                    self.ignore_parameters = true;
                    return Some((element.text.clone(), Vec::new()));
                }
                _ => return None,
            }
        }
        let units: Vec<u16> = element.text.encode_utf16().collect();
        let mut sent = Vec::with_capacity(units.len());
        let mut replaced = Vec::new();
        let mut copied = 0;
        for (parameter, value) in parameters.iter().zip(values) {
            let end = parameter.offset + parameter.length;
            let (Some(before), true) = (units.get(copied..parameter.offset), end <= units.len())
            else {
                continue;
            };
            sent.extend_from_slice(before);
            let value = value.filter(|v| !v.is_empty());
            let value = value.as_deref().unwrap_or("NULL");
            let at = sent.len();
            sent.extend(value.encode_utf16());
            replaced.push(Replaced {
                at,
                new: sent.len() - at,
                old: parameter.length,
            });
            copied = end;
        }
        sent.extend_from_slice(&units[copied..]);
        Some((String::from_utf16_lossy(&sent), replaced))
    }

    fn query(&mut self, element: &Element, parameters: &[crate::Parameter]) {
        let Some((sql, replaced)) = self.substitute(element, parameters) else {
            self.stopped = Some(Stop::Declined);
            return;
        };
        // A value can turn a statement into a dangerous one: ask about what will be sent.
        if sql != element.text
            && self.risk(element).is_none()
            && let Some(kind) = danger(self.grammar, &sql)
        {
            let risk = Risk {
                at: range(element),
                kind: RiskKind::Danger(kind),
            };
            if !self.host.confirm(&[risk]) {
                self.stopped = Some(Stop::Declined);
                return;
            }
        }
        if self.settings.confirm_execute && !self.confirmed_all && !is_select(self.grammar, &sql) {
            match self.host.consent(&sql) {
                Consent::Yes => {}
                Consent::YesToAll => self.confirmed_all = true,
                Consent::Skip => return self.step(element, Status::Skipped),
                Consent::Cancel => {
                    self.stopped = Some(Stop::Declined);
                    return;
                }
            }
        }
        loop {
            // The last moment before sending: a cancel during a question counts.
            if self.host.cancelled() {
                self.stopped = Some(Stop::Canceled);
                return;
            }
            self.failed = false;
            match self.host.execute(&sql) {
                Outcome::Completed { updated } => {
                    return self.step(element, Status::Completed { updated });
                }
                Outcome::Canceled => {
                    self.stopped = Some(Stop::Canceled);
                    return self.step(element, Status::Canceled);
                }
                Outcome::Unknown(message) => {
                    self.stopped = Some(Stop::ConnectionLost);
                    return self.step(element, Status::Unknown(message));
                }
                Outcome::Failed(mut failure) => {
                    failure.position = failure
                        .position
                        .map(|p| element.offset + original(&replaced, p));
                    if !self.fail(element, failure, true) {
                        return;
                    }
                }
            }
        }
    }

    /// Records a failure and decides how to go on. `true` sends the statement again.
    fn fail(&mut self, element: &Element, failure: Failure, can_retry: bool) -> bool {
        let choice = if self.skip_errors {
            OnError::Skip
        } else {
            self.host.on_error(&failure)
        };
        self.step(element, Status::Failed(failure));
        self.failed = true;
        match choice {
            OnError::Retry if can_retry => return true,
            OnError::Skip => self.failed = false,
            OnError::SkipAll => {
                self.failed = false;
                self.skip_errors = true;
            }
            OnError::Default if self.settings.errors == ErrorHandling::Ignore => {}
            _ => self.stopped = Some(Stop::Error),
        }
        false
    }

    fn report(self) -> Report {
        let finish = match (self.settings.commit, self.stopped) {
            (CommitType::Autocommit, _) => Finish::Leave,
            // Nothing is committed behind the back of a user who cancelled or cannot be sure.
            (_, Some(Stop::Canceled | Stop::ConnectionLost)) => Finish::Leave,
            _ if self.failed && self.settings.errors == ErrorHandling::StopRollback => {
                Finish::Rollback
            }
            _ if self.failed && self.settings.errors == ErrorHandling::Ignore => Finish::Leave,
            (CommitType::AtEnd, None) | (CommitType::AtEnd, Some(Stop::Error)) => Finish::Commit,
            _ => Finish::Leave,
        };
        Report {
            steps: self.steps,
            stopped: self.stopped,
            finish,
        }
    }
}

/// Whether the statement only reads, as far as the parser can tell.
fn is_select(grammar: Grammar, sql: &str) -> bool {
    use sqlparser::ast::Statement;
    matches!(
        crate::analysis::parse(grammar, sql)
            .ok()
            .flatten()
            .as_deref(),
        Some([Statement::Query(_)])
    ) && danger(grammar, sql).is_none()
}
