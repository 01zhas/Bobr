//! The SQL console of the window: the connection of the toolbar, running the statement or the
//! script of the active editor, cancel, the result below and the transaction.
//!
//! Calls of the worker block, so each one runs on a background task. One runs at a time.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use bobr_data::RowId;
use bobr_data::changes::{self, Dialect, Dml};
use bobr_data::{Table, Value};
use bobr_jdbc::execution::{Event, Execution, Transaction, transaction};
use bobr_jdbc::script::{Connection as Statements, next_page};
use bobr_providers::{Password, pg};
use bobr_sql::analysis::Grammar;
use bobr_sql::script::{
    CommitType, ErrorHandling, Failure, Finish, Host, Outcome, Risk, Runner, Settings, Status,
    Stop, Target, Variables,
};
use bobr_sql::{Options, Splitter};
use bobr_workspace::behavior::{Behavior, Event as Moment, ShellCommand};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::command::{Command, CommandItem, CommandState};
use gpui_kit::component::dialog::Dialog;
use gpui_kit::component::dock::{DockPlacement, panel_handle};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{App, Context, Entity, WeakEntity, Window};

use super::super::commands::*;
use super::super::terminal::{self, TerminalPanel};
use super::super::toolbar::Session;
use super::{EditorPanel, MainWindow, Shared, Source, history, save};
use crate::connection::events::{self, Hooks};
use crate::connection::{self, Active, Java, Profile};
use crate::generate::{self, Generate};
use crate::grid::Formats;
use crate::grid::{Grid, GridEvent, GridView};
use crate::i18n::tr;
use crate::layout::value::CellTarget;
use crate::policy::Policy;
use crate::results::panels::Rows;
use crate::results::{ResultsEvent, ResultsView};
use crate::settings::model::{
    CONFIRM_DANGEROUS, CONFIRM_SAVE, FETCH_SIZE, SCRIPT_COMMIT, SCRIPT_ERRORS, Scope,
};
use crate::transfer::export::repeatable;
use crate::transfer::pragma::{self, Pragma};

mod run_commands;

/// How long a commit or rollback may take before the worker is stopped.
const TRANSACTION_WAIT: Duration = Duration::from_secs(60);
/// Bytes of loaded pages of one result, BOBR-81.
const TABLE_LIMIT: usize = 256 << 20;
/// Results of one script shown in tabs.
const TABS: usize = 10;
/// More columns than a key of PostgreSQL can have, which is 32.
const KEY_ROWS: u64 = 64;

/// What the command which shows a plan puts before the statement.
const PLAN_OF: &str = "EXPLAIN (VERBOSE false, FORMAT JSON)";

/// The answer to that command as a tree in rows: a node below its parent, indented. Any other
/// result stays as it is.
type Columns = Vec<(String, String)>;

fn plan_table(sql: &str, columns: Columns, rows: Vec<Vec<Value>>) -> (Columns, Vec<Vec<Value>>) {
    let plan = sql
        .starts_with(PLAN_OF)
        .then(|| rows.first()?.first()?.text());
    let Some(plan) = plan.flatten().and_then(|text| pg::parse_plan(&text)) else {
        return (columns, rows);
    };
    const NUMBERS: [&str; 3] = ["Startup Cost", "Total Cost", "Plan Rows"];
    fn add(node: &pg::Node, depth: usize, rows: &mut Vec<Vec<Value>>) {
        let property = |name: &str| {
            let found = node.properties.iter().find(|(key, _)| key == name);
            found.map(|(_, value)| value.as_str())
        };
        let mut label = "  ".repeat(depth) + &node.kind;
        if let Some(relation) = property("Relation Name") {
            label = format!("{label} on {relation}");
        }
        let mut row = vec![Value::Text(label)];
        row.extend(NUMBERS.map(|name| {
            let number = property(name).and_then(|text| text.parse().ok());
            number.map_or(Value::Null, Value::Double)
        }));
        let rest = node.properties.iter().filter(|(key, value)| {
            !NUMBERS.contains(&key.as_str())
                && !["Relation Name", "Parent Relationship"].contains(&key.as_str())
                && value != "false"
        });
        let rest: Vec<String> = rest.map(|(key, value)| format!("{key}: {value}")).collect();
        row.push(Value::Text(rest.join("; ")));
        rows.push(row);
        for child in &node.children {
            add(child, depth + 1, rows);
        }
    }
    let mut table = Vec::new();
    add(&plan.root, 0, &mut table);
    let columns = [
        ("Node", "text"),
        (NUMBERS[0], "float8"),
        (NUMBERS[1], "float8"),
        (NUMBERS[2], "float8"),
        ("Details", "text"),
    ];
    let columns = columns.map(|(name, kind)| (name.to_owned(), kind.to_owned()));
    (columns.to_vec(), table)
}

pub(super) struct Console {
    pub(super) java: Java,
    /// Counts the connections, so that late answers of an earlier one are dropped.
    generation: u64,
    /// What the console knows of each connection, by its generation.
    sessions: HashMap<u64, SessionState>,
    connecting: bool,
    /// The tabs of results of all scripts; each script tab holds its own views.
    tabs: Vec<Tab>,
    /// The number of the last tab of results made.
    last_number: usize,
    /// The panel of the SQL terminal, once it was opened.
    terminal: Option<WeakEntity<TerminalPanel>>,
}

impl Console {
    pub(super) fn new(java: Java) -> Self {
        Self {
            java,
            generation: 0,
            sessions: HashMap::new(),
            connecting: false,
            tabs: Vec::new(),
            last_number: 0,
            terminal: None,
        }
    }

    /// Statements of the open transactions of all connections.
    pub(super) fn pending(&self) -> usize {
        self.sessions.values().map(|session| session.pending).sum()
    }

    fn session(&mut self, generation: u64) -> &mut SessionState {
        self.sessions.entry(generation).or_default()
    }

    pub(super) fn pending_of(&self, generation: u64) -> usize {
        self.sessions.get(&generation).map_or(0, |s| s.pending)
    }

    pub(super) fn running(&self, generation: u64) -> bool {
        self.sessions
            .get(&generation)
            .is_some_and(|session| session.running.is_some())
    }

    /// Whether a result has changes which were not written.
    pub(super) fn unsaved(&self, cx: &App) -> bool {
        self.tabs.iter().any(|tab| {
            tab.view.upgrade().is_some()
                && tab.grid.upgrade().is_some_and(|grid| {
                    let delegate = grid.read(cx).state.read(cx).delegate();
                    delegate.grid.table.is_dirty()
                })
        })
    }

    /// The grid of a tab of results which is still there.
    pub(super) fn grid_of(&self, number: usize) -> Option<Entity<GridView>> {
        self.tab(number)?.grid.upgrade()
    }

    pub(super) fn view_of(&self, number: usize) -> Option<Entity<ResultsView>> {
        self.tab(number)?.view.upgrade()
    }

    fn tab(&self, number: usize) -> Option<&Tab> {
        self.tabs.iter().find(|tab| tab.number == number)
    }

    /// Name and type of each column of a tab of results.
    pub(super) fn columns_of_tab(&self, number: usize) -> Vec<(String, String)> {
        self.tab(number)
            .map(|tab| tab.columns.clone())
            .unwrap_or_default()
    }

    /// The statement of a tab of results and the connection of its rows.
    pub(super) fn statement_of(&self, number: usize) -> Option<(Option<String>, u64)> {
        let tab = self.tab(number)?;
        Some((tab.sql.clone(), tab.generation))
    }
}

/// A connection which is held for a job outside a script.
pub(super) struct Reserved {
    pub active: Arc<Active>,
    /// The number of the last statement sent.
    pub operation: u64,
    pub cancel: Arc<AtomicBool>,
    pub auto_commit: bool,
}

/// How one connection commits and what runs on it.
struct SessionState {
    auto_commit: bool,
    isolation: Option<i32>,
    /// Statements sent in the open transaction of a user who commits by hand.
    pending: usize,
    /// The number of the last statement sent.
    operation: u64,
    /// The `@set` variables of the scripts.
    variables: Variables,
    /// Raised to cancel the running work; `None` when nothing runs.
    running: Option<Arc<AtomicBool>>,
    /// The result which still has rows, and the number of its tab.
    open: Option<(usize, Execution)>,
    /// The commands of the connection events.
    hooks: Hooks,
}

impl Default for SessionState {
    fn default() -> Self {
        Self {
            auto_commit: true,
            isolation: None,
            pending: 0,
            operation: 0,
            variables: Variables::default(),
            running: None,
            open: None,
            hooks: Hooks::default(),
        }
    }
}

/// What one tab of results shows.
struct Tab {
    number: usize,
    /// The script tab which shows it.
    owner: WeakEntity<EditorPanel>,
    view: WeakEntity<ResultsView>,
    grid: WeakEntity<GridView>,
    /// The statement of the shown result, without the filter.
    sql: Option<String>,
    /// Name and type of each column.
    columns: Vec<(String, String)>,
    /// The connection the rows came from.
    generation: u64,
}

/// Where the results of a run go.
#[derive(Clone)]
enum Into {
    /// From the first tab on; the other tabs are closed.
    Replace,
    /// A tab more.
    NewTab,
    /// The tab itself, which shows the same statement under a condition.
    Again(usize, String),
}

fn password_dialog(
    dialog: Dialog,
    title: String,
    field: &Entity<InputState>,
    ok: impl Fn(&mut Window, &mut App) + Clone + 'static,
) -> Dialog {
    let button = |id: &'static str, key: &str| Button::new(id).label(tr(key));
    let connect = ok.clone();
    dialog
        .title(title)
        .child(
            v_flex()
                .gap_1()
                .child(tr("console.password"))
                .child(Input::new(field)),
        )
        .on_ok(move |_, window, cx| {
            ok(window, cx);
            false
        })
        .footer(
            h_flex()
                .gap_2()
                .justify_end()
                .child(
                    button("connect", "command.connect")
                        .primary()
                        .on_click(move |_, window, cx| connect(window, cx)),
                )
                .child(
                    button("cancel", "button.cancel")
                        .on_click(|_, window, cx| window.close_dialog(cx)),
                ),
        )
}

/// A connection for statements outside a script, numbered after `operation`.
fn statements(active: &Active, operation: u64) -> Statements<'_> {
    Statements {
        worker: &active.worker,
        session: active.session,
        generation: active.generation,
        operation,
        grammar: Grammar::PostgreSql,
        page_rows: KEY_ROWS,
    }
}

/// A result of a statement.
struct Shown {
    /// Name and type of each column.
    columns: Vec<(String, String)>,
    rows: Vec<Vec<Value>>,
    sql: String,
    generation: u64,
    /// The composite columns with the name and type of each field, see [`composites`].
    nested: Vec<(usize, Vec<(String, String)>)>,
}

/// The fields of the composite columns of a result, and of their fields which are composite
/// themselves. A column is named by its place: those of the result, then the fields in the order
/// of this list.
fn composites(
    statements: &mut Statements<'_>,
    columns: &[(String, String)],
    rows: &[Vec<Value>],
    cancelled: &dyn Fn() -> bool,
) -> Vec<(usize, Vec<(String, String)>)> {
    // `record_out` writes a composite in parentheses; only such a column is asked about
    let mut wanted: Vec<(usize, String, usize)> = columns
        .iter()
        .enumerate()
        .filter(|(at, _)| {
            rows.iter().any(|row| {
                matches!(&row[*at], Value::Opaque(o) if o.text.as_ref().is_some_and(|t| t.starts_with('(')))
            })
        })
        .map(|(at, (_, kind))| (at, kind.clone(), 0))
        .collect();
    let mut found = Vec::new();
    let mut width = columns.len();
    let mut next = 0;
    while let Some((column, kind, depth)) = wanted.get(next).cloned() {
        next += 1;
        let literal = kind.replace('\'', "''");
        // Neither the type nor its field, when the name is unknown: nothing is expanded
        let sql = format!(
            "SELECT a.attname, pg_catalog.format_type(a.atttypid, NULL), t.typtype::text \
             FROM pg_catalog.pg_type c \
             JOIN pg_catalog.pg_attribute a ON a.attrelid = c.typrelid AND a.attnum > 0 \
             AND NOT a.attisdropped \
             JOIN pg_catalog.pg_type t ON t.oid = a.atttypid \
             WHERE c.oid = pg_catalog.to_regtype('{literal}') ORDER BY a.attnum"
        );
        let mut answer = Vec::new();
        let (outcome, open) = statements.execute_whole(&sql, cancelled, &mut |event| {
            if let Event::Rows(page) = event {
                answer.extend(page);
            }
        });
        if let Some(mut open) = open {
            open.close();
        }
        if !matches!(outcome, Outcome::Completed { .. }) {
            break;
        }
        let text = |value: &Value| value.text().unwrap_or_default();
        let fields: Vec<(String, String)> = answer
            .iter()
            .map(|row| (text(&row[0]), text(&row[1])))
            .collect();
        if fields.is_empty() {
            continue;
        }
        for (at, row) in answer.iter().enumerate() {
            // ponytail: three levels, deeper ones stay text
            if text(&row[2]) == "c" && depth < 2 {
                wanted.push((width + at, text(&row[1]), depth + 1));
            }
        }
        width += fields.len();
        found.push((column, fields));
    }
    found
}

/// What one run brought back.
#[derive(Default)]
struct Ran {
    /// Names and rows of the last statement which gave a result, and that statement.
    results: Vec<Shown>,
    history: Vec<history::Entry>,
    /// Where in the script the failed statement is wrong, in UTF-16 code units.
    error_at: Option<usize>,
    open: Option<Execution>,
    messages: Vec<String>,
    /// Statements which reached the database.
    sent: usize,
    operation: u64,
    /// The connection it ran on.
    generation: u64,
    /// The statement which `@export` took, and what it asked for.
    export: Option<(String, Pragma)>,
    /// The script committed or rolled back its transaction.
    ended: bool,
}

/// A run which the user asked for.
#[derive(Clone)]
struct Request {
    text: String,
    target: Target,
    into: Into,
    /// The script tab which asked: its connection and its results.
    tab: WeakEntity<EditorPanel>,
    /// Whether the text is that of the tab, to put the cursor where it is wrong.
    jump: bool,
    /// The connection to run on, else that of the current tab.
    on: Option<u64>,
    /// The user has said yes to running on a connection which asks before each execution.
    confirmed: bool,
    /// The rows are all read at once.
    all: bool,
}

/// What a run is asked to do.
struct Job {
    text: String,
    target: Target,
    /// The user has said yes to the dangerous statements.
    approved: bool,
    page_rows: u64,
    /// The number of the last statement sent before.
    operation: u64,
    errors: ErrorHandling,
    /// What the settings say about the commit, for a connection which does not commit itself.
    manual: Option<CommitType>,
}

/// The [`Host`] of a run on the background task.
struct Sender<'a> {
    statements: Statements<'a>,
    cancel: &'a AtomicBool,
    /// The user has said yes to the dangerous statements.
    approved: bool,
    asked: bool,
    /// What `@export` asked for the next statement.
    export: Option<Pragma>,
    ran: Ran,
}

impl Host for Sender<'_> {
    fn confirm(&mut self, _: &[Risk]) -> bool {
        self.asked = !self.approved;
        self.approved
    }

    fn command(&mut self, name: &str, parameter: &str) -> Result<(), String> {
        if !name.eq_ignore_ascii_case("export") {
            return Err(format!("Command '{name}' not supported"));
        }
        self.export = Some(pragma::parse(parameter)?);
        Ok(())
    }

    fn execute(&mut self, sql: &str) -> Outcome {
        // The export runs the statement in place of the script (`SQLPragmaExport`)
        if let Some(pragma) = self.export.take() {
            if !repeatable(sql) {
                return Outcome::Failed(Failure {
                    message: tr("console.export_not_read"),
                    position: None,
                });
            }
            self.ran.export = Some((sql.to_owned(), pragma));
            return Outcome::Completed { updated: None };
        }
        if let Some(mut before) = self.ran.open.take() {
            before.close();
        }
        let mut names: Option<Vec<(String, String)>> = None;
        let mut rows = Vec::new();
        let messages = &mut self.ran.messages;
        let cancel = self.cancel;
        let (outcome, open) =
            self.statements
                .execute_open(
                    sql,
                    &|| cancel.load(Ordering::Relaxed),
                    &mut |event| match event {
                        Event::Columns(columns) => {
                            let columns = columns.into_iter().map(|c| (c.name, c.type_name));
                            names = Some(columns.collect());
                        }
                        Event::Rows(page) => rows.extend(page),
                        Event::Warnings(warnings) => {
                            let output = tr("console.server");
                            let lines = warnings.0.into_iter();
                            messages.extend(lines.map(|line| format!("{output}: {line}")));
                        }
                        _ => {}
                    },
                );
        self.ran.sent += 1;
        self.ran.open = open;
        self.ran.history.push(history::Entry {
            sql: sql.to_owned(),
            connection: String::new(),
        });
        if let Some(names) = names {
            if self.ran.results.len() == TABS {
                self.ran.results.remove(0);
            }
            self.ran.results.push(Shown {
                columns: names,
                rows,
                sql: sql.to_owned(),
                generation: self.statements.generation,
                nested: Vec::new(),
            });
        }
        outcome
    }

    fn echo(&mut self, text: &str) {
        self.ran.messages.push(text.to_owned());
    }

    fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }
}

/// The script, or what of it `target` names, on the connection. `None` when the user has to say
/// yes first: then nothing was sent.
fn run(active: &Active, job: &Job, variables: &mut Variables, cancel: &AtomicBool) -> Option<Ran> {
    let dialect = active.driver.dialect.unwrap_or(bobr_sql::Dialect::Basic);
    let splitter = Splitter::new(dialect, Options::default());
    let runner = Runner {
        splitter: &splitter,
        dialect,
        settings: Settings {
            errors: job.errors,
            commit: job.manual.unwrap_or_default(),
            confirm_execute: false,
        },
    };
    // "Auto-commit" for the script of a connection which does not commit itself
    let switched = job.manual == Some(CommitType::Autocommit);
    let set = |action| {
        transaction(&active.worker, active.session, action, TRANSACTION_WAIT)
            .map_err(|(outcome, _)| format!("{action:?}: {outcome:?}"))
    };
    let mut host = Sender {
        statements: Statements {
            worker: &active.worker,
            session: active.session,
            generation: active.generation,
            operation: job.operation,
            grammar: Grammar::from(dialect),
            page_rows: job.page_rows,
        },
        cancel,
        approved: job.approved,
        asked: false,
        export: None,
        ran: Ran::default(),
    };
    if switched && let Err(error) = set(Transaction::AutoCommit(true)) {
        host.ran.messages.push(error);
        let mut ran = host.ran;
        ran.operation = job.operation;
        ran.generation = active.generation;
        return Some(ran);
    }
    let report = runner.run(&job.text, &job.target, variables, &mut host);
    if switched && let Err(error) = set(Transaction::AutoCommit(false)) {
        host.ran.messages.push(error);
    }
    if host.asked {
        return None;
    }
    for result in &mut host.ran.results {
        let cancelled = || cancel.load(Ordering::Relaxed);
        result.nested = composites(
            &mut host.statements,
            &result.columns,
            &result.rows,
            &cancelled,
        );
    }
    host.ran.operation = host.statements.operation;
    let mut ran = host.ran;
    ran.generation = active.generation;
    for entry in &mut ran.history {
        entry.connection.clone_from(&active.name);
    }
    for step in &report.steps {
        match &step.status {
            Status::Completed {
                updated: Some(count),
            } => ran
                .messages
                .push(format!("{}: {count}", tr("console.updated"))),
            Status::Failed(failure) => {
                ran.error_at = Some(failure.position.unwrap_or(step.at.start));
                ran.messages.push(failure.message.clone());
            }
            Status::Unknown(message) => ran
                .messages
                .push(format!("{} {message}", tr("console.unknown"))),
            Status::Canceled => ran.messages.push(tr("console.canceled")),
            _ => {}
        }
    }
    if report.stopped == Some(Stop::Canceled) && report.steps.is_empty() {
        ran.messages.push(tr("console.canceled"));
    }
    let end = match report.finish {
        Finish::Leave => None,
        Finish::Commit => Some(Transaction::Commit),
        Finish::Rollback => Some(Transaction::Rollback),
    };
    if let Some(end) = end.filter(|_| ran.sent > 0) {
        // The database closes its cursors with the transaction
        if let Some(mut open) = ran.open.take() {
            open.close();
        }
        match set(end) {
            Ok(()) => {
                ran.ended = true;
                ran.messages.push(format!("{end:?}"));
            }
            Err(error) => ran.messages.push(error),
        }
    }
    Some(ran)
}

/// What the toolbar shows of the type: nothing for the white one of a development connection.
fn mark(behavior: &Behavior) -> Option<(String, u32)> {
    let mut parts = behavior
        .color
        .split(',')
        .map(|part| part.trim().parse::<u8>());
    let (Some(Ok(r)), Some(Ok(g)), Some(Ok(b)), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return None;
    };
    let color = u32::from_be_bytes([0, r, g, b]);
    let mut name = behavior.kind.name.clone();
    if behavior.read_only {
        name = format!("{name} · {}", tr("console.read_only"));
    }
    (color != 0xffffff || behavior.read_only).then_some((name, color))
}

impl MainWindow {
    /// What the toolbar shows: the connection of the current tab, chosen in the toolbar or else
    /// that of its script, and whether it is open.
    pub fn session_shown(&self, cx: &App) -> Session {
        let mut session = self.session.clone();
        let editor = Self::active_editor(cx);
        session.connection = self.name_of(editor.as_ref(), cx);
        session.connected = false;
        session.auto_commit = true;
        session.isolation = None;
        session.pending = 0;
        session.mark = None;
        if let Some(active) = self.open_for(editor.as_ref(), cx) {
            session.connected = true;
            session.mark = mark(&active.behavior);
            if let Some(state) = self.console.sessions.get(&active.generation) {
                session.auto_commit = state.auto_commit;
                session.isolation = state.isolation;
                session.pending = state.pending;
            }
        }
        session
    }

    /// The name of the connection of the script tab.
    fn name_of(&self, editor: Option<&Entity<EditorPanel>>, cx: &App) -> Option<String> {
        let editor = editor.map(|editor| editor.read(cx));
        let chosen = editor.and_then(|editor| editor.chosen.clone());
        let linked = || match &editor?.source {
            Source::Script { project, path } => Self::data(cx).connection_of(project, path),
            _ => None,
        };
        chosen
            .or_else(linked)
            .or_else(|| self.session.connection.clone())
    }

    /// The open connection of the script tab.
    pub(super) fn open_for(
        &self,
        editor: Option<&Entity<EditorPanel>>,
        cx: &App,
    ) -> Option<Arc<Active>> {
        Self::open_of(self.name_of(editor, cx).as_deref(), editor, cx)
    }

    /// The open connection with the name, of the project of the script.
    fn open_of(
        name: Option<&str>,
        editor: Option<&Entity<EditorPanel>>,
        cx: &App,
    ) -> Option<Arc<Active>> {
        let project = match editor.map(|e| e.read(cx).source.clone()) {
            Some(Source::Script { project, .. }) => Some(project),
            _ => None,
        };
        connection::existing(cx)?
            .read(cx)
            .named(project.as_deref(), name?)
    }

    /// The open connection of the current tab, which becomes the active one.
    fn current_connection(&self, cx: &mut Context<Self>) -> Option<Arc<Active>> {
        let active = self.open_for(Self::active_editor(cx).as_ref(), cx)?;
        let generation = active.generation;
        connection::global(cx).update(cx, |all, cx| all.select(generation, cx));
        Some(active)
    }

    /// The current tab stays on the connection, whatever other tabs choose.
    pub(super) fn keep(name: &str, cx: &mut Context<Self>) {
        if let Some(editor) = Self::active_editor(cx) {
            editor.update(cx, |editor, _| editor.chosen = Some(name.to_owned()));
        }
    }

    /// The tabs of results of the current script, the first one first.
    pub fn result_views(&self, cx: &App) -> Vec<Entity<ResultsView>> {
        Self::active_editor(cx).map_or_else(Vec::new, |editor| editor.read(cx).results.clone())
    }

    /// What the log panel shows.
    pub fn messages(cx: &App) -> Vec<String> {
        cx.global::<Shared>().log.clone()
    }

    fn chosen_profile(&self, cx: &App) -> Option<Profile> {
        let name = self.session_shown(cx).connection?;
        let project = match Self::active_editor(cx).map(|e| e.read(cx).source.clone()) {
            Some(Source::Script { project, .. }) => Some(project),
            _ => Self::data(cx).default_project(),
        };
        let mut profiles = Self::data(cx).profiles().into_iter();
        profiles.find(|p| p.name == name && project.as_ref().is_none_or(|x| *x == p.project))
    }

    /// Whether work runs on the connection of the current tab; then the user is told to wait.
    pub(super) fn busy(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let active = self.open_for(Self::active_editor(cx).as_ref(), cx);
        self.busy_on(active.map(|active| active.generation), window, cx)
    }

    fn busy_on(
        &mut self,
        generation: Option<u64>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let busy = self.console.connecting || generation.is_some_and(|g| self.console.running(g));
        if busy {
            self.report(tr("console.busy"), window, cx);
        }
        busy
    }

    /// An open transaction is not dropped by itself.
    pub(super) fn held(
        &mut self,
        active: Option<Arc<Active>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let held = active.is_some_and(|a| self.console.session(a.generation).pending > 0);
        if held {
            self.report(tr("console.commit_first"), window, cx);
        }
        held
    }

    /// Holds the connection for a job, until [`Self::release`]. An open result is closed.
    pub(super) fn reserve(
        &mut self,
        generation: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Reserved> {
        let Some(active) = connection::global(cx).read(cx).of(generation) else {
            self.report(tr("console.no_profile"), window, cx);
            return None;
        };
        if self.busy_on(Some(generation), window, cx) {
            return None;
        }
        self.drop_result(generation, cx);
        let cancel = Arc::new(AtomicBool::new(false));
        let session = self.console.session(generation);
        session.running = Some(cancel.clone());
        cx.notify();
        Some(Reserved {
            active,
            operation: session.operation,
            cancel,
            auto_commit: session.auto_commit,
        })
    }

    pub(super) fn release(&mut self, generation: u64, operation: u64, cx: &mut Context<Self>) {
        let session = self.console.session(generation);
        session.operation = operation;
        session.running = None;
        cx.notify();
    }

    pub(super) fn connect(&mut self, _: &Connect, window: &mut Window, cx: &mut Context<Self>) {
        let Some(profile) = self.chosen_profile(cx) else {
            self.report(tr("console.no_profile"), window, cx);
            return;
        };
        // Connecting again closes the connection which is open
        let open = Self::open_of(Some(&profile.name), Self::active_editor(cx).as_ref(), cx);
        if self.busy_on(open.as_ref().map(|a| a.generation), window, cx) {
            return;
        }
        if self.held(open, window, cx) {
            return;
        }
        self.ask_password(profile, window, cx);
    }

    /// Connects to the profile which was chosen in the navigator.
    pub(super) fn connect_to(
        &mut self,
        project: &str,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if window.has_active_dialog(cx) {
            return;
        }
        let mut profiles = Self::data(cx).profiles().into_iter();
        if let Some(profile) = profiles.find(|p| p.project == project && p.id == id) {
            let open = Self::open_of(Some(&profile.name), Self::active_editor(cx).as_ref(), cx);
            if self.busy_on(open.as_ref().map(|a| a.generation), window, cx)
                || self.held(open, window, cx)
            {
                return;
            }
            self.session.connection = Some(profile.name.clone());
            Self::keep(&profile.name, cx);
            self.ask_password(profile, window, cx);
        }
    }

    fn ask_password(&mut self, profile: Profile, window: &mut Window, cx: &mut Context<Self>) {
        // The wizard may have stored it
        let root = Self::data(cx).root().to_path_buf();
        if let Some(saved) = connection::view::password(&root, &profile.id, cx) {
            self.open_connection(profile, Some(saved), window, cx);
            return;
        }
        let password = cx.new(|cx| InputState::new(window, cx));
        password.update(cx, |input, cx| input.set_masked(true, window, cx));
        let this = cx.weak_entity();
        let title = format!("{} {}", tr("command.connect"), profile.name);
        let field = password.clone();
        window.open_dialog(cx, move |dialog, _, _| {
            let (this, profile, password) = (this.clone(), profile.clone(), field.clone());
            let ok = move |window: &mut Window, cx: &mut gpui_kit::App| {
                let typed = password.read(cx).value().to_string();
                window.close_dialog(cx);
                let typed = (!typed.is_empty()).then_some(Password(typed));
                _ = this.update(cx, |this, cx| {
                    this.open_connection(profile.clone(), typed, window, cx)
                });
            };
            password_dialog(dialog, title.clone(), &field, ok)
        });
        password.update(cx, |input, cx| input.focus(window, cx));
    }

    fn open_connection(
        &mut self,
        mut profile: Profile,
        password: Option<Password>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let root = Self::data(cx).root().to_path_buf();
        connection::view::unlock(&root, &mut profile, cx);
        let unapproved = events::unapproved(&root, &profile);
        if !unapproved.is_empty() {
            self.ask_commands(profile, password, unapproved, window, cx);
            return;
        }
        self.console.generation += 1;
        let generation = self.console.generation;
        let java = self.console.java.clone();
        let profile = connection::preferred(profile, Self::data(cx).root());
        self.console.connecting = true;
        let editor = Self::active_editor(cx).map(|editor| editor.downgrade());
        let task = cx.background_spawn(async move {
            let mut hooks = Hooks::new(&profile);
            let mut ran = hooks.run(Moment::BeforeConnect);
            let opened = connection::open(&java, &profile, password, generation);
            match &opened {
                Ok(_) => ran.extend(hooks.run(Moment::AfterConnect)),
                Err(_) => hooks.stop(),
            }
            (opened, hooks, ran)
        });
        cx.spawn_in(window, async move |this, cx| {
            let (opened, hooks, ran) = task.await;
            _ = this.update_in(cx, |this, window, cx| {
                this.console.connecting = false;
                for line in ran {
                    this.log(line, cx);
                }
                match opened {
                    Ok(active) => {
                        let replaced = connection::global(cx).read(cx).all().iter();
                        let replaced = replaced
                            .filter(|a| a.project == active.project && a.id == active.id)
                            .cloned()
                            .collect::<Vec<_>>();
                        for old in replaced {
                            this.run_disconnect(old, cx);
                        }
                        let session = this.console.session(generation);
                        session.auto_commit = active.behavior.auto_commit;
                        session.isolation = active.behavior.isolation;
                        session.hooks = hooks;
                        this.session.connection = Some(active.name.clone());
                        // The tab which asked, even if another one is current now
                        if let Some(editor) = editor.as_ref().and_then(WeakEntity::upgrade) {
                            let name = active.name.clone();
                            editor.update(cx, |editor, _| editor.chosen = Some(name));
                        }
                        this.log(format!("{} {}", tr("console.connected"), active.name), cx);
                        connection::global(cx).update(cx, |all, cx| all.set(Some(active), cx));
                    }
                    Err(message) => this.report(message, window, cx),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn disconnect(
        &mut self,
        _: &Disconnect,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(active) = self.current_connection(cx) else {
            return;
        };
        self.close_connection(active, window, cx);
    }

    /// Closes the connection of the profile which was chosen in the navigator.
    pub(super) fn disconnect_of(
        &mut self,
        project: &str,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let all = connection::global(cx);
        let mut open = all.read(cx).all().iter();
        let Some(active) = open.find(|a| a.project == project && a.id == id).cloned() else {
            return;
        };
        self.close_connection(active, window, cx);
    }

    pub(super) fn close_connection(
        &mut self,
        active: Arc<Active>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.busy_on(Some(active.generation), window, cx)
            || self.held(Some(active.clone()), window, cx)
        {
            return;
        }
        self.drop_result(active.generation, cx);
        self.console.generation += 1;
        self.run_disconnect(active.clone(), cx);
        self.console.sessions.remove(&active.generation);
        connection::global(cx).update(cx, |all, cx| {
            all.select(active.generation, cx);
            all.set(None, cx);
        });
        cx.notify();
    }

    /// Runs the commands around the end of a connection, which lives until the first of them
    /// are done.
    fn run_disconnect(&mut self, active: Arc<Active>, cx: &mut Context<Self>) {
        let hooks = &mut self.console.session(active.generation).hooks;
        if hooks.is_empty() {
            return;
        }
        let mut hooks = std::mem::take(hooks);
        let task = cx.background_spawn(async move {
            let mut ran = hooks.run(Moment::BeforeDisconnect);
            drop(active);
            hooks.stop();
            ran.extend(hooks.run(Moment::AfterDisconnect));
            ran
        });
        cx.spawn(async move |this, cx| {
            let ran = task.await;
            _ = this.update(cx, |this, cx| {
                for line in ran {
                    this.log(line, cx);
                }
            });
        })
        .detach();
    }

    /// Commands of a profile run only once the user has seen them.
    fn ask_commands(
        &mut self,
        profile: Profile,
        password: Option<Password>,
        commands: Vec<ShellCommand>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let this = cx.weak_entity();
        let lines = commands.iter().map(|command| {
            let directory = command.working_directory.as_deref();
            let directory = directory.map_or(String::new(), |d| format!("  ({d})"));
            format!("{:?}: {}{directory}", command.event, command.command)
        });
        let text = format!(
            "{} {}\n\n{}",
            tr("console.commands_text"),
            profile.name,
            lines.collect::<Vec<_>>().join("\n")
        );
        window.open_alert_dialog(cx, move |alert, _, _| {
            let (this, profile) = (this.clone(), profile.clone());
            let (password, commands) = (password.clone(), commands.clone());
            alert
                .title(tr("console.commands_title"))
                .description(text.clone())
                .ok_text(tr("console.commands_allow"))
                .show_cancel(true)
                .on_ok(move |_, window, cx| {
                    let (this, profile) = (this.clone(), profile.clone());
                    let (password, commands) = (password.clone(), commands.clone());
                    window.defer(cx, move |window, cx| {
                        _ = this.update(cx, |this, cx| {
                            let root = Self::data(cx).root().to_path_buf();
                            match events::approve(&root, &commands) {
                                Ok(()) => this.open_connection(profile, password, window, cx),
                                Err(error) => this.report(error.to_string(), window, cx),
                            }
                        });
                    });
                    true
                })
        });
    }

    pub(super) fn reconnect(&mut self, _: &Reconnect, window: &mut Window, cx: &mut Context<Self>) {
        self.connect(&Connect, window, cx);
    }

    /// Forgets the rows of the connection which were not read; the shown ones stay.
    fn drop_result(&mut self, generation: u64, cx: &mut Context<Self>) {
        if let Some((_, mut open)) = self.console.session(generation).open.take() {
            open.close();
        }
        for tab in &self.console.tabs {
            if tab.generation == generation
                && let Some(grid) = tab.grid.upgrade()
            {
                grid.update(cx, |grid, cx| grid.update(cx, |d| d.more = false));
            }
        }
    }

    pub(super) fn execute_statement(
        &mut self,
        _: &Execute,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.execute(false, window, cx);
    }

    pub(super) fn execute_script(
        &mut self,
        _: &ExecuteScript,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.execute(true, window, cx);
    }

    /// Cancels what runs on the connection of the current tab; other connections go on.
    pub(super) fn cancel_query(&mut self, _: &CancelQuery, _: &mut Window, cx: &mut Context<Self>) {
        let active = self.open_for(Self::active_editor(cx).as_ref(), cx);
        let session = active.and_then(|a| self.console.sessions.get(&a.generation));
        if let Some(cancel) = session.and_then(|session| session.running.as_ref()) {
            cancel.store(true, Ordering::Relaxed);
        }
    }

    /// The selection, else the statement at the cursor or the whole script.
    fn execute(&mut self, script: bool, window: &mut Window, cx: &mut Context<Self>) {
        if Policy::of(cx).sql {
            return self.report(tr("policy.forbidden"), window, cx);
        }
        let Some(editor) = Self::active_editor(cx) else {
            return;
        };
        let state = editor.read(cx).state.read(cx);
        let text = state.value().to_string();
        // The runner counts in UTF-16 code units, the editor in bytes
        let units = |to: usize| text.get(..to).map_or(0, |t| t.encode_utf16().count());
        let selected = state.selected_range();
        let target = if !selected.is_empty() {
            Target::Selection(units(selected.start)..units(selected.end))
        } else if script {
            Target::Script
        } else {
            Target::Current(units(state.cursor()))
        };
        let tab = editor.downgrade();
        self.send(
            Request {
                text,
                target,
                into: Into::Replace,
                tab,
                jump: true,
                on: None,
                confirmed: false,
                all: false,
            },
            false,
            window,
            cx,
        );
    }

    fn send(
        &mut self,
        request: Request,
        approved: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(editor) = request.tab.upgrade() else {
            return;
        };
        if self.console.connecting {
            self.report(tr("console.busy"), window, cx);
            return;
        }
        let active = match request.on {
            Some(on) => connection::global(cx).read(cx).of(on),
            None => self.open_for(Some(&editor), cx),
        };
        let Some(active) = active else {
            match request.on {
                Some(_) => self.report(tr("console.no_profile"), window, cx),
                None => self.connect(&Connect, window, cx),
            }
            return;
        };
        let generation = active.generation;
        // Without the question the statement goes as if it was already answered
        let approved = approved || !Self::confirms(&active, cx);
        if self.busy_on(Some(generation), window, cx) {
            return;
        }
        if active.behavior.kind.confirm_execute && !request.confirmed {
            self.confirm_execution(request, &active.name, window, cx);
            return;
        }
        // A new tab leaves the others as they are
        if !matches!(request.into, Into::NewTab) && self.unsaved_rows(&editor, window, cx) {
            return;
        }
        if request.on.is_none() {
            connection::global(cx).update(cx, |all, cx| all.select(generation, cx));
            editor.update(cx, |editor, _| editor.chosen = Some(active.name.clone()));
        }
        self.drop_result(generation, cx);
        let number = self.result_at(&editor, 0, window, cx);
        let view = self.console.tab(number).and_then(|tab| tab.view.upgrade());
        let page_rows = view.map_or(0, |view| view.read(cx).fetch_size(cx)) as u64;
        let cancel = Arc::new(AtomicBool::new(false));
        let session = self.console.session(generation);
        session.running = Some(cancel.clone());
        let values = Self::data(cx).values();
        let scope = Self::scope(&active);
        let errors = match values.effective(&scope, SCRIPT_ERRORS).as_str() {
            Some("stop_commit") => ErrorHandling::StopCommit,
            Some("ignore") => ErrorHandling::Ignore,
            _ => ErrorHandling::StopRollback,
        };
        let manual = (!session.auto_commit).then(|| {
            match values.effective(&scope, SCRIPT_COMMIT).as_str() {
                Some("at_end") => CommitType::AtEnd,
                Some("autocommit") => CommitType::Autocommit,
                _ => CommitType::NoCommit,
            }
        });
        let job = Job {
            errors,
            manual,
            text: request.text.clone(),
            target: request.target.clone(),
            approved,
            page_rows,
            operation: session.operation,
        };
        let mut variables = session.variables.clone();
        let started = Instant::now();
        let task = cx.background_spawn(async move {
            let ran = run(&active, &job, &mut variables, &cancel);
            (ran, variables)
        });
        cx.spawn_in(window, async move |this, cx| {
            let (ran, variables) = task.await;
            _ = this.update_in(cx, |this, window, cx| {
                this.console.session(generation).running = None;
                match ran {
                    Some(ran) => {
                        this.console.session(generation).variables = variables;
                        this.print(&request.tab, &request.text, &ran, cx);
                        this.finished(ran, request, started.elapsed(), window, cx);
                    }
                    None => this.confirm_dangerous(request, window, cx),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn confirm_execution(
        &mut self,
        request: Request,
        connection: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let this = cx.weak_entity();
        let text = format!("{} {connection}", tr("console.confirm_text"));
        window.open_alert_dialog(cx, move |alert, _, _| {
            let (this, mut request) = (this.clone(), request.clone());
            request.confirmed = true;
            alert
                .title(tr("console.confirm_title"))
                .description(text.clone())
                .ok_text(tr("command.execute"))
                .show_cancel(true)
                .on_ok(move |_, window, cx| {
                    let (this, request) = (this.clone(), request.clone());
                    window.defer(cx, move |window, cx| {
                        _ = this.update(cx, |this, cx| this.send(request, false, window, cx));
                    });
                    true
                })
        });
    }

    fn confirm_dangerous(&mut self, request: Request, window: &mut Window, cx: &mut Context<Self>) {
        let this = cx.weak_entity();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let (this, request) = (this.clone(), request.clone());
            alert
                .title(tr("console.danger_title"))
                .description(tr("console.danger_text"))
                .ok_text(tr("command.execute"))
                .show_cancel(true)
                .on_ok(move |_, window, cx| {
                    let (this, request) = (this.clone(), request.clone());
                    window.defer(cx, move |window, cx| {
                        _ = this.update(cx, |this, cx| this.send(request, true, window, cx));
                    });
                    true
                })
        });
    }

    fn finished(
        &mut self,
        mut ran: Ran,
        request: Request,
        elapsed: Duration,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let generation = ran.generation;
        let session = self.console.session(generation);
        session.operation = ran.operation;
        if ran.ended {
            session.pending = 0;
        } else if !session.auto_commit {
            session.pending += ran.sent;
        }
        self.remember(std::mem::take(&mut ran.history), cx);
        // The statements may have created or changed what the names of the script mean
        if let Some(tab) = request.tab.upgrade() {
            tab.update(cx, |tab, cx| tab.metadata_changed(cx));
        }
        if let Some(at) = ran.error_at.filter(|_| request.jump) {
            self.jump(&request, at, window, cx);
        }
        // the last message is shown, all are kept in the log
        let last = ran.messages.last().cloned();
        for message in ran.messages {
            self.log(message, cx);
        }
        if let Some((sql, pragma)) = ran.export.take() {
            self.export_pragma(sql, &pragma, generation, window, cx);
        }
        if ran.results.is_empty() {
            if let Some(mut open) = ran.open.take() {
                open.close();
            }
            if let Some(last) = last {
                window.push_notification(last, cx);
            }
            return;
        }
        if let Some(last) = last.filter(|_| ran.error_at.is_some()) {
            window.push_notification(last, cx);
        }
        // The script tab may have been closed meanwhile
        let Some(editor) = request.tab.upgrade() else {
            if let Some(mut open) = ran.open.take() {
                open.close();
            }
            return;
        };
        let count = ran.results.len();
        for (index, result) in ran.results.into_iter().enumerate() {
            let number = match &request.into {
                Into::Replace => self.result_at(&editor, index, window, cx),
                Into::NewTab => self.new_result(&editor, window, cx),
                Into::Again(number, _) => *number,
            };
            // Only the last statement may have rows left to read
            let open = (index + 1 == count).then(|| ran.open.take()).flatten();
            self.show_in(number, result, &request.into, open, elapsed, window, cx);
        }
        if matches!(request.into, Into::Replace) {
            editor.update(cx, |editor, cx| editor.close_results_from(count.max(1), cx));
        }
        // only the last statement has rows left to read
        if let (true, Some((number, _))) = (request.all, &self.console.session(generation).open) {
            let number = *number;
            self.fetch(number, true, window, cx);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn show_in(
        &mut self,
        number: usize,
        result: Shown,
        into: &Into,
        open: Option<Execution>,
        elapsed: Duration,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Shown {
            columns,
            rows,
            sql,
            generation,
            nested,
        } = result;
        let Some(view) = self.console.tab(number).and_then(|tab| tab.view.upgrade()) else {
            return;
        };
        let (columns, rows) = plan_table(&sql, columns, rows);
        let mut table = Table::new(columns.len(), TABLE_LIMIT);
        if table.append(rows).is_err() {
            self.report(tr("console.too_large"), window, cx);
            return;
        }
        if open.is_none() {
            table.finish();
        }
        let again = matches!(into, Into::Again(..));
        let sql = match into {
            Into::Again(_, base) => base.clone(),
            _ => sql,
        };
        let read_only = connection::global(cx)
            .read(cx)
            .of(generation)
            .is_some_and(|active| active.behavior.read_only);
        let writable = !read_only && save::source_table(&sql).is_some();
        let names: Vec<String> = columns.iter().map(|(name, _)| name.clone()).collect();
        let model = connection::global(cx)
            .read(cx)
            .of(generation)
            .map(|active| self.virtual_model(&active, cx));
        let colors = model.as_ref().map(|model| model.colors(&sql, &names));
        let stripes = model.as_ref().and_then(|model| model.stripes(&sql, &names));
        let transforms = model.as_ref().map(|model| model.transforms(&sql, &names));
        let kept = model.map(|model| model.view(&sql)).unwrap_or_default();
        let types = columns.iter().map(|(_, kind)| kind.clone()).collect();
        let more = open.is_some();
        let mut shown = Grid::new(table, names);
        if let Some(active) = connection::global(cx).read(cx).of(generation) {
            shown.formats = Formats::new(&Self::data(cx).values(), &Self::scope(&active));
        }
        let grid = view.update(cx, |view, cx| {
            if !again {
                view.new_statement(window, cx);
            }
            let grid = view.show(shown, elapsed, !writable, window, cx);
            view.set_source(sql.clone(), types, cx);
            grid
        });
        if !nested.is_empty() {
            view.update(cx, |view, cx| view.expand(&nested, cx));
        }
        grid.update(cx, |grid, cx| {
            grid.update(cx, |d| {
                d.more = more;
                d.grid.transforms.extend(transforms.unwrap_or_default());
                d.paint(colors.unwrap_or_default(), stripes);
            })
        });
        if let Some(open) = open {
            self.console.session(generation).open = Some((number, open));
        }
        if let Some(tab) = self.console.tabs.iter_mut().find(|t| t.number == number) {
            tab.grid = grid.downgrade();
            tab.sql = Some(sql);
            tab.columns = columns;
            tab.generation = generation;
        }
        if !again && !kept.is_empty() {
            view.update(cx, |view, cx| view.restore(&kept, window, cx));
        }
    }

    /// A tab more of results for the script, which is shown.
    fn new_result(
        &mut self,
        editor: &Entity<EditorPanel>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> usize {
        // Views of closed tabs are gone
        self.console.tabs.retain(|tab| tab.view.upgrade().is_some());
        self.console.last_number += 1;
        let number = self.console.last_number;
        let view = cx.new(|cx| ResultsView::new(window, cx));
        if let Some(active) = self.open_for(Some(editor), cx) {
            let values = Self::data(cx).values();
            let size = values.effective(&Self::scope(&active), FETCH_SIZE);
            view.update(cx, |view, cx| {
                view.set_fetch_size(size.to_string(), window, cx)
            });
        }
        let place = editor.read(cx).results.len();
        view.update(cx, |view, _| view.number = place);
        cx.subscribe_in(&view, window, move |this, _, event, window, cx| {
            this.result_event(number, event, window, cx)
        })
        .detach();
        self.console.tabs.push(Tab {
            number,
            owner: editor.downgrade(),
            view: view.downgrade(),
            grid: WeakEntity::new_invalid(),
            sql: None,
            columns: Vec::new(),
            generation: 0,
        });
        editor.update(cx, |editor, cx| editor.add_result(view, cx));
        number
    }

    fn scope(active: &Active) -> Scope {
        Scope::Connection(active.project.clone(), active.id.clone())
    }

    /// Whether the statements of an edit of the rows are shown before they are sent.
    fn confirms_save(&self, number: usize, cx: &mut App) -> bool {
        let generation = self.console.tab(number).map(|tab| tab.generation);
        let active = generation.and_then(|g| connection::global(cx).read(cx).of(g));
        let scope = active.map_or(Scope::Global, |active| Self::scope(&active));
        Self::data(cx).values().effective(&scope, CONFIRM_SAVE) != false
    }

    fn toggle_confirm_save(&mut self, number: usize, window: &mut Window, cx: &mut Context<Self>) {
        let on = !self.confirms_save(number, cx);
        let data = Self::data(cx);
        let mut values = data.values();
        values.set(&Scope::Global, CONFIRM_SAVE, Some(on.into()));
        if let Err(error) = data.save_values(values) {
            self.report(error.to_string(), window, cx);
        }
    }

    fn confirms(active: &Active, cx: &App) -> bool {
        let values = Self::data(cx).values();
        values.effective(&Self::scope(active), CONFIRM_DANGEROUS) != false
    }

    /// The number of the tab of results at the place, a new one if there are not so many.
    fn result_at(
        &mut self,
        editor: &Entity<EditorPanel>,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> usize {
        let view = editor.read(cx).free_result(index);
        let number = view.and_then(|view| {
            let view = view.downgrade();
            self.console.tabs.iter().find(|tab| tab.view == view)
        });
        match number {
            Some(tab) => tab.number,
            None => self.new_result(editor, window, cx),
        }
    }

    /// The first tab of results of the current script, made if it has none.
    pub fn result_view(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Entity<ResultsView>> {
        let editor = Self::active_editor(cx)?;
        let number = self.result_at(&editor, 0, window, cx);
        self.console.tab(number).and_then(|tab| tab.view.upgrade())
    }

    /// Puts the cursor where the statement is wrong, if the script is still the same.
    fn jump(&mut self, request: &Request, at: usize, window: &mut Window, cx: &mut Context<Self>) {
        // Not of a tab which the user has left
        let editor = Self::active_editor(cx).filter(|e| e.downgrade() == request.tab);
        let Some(editor) = editor else {
            return;
        };
        let state = editor.read(cx).state.clone();
        if state.read(cx).value().as_ref() != request.text {
            return;
        }
        let mut units = 0;
        let found = request.text.char_indices().find(|(_, c)| {
            let here = units >= at;
            units += c.len_utf16();
            here
        });
        let offset = found.map_or(request.text.len(), |(offset, _)| offset);
        state.update(cx, |state, cx| {
            state.set_selected_range(offset..offset, cx);
            state.focus(window, cx);
        });
    }

    fn remember(&mut self, entries: Vec<history::Entry>, cx: &mut Context<Self>) {
        if let Err(error) = history::append(Self::data(cx).root(), &entries) {
            self.log(error, cx);
        }
    }

    pub(super) fn query_history(
        &mut self,
        _: &QueryHistory,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let entries = Arc::new(history::load(Self::data(cx).root()));
        let state = cx.new(|cx| CommandState::new(window, cx));
        let this = cx.weak_entity();
        let palette = state.clone();
        window.open_dialog(cx, move |dialog, _, _| {
            let (this, entries) = (this.clone(), entries.clone());
            let items = entries.iter().map(|entry| {
                let line = entry.sql.split_whitespace().collect::<Vec<_>>().join(" ");
                CommandItem::new().label(format!("{line}  ·  {}", entry.connection))
            });
            dialog.close_button(false).child(
                Command::new(&state)
                    .placeholder(tr("command.history"))
                    .items(items)
                    .on_confirm(move |index, window, cx| {
                        window.close_dialog(cx);
                        if let Some(entry) = entries.get(index.row) {
                            let sql = entry.sql.clone();
                            _ = this.update(cx, |this, cx| this.open_sql(sql, window, cx));
                        }
                    }),
            )
        });
        palette.update(cx, |state, cx| state.focus(window, cx));
    }

    /// A new script with the statement; nothing is run.
    pub(super) fn open_sql(&mut self, sql: String, window: &mut Window, cx: &mut Context<Self>) {
        let number = self.next_number(cx);
        self.open(Source::New(number), window, cx);
        if let Some(editor) = Self::active_editor(cx) {
            let state = editor.read(cx).state.clone();
            state.update(cx, |state, cx| state.set_value(sql, window, cx));
        }
    }

    /// The one statement under the cursor or selected.
    pub(super) fn statement(&mut self, cx: &mut Context<Self>) -> Option<String> {
        let editor = Self::active_editor(cx)?;
        let state = editor.read(cx).state.read(cx);
        let text = state.value().to_string();
        let dialect = bobr_sql::Dialect::PostgreSql;
        let splitter = Splitter::new(dialect, Options::default());
        let selected = state.selected_range();
        if !selected.is_empty() {
            let mut found = splitter.split(&text[selected]).into_iter();
            return match (found.next(), found.next()) {
                (Some(one), None) => Some(one.text),
                _ => None,
            };
        }
        let units = text.get(..state.cursor())?.encode_utf16().count();
        let script = bobr_sql::Script::new(&text);
        splitter
            .statement_at(&script, units)
            .map(|element| element.text)
    }

    pub(super) fn explain_plan(
        &mut self,
        _: &ExplainPlan,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if Policy::of(cx).sql {
            return self.report(tr("policy.forbidden"), window, cx);
        }
        let Some(statement) = self.statement(cx) else {
            self.report(tr("console.one_statement"), window, cx);
            return;
        };
        // With the options given, what follows has to be a statement: `ANALYZE`, which would
        // run it, is a syntax error there
        let text = format!("{PLAN_OF} {statement}");
        let end = text.encode_utf16().count();
        let Some(editor) = Self::active_editor(cx) else {
            return;
        };
        let request = Request {
            text,
            target: Target::Selection(0..end),
            into: Into::Replace,
            tab: editor.downgrade(),
            jump: false,
            on: None,
            confirmed: false,
            all: false,
        };
        // Nothing is run, so nothing is asked about. A semicolon could start a second
        // statement, which the usual question then covers.
        let approved = !statement.contains(';');
        self.send(request, approved, window, cx);
    }

    pub(super) fn toggle_results(
        &mut self,
        _: &ToggleResults,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(editor) = Self::active_editor(cx) {
            editor.update(cx, |editor, cx| editor.toggle_results(cx));
        }
    }

    pub(super) fn switch_panel(
        &mut self,
        _: &SwitchPanel,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(editor) = Self::active_editor(cx) {
            editor.update(cx, |editor, cx| editor.switch_panel(window, cx));
        }
    }

    pub(super) fn turn_results(&mut self, _: &TurnResults, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(editor) = Self::active_editor(cx) {
            editor.update(cx, |editor, cx| editor.turn_results(cx));
        }
    }

    /// Turns the SQL terminal of the current tab on or off.
    pub(super) fn sql_terminal(
        &mut self,
        _: &SqlTerminal,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(editor) = Self::active_editor(cx) else {
            return;
        };
        let on = editor.read(cx).terminal.is_none();
        editor.update(cx, |editor, _| editor.terminal = on.then(String::new));
        if on {
            self.show_terminal(window, cx);
        } else if let Some(panel) = self.console.terminal.take().and_then(|p| p.upgrade()) {
            self.area
                .update(cx, |area, cx| area.remove_panel(panel, window, cx));
        }
        cx.update_global::<Shared, _>(|_, _| {});
    }

    fn show_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.area.read(cx).has_dock(DockPlacement::Bottom) {
            self.open_lower(window, cx);
        } else if !self.area.read(cx).is_dock_open(DockPlacement::Bottom) {
            self.area.update(cx, |area, cx| {
                area.toggle_dock(DockPlacement::Bottom, window, cx)
            });
        }
        let shown = self.console.terminal.as_ref().and_then(WeakEntity::upgrade);
        let panel = shown.unwrap_or_else(|| {
            let panel = cx.new(TerminalPanel::new);
            self.console.terminal = Some(panel.downgrade());
            let handle = panel_handle(panel.clone());
            self.area.update(cx, |area, cx| {
                area.add_panel_view(handle, DockPlacement::Bottom, None, window, cx)
            });
            panel
        });
        let id = panel_handle(panel).panel_id(cx);
        self.area
            .update(cx, |area, cx| area.select_panel(id, window, cx));
    }

    /// Writes what a run answered to the terminal of its tab, if that is on.
    fn print(&mut self, editor: &WeakEntity<EditorPanel>, sql: &str, ran: &Ran, cx: &mut App) {
        let Some(editor) = editor.upgrade() else {
            return;
        };
        if editor.read(cx).terminal.is_none() {
            return;
        }
        let mut text = format!("> {}\n", sql.trim());
        for result in &ran.results {
            text += &terminal::table(&result.columns, &result.rows);
            text += &format!("{}: {}\n", tr("console.fetched"), result.rows.len());
        }
        for message in &ran.messages {
            text += message;
            text.push('\n');
        }
        text.push('\n');
        editor.update(cx, |editor, _| {
            if let Some(kept) = &mut editor.terminal {
                terminal::append(kept, &text);
            }
        });
        cx.update_global::<Shared, _>(|_, _| {});
    }

    pub(super) fn execute_new_tab(
        &mut self,
        _: &ExecuteNewTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(statement) = self.statement(cx) else {
            self.report(tr("console.one_statement"), window, cx);
            return;
        };
        let end = statement.encode_utf16().count();
        let Some(editor) = Self::active_editor(cx) else {
            return;
        };
        let request = Request {
            text: statement,
            target: Target::Selection(0..end),
            into: Into::NewTab,
            tab: editor.downgrade(),
            jump: false,
            on: None,
            confirmed: false,
            all: false,
        };
        self.send(request, false, window, cx);
    }

    fn unsaved_rows(
        &mut self,
        editor: &Entity<EditorPanel>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let unsaved = editor.read(cx).unsaved_results(cx);
        if unsaved {
            self.report(tr("console.unsaved_rows"), window, cx);
        }
        unsaved
    }

    fn result_event(
        &mut self,
        number: usize,
        event: &ResultsEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            ResultsEvent::FetchMore | ResultsEvent::Grid(GridEvent::NeedRows) => {
                self.fetch(number, false, window, cx)
            }
            ResultsEvent::FetchAll => self.fetch(number, true, window, cx),
            ResultsEvent::Refresh => {
                let condition = self
                    .console
                    .tab(number)
                    .and_then(|tab| tab.view.upgrade())
                    .map(|view| view.read(cx).condition().to_owned())
                    .unwrap_or_default();
                self.query_again(number, condition, window, cx)
            }
            ResultsEvent::Filter(condition) => {
                self.query_again(number, condition.clone(), window, cx)
            }
            ResultsEvent::Save { commit } => self.save_rows(number, *commit, window, cx),
            ResultsEvent::ToggleConfirmSave => self.toggle_confirm_save(number, window, cx),
            ResultsEvent::Export => self.export_rows(number, window, cx),
            ResultsEvent::OpenWith(format) => self.open_result_with(number, format, window, cx),
            ResultsEvent::Generate(what) => self.generate_rows(number, *what, window, cx),
            ResultsEvent::Virtual(action) => self.change_virtual_model(number, action, window, cx),
            ResultsEvent::Side { panel, sql } => {
                self.side_query(number, panel, sql.clone(), window, cx)
            }
            ResultsEvent::Grid(GridEvent::LoadValue { row, column }) => {
                self.load_value(number, *row, *column, window, cx)
            }
            ResultsEvent::Grid(GridEvent::EditRefused(message)) => {
                self.report(message.clone(), window, cx)
            }
            _ => {}
        }
    }

    /// Runs the query of a panel of a result on the connection of that result, which keeps its
    /// unread rows. With a manual transaction the query is part of it, as in DBeaver.
    fn side_query(
        &mut self,
        number: usize,
        panel: &'static str,
        sql: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.console.tab(number) else {
            return;
        };
        let (view, generation) = (tab.view.clone(), tab.generation);
        let active = connection::global(cx).read(cx).of(generation);
        let problem = match &active {
            None => Some(tr("console.no_profile")),
            Some(_) if self.console.running(generation) => Some(tr("console.busy")),
            Some(_) => None,
        };
        let (Some(active), None) = (active, &problem) else {
            let problem = problem.unwrap_or_default();
            _ = view.update(cx, |view, cx| view.answer(panel, &sql, Err(problem), cx));
            return;
        };
        let cancel = Arc::new(AtomicBool::new(false));
        let session = self.console.session(generation);
        session.operation += 1;
        let operation = session.operation;
        session.running = Some(cancel.clone());
        let text = sql.clone();
        let task =
            cx.background_spawn(async move {
                let cancelled = || cancel.load(Ordering::Relaxed);
                let mut answer = Rows::default();
                let outcome =
                    statements(&active, operation).execute(&text, &cancelled, &mut |event| {
                        match event {
                            Event::Columns(columns) => {
                                answer.columns = columns.into_iter().map(|c| c.name).collect();
                            }
                            Event::Rows(page) => answer.rows.extend(page),
                            _ => {}
                        }
                    });
                match outcome {
                    Outcome::Completed { .. } => Ok(answer),
                    Outcome::Failed(failure) => Err(failure.message),
                    Outcome::Unknown(message) => Err(message),
                    Outcome::Canceled => Err(tr("results.panel.cancelled")),
                }
            });
        cx.spawn_in(window, async move |this, cx| {
            let answer = task.await;
            _ = this.update(cx, |this, cx| {
                let session = this.console.session(generation);
                session.running = None;
                // the query took the next number
                session.operation += 1;
                _ = view.update(cx, |view, cx| view.answer(panel, &sql, answer, cx));
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// "Generate SQL" for the selected rows. The key of their table is read on the connection
    /// of the result, which keeps its unread rows.
    fn generate_rows(
        &mut self,
        number: usize,
        what: Generate,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.console.tab(number) else {
            return;
        };
        let generation = tab.generation;
        let columns = tab.columns.clone();
        let table = tab.sql.as_deref().and_then(save::source_table);
        let grid = tab.grid.upgrade();
        if self.busy_on(Some(generation), window, cx) {
            return;
        }
        let Some(active) = connection::global(cx).read(cx).of(generation) else {
            self.report(tr("console.no_profile"), window, cx);
            return;
        };
        let (Some(table), Some(grid)) = (table, grid) else {
            self.report(tr("console.generate_no_table"), window, cx);
            return;
        };
        // The values are taken now, before anything else happens to the grid
        let data = &grid.read(cx).state.read(cx).delegate().grid;
        let shown = data.columns.visible();
        let selected: Vec<_> = data.selection.as_ref().map_or_else(Vec::new, |selection| {
            selection.row_ids(&data.table).collect()
        });
        let mut rows = Vec::new();
        for id in selected {
            let Some(values) = data.row(id) else {
                continue;
            };
            let row: Option<Vec<Option<String>>> = shown
                .iter()
                .map(|&column| match &values[column] {
                    Value::Null => Some(None),
                    value => changes::literal(value, Dialect::Postgres).map(Some),
                })
                .collect();
            let Some(row) = row else {
                self.report(tr("console.generate_unwritable"), window, cx);
                return;
            };
            rows.push(row);
        }
        if rows.is_empty() {
            self.report(tr("console.generate_no_rows"), window, cx);
            return;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        let session = self.console.session(generation);
        session.operation += 1;
        let operation = session.operation;
        session.running = Some(cancel.clone());
        let model = self.virtual_model(&active, cx);
        let task = cx.background_spawn(async move {
            let cancelled = || cancel.load(Ordering::Relaxed);
            let target = save::target(
                &mut statements(&active, operation),
                &table,
                &columns,
                Some(&model),
                &cancelled,
            )?;
            Ok::<_, String>(generate::rows(
                what,
                &table,
                target.as_ref(),
                &columns,
                &shown,
                rows,
            ))
        });
        cx.spawn_in(window, async move |this, cx| {
            let script = task.await;
            _ = this.update_in(cx, |this, window, cx| {
                let session = this.console.session(generation);
                session.running = None;
                // the query of the key took the next number
                session.operation += 1;
                match script {
                    Ok(script) => this.open_sql(script, window, cx),
                    Err(message) => this.report(message, window, cx),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Finds the table of the result and shows the statements before any of them is sent.
    fn save_rows(
        &mut self,
        number: usize,
        commit: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.console.tab(number) else {
            return;
        };
        if self.busy_on(Some(tab.generation), window, cx) {
            return;
        }
        let Some(tab) = self.console.tab(number) else {
            return;
        };
        // The rows are written where they came from, whatever tab is current
        let Some(active) = connection::global(cx).read(cx).of(tab.generation) else {
            self.report(tr("console.no_profile"), window, cx);
            return;
        };
        let table = tab.sql.as_deref().and_then(save::source_table);
        let (Some(table), Some(grid)) = (table, tab.grid.upgrade()) else {
            return;
        };
        let columns = tab.columns.clone();
        grid.update(cx, |grid, cx| grid.finish_edit(true, cx));
        // The key is asked for on the same session, so the open result is closed first
        let generation = active.generation;
        self.drop_result(generation, cx);
        let cancel = Arc::new(AtomicBool::new(false));
        let session = self.console.session(generation);
        session.operation += 1;
        let operation = session.operation;
        session.running = Some(cancel.clone());
        let model = self.virtual_model(&active, cx);
        let task = cx.background_spawn(async move {
            let cancelled = || cancel.load(Ordering::Relaxed);
            save::target(
                &mut statements(&active, operation),
                &table,
                &columns,
                Some(&model),
                &cancelled,
            )
        });
        cx.spawn_in(window, async move |this, cx| {
            let target = task.await;
            _ = this.update_in(cx, |this, window, cx| {
                let session = this.console.session(generation);
                session.running = None;
                // the query of the key took the next number
                session.operation += 1;
                let grid = this.console.tab(number).and_then(|tab| tab.grid.upgrade());
                let Some(grid) = grid else {
                    return;
                };
                let planned = match target {
                    Ok(Some(target)) => {
                        let delegate = grid.read(cx).state.read(cx).delegate();
                        save::plan(&delegate.grid.table, &target)
                    }
                    Ok(None) => Err(tr("console.no_key")),
                    Err(message) => Err(message),
                };
                match planned {
                    Ok(statements) if this.confirms_save(number, cx) => {
                        this.confirm_save(number, statements, commit, window, cx)
                    }
                    Ok(statements) => {
                        this.write_rows(number, Arc::new(statements), commit, window, cx)
                    }
                    Err(message) => this.report(message, window, cx),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Reads the rest of a value of which the page brought the beginning, for the Value panel.
    fn load_value(
        &mut self,
        number: usize,
        row: RowId,
        column: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.console.tab(number) else {
            return;
        };
        if self.busy_on(Some(tab.generation), window, cx) {
            return;
        }
        let Some(tab) = self.console.tab(number) else {
            return;
        };
        let Some(active) = connection::global(cx).read(cx).of(tab.generation) else {
            self.report(tr("console.no_profile"), window, cx);
            return;
        };
        let table = tab.sql.as_deref().and_then(save::source_table);
        let (Some(table), Some(grid)) = (table, tab.grid.upgrade()) else {
            self.report(tr("console.no_key"), window, cx);
            return;
        };
        let columns = tab.columns.clone();
        let cells = &grid.read(cx).state.read(cx).delegate().grid.table;
        // the key of the row in the database is the one it had when it was read
        let Some(cells) = cells.original(row).or_else(|| cells.row(row)) else {
            return;
        };
        let binary = columns.get(column).is_some_and(|(_, kind)| kind == "bytea");
        let writable = !active.behavior.read_only;
        // the key is asked for on the same session, so the open result is closed first
        let generation = active.generation;
        self.drop_result(generation, cx);
        let cancel = Arc::new(AtomicBool::new(false));
        let session = self.console.session(generation);
        session.operation += 1;
        let operation = session.operation;
        session.running = Some(cancel.clone());
        let model = self.virtual_model(&active, cx);
        let task = cx.background_spawn(async move {
            let cancelled = || cancel.load(Ordering::Relaxed);
            let mut connection = statements(&active, operation);
            let value =
                match save::target(&mut connection, &table, &columns, Some(&model), &cancelled) {
                    Ok(Some(target)) => save::whole_value(
                        &mut connection,
                        &target,
                        &cells,
                        column,
                        binary,
                        &cancelled,
                    ),
                    Ok(None) => Err(tr("console.no_key").to_string()),
                    Err(message) => Err(message),
                };
            (value, connection.operation)
        });
        cx.spawn_in(window, async move |this, cx| {
            let (value, operation) = task.await;
            _ = this.update_in(cx, |this, window, cx| {
                let session = this.console.session(generation);
                session.running = None;
                session.operation = operation;
                match value {
                    Ok(value) => {
                        let target = CellTarget {
                            grid: grid.downgrade(),
                            row,
                            column,
                            writable,
                        };
                        crate::layout::value::select_cell(Some(&value), Some(target), cx);
                    }
                    // empty when the user cancelled
                    Err(message) if message.is_empty() => {}
                    Err(message) => this.report(message, window, cx),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn confirm_save(
        &mut self,
        number: usize,
        planned: Vec<Dml>,
        commit: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let script: Vec<&str> = planned.iter().map(|dml| dml.sql.as_str()).collect();
        let script = script.join(";\n");
        let planned = Arc::new(planned);
        let this = cx.weak_entity();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let (this, planned) = (this.clone(), planned.clone());
            alert
                .title(tr("console.save_title"))
                .description(script.clone())
                .ok_text(tr("command.save"))
                .show_cancel(true)
                .on_ok(move |_, window, cx| {
                    let (this, planned) = (this.clone(), planned.clone());
                    window.defer(cx, move |window, cx| {
                        _ = this.update(cx, |this, cx| {
                            this.write_rows(number, planned, commit, window, cx)
                        });
                    });
                    true
                })
        });
    }

    fn write_rows(
        &mut self,
        number: usize,
        planned: Arc<Vec<Dml>>,
        commit: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let generation = self.console.tab(number).map(|tab| tab.generation);
        if self.busy_on(generation, window, cx) {
            return;
        }
        let Some(active) = generation.and_then(|g| connection::global(cx).read(cx).of(g)) else {
            return;
        };
        let generation = active.generation;
        let cancel = Arc::new(AtomicBool::new(false));
        let session = self.console.session(generation);
        let manual = !session.auto_commit;
        let operation = session.operation;
        // savepoint, statements and release
        session.operation += planned.len() as u64 + 3;
        session.running = Some(cancel.clone());
        let task = cx.background_spawn(async move {
            let cancelled = || cancel.load(Ordering::Relaxed);
            save::write(
                &mut statements(&active, operation),
                &planned,
                manual,
                &cancelled,
            )?;
            // without auto-commit the changes wait for a commit, which this save may bring
            let committed = (manual && commit).then(|| {
                transaction(
                    &active.worker,
                    active.session,
                    Transaction::Commit,
                    TRANSACTION_WAIT,
                )
            });
            Ok::<_, String>(committed)
        });
        cx.spawn_in(window, async move |this, cx| {
            let written = task.await;
            _ = this.update_in(cx, |this, window, cx| {
                let session = this.console.session(generation);
                session.running = None;
                if manual {
                    session.pending += 1;
                }
                match written {
                    Ok(committed) => {
                        match committed {
                            Some(Ok(())) => this.console.session(generation).pending = 0,
                            Some(Err((outcome, _))) => this.report(
                                format!("{:?} ({outcome:?})", Transaction::Commit),
                                window,
                                cx,
                            ),
                            None => {}
                        }
                        // What the database holds now is read again
                        let grid = this.console.tab(number).and_then(|tab| tab.grid.upgrade());
                        if let Some(grid) = grid {
                            grid.update(cx, |grid, cx| grid.change(cx, Grid::revert));
                        }
                        this.log(tr("console.saved"), cx);
                        this.query_again(number, String::new(), window, cx);
                    }
                    Err(message) => this.report(message, window, cx),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Runs the statement of the shown result again, under an SQL condition on its rows.
    fn query_again(
        &mut self,
        number: usize,
        condition: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.console.tab(number) else {
            return;
        };
        let (Some(sql), on, owner) = (tab.sql.clone(), tab.generation, tab.owner.clone()) else {
            return;
        };
        let order = tab
            .view
            .upgrade()
            .map(|view| view.read(cx).order_by())
            .unwrap_or_default();
        // On lines of their own, so that a comment at the end of either does not eat the rest
        let inner = sql.trim_end_matches(|c: char| c == ';' || c.is_whitespace());
        let text = match (condition.trim().is_empty(), order.is_empty()) {
            (true, true) => sql.clone(),
            (true, false) => format!("SELECT * FROM (\n{inner}\n) AS bobr_filter{order}"),
            (false, _) => {
                format!("SELECT * FROM (\n{inner}\n) AS bobr_filter WHERE (\n{condition}\n){order}")
            }
        };
        let end = text.encode_utf16().count();
        // As one statement: a selection of the whole text. Refreshing again filters the statement
        // itself, not the filtered one.
        let request = Request {
            text,
            target: Target::Selection(0..end),
            into: Into::Again(number, sql),
            tab: owner,
            jump: false,
            on: Some(on),
            confirmed: false,
            all: false,
        };
        self.send(request, false, window, cx);
    }

    fn fetch(&mut self, number: usize, all: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.console.tab(number) else {
            return;
        };
        let (Some(sql), generation) = (tab.sql.clone(), tab.generation) else {
            return;
        };
        let session = self.console.session(generation);
        let ours = session.open.as_ref().is_some_and(|(tab, _)| *tab == number);
        if session.running.is_some() || !ours {
            return;
        }
        let Some((_, open)) = session.open.take() else {
            return;
        };
        let cancel = Arc::new(AtomicBool::new(false));
        session.running = Some(cancel.clone());
        let task = cx.background_spawn(async move {
            let mut rows = Vec::new();
            let mut open = Some(open);
            let mut outcome = Outcome::Canceled;
            while let Some(mut execution) = open.take() {
                if all {
                    execution.read_ahead();
                }
                let cancelled = || cancel.load(Ordering::Relaxed);
                (outcome, open) = next_page(&sql, execution, &cancelled, &mut |event| {
                    if let Event::Rows(page) = event {
                        rows.extend(page);
                    }
                });
                if !all || cancel.load(Ordering::Relaxed) {
                    break;
                }
            }
            (rows, open, outcome)
        });
        cx.spawn_in(window, async move |this, cx| {
            let (rows, open, outcome) = task.await;
            _ = this.update_in(cx, |this, window, cx| {
                let more = open.is_some();
                let session = this.console.session(generation);
                session.running = None;
                session.open = open.map(|open| (number, open));
                let mut refused = false;
                let grid = this.console.tab(number).and_then(|tab| tab.grid.upgrade());
                if let Some(grid) = grid {
                    grid.update(cx, |grid, cx| {
                        grid.update(cx, |delegate| {
                            delegate.more = more;
                            refused = delegate.grid.table.append(rows).is_err();
                        })
                    });
                }
                if refused {
                    this.drop_result(generation, cx);
                    this.report(tr("console.too_large"), window, cx);
                }
                match outcome {
                    Outcome::Failed(failure) => this.report(failure.message, window, cx),
                    Outcome::Unknown(message) => this.report(message, window, cx),
                    _ => {}
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn commit(&mut self, _: &Commit, window: &mut Window, cx: &mut Context<Self>) {
        self.end_transaction(Transaction::Commit, window, cx);
    }

    pub(super) fn rollback(&mut self, _: &Rollback, window: &mut Window, cx: &mut Context<Self>) {
        self.end_transaction(Transaction::Rollback, window, cx);
    }

    pub(super) fn auto_commit(
        &mut self,
        _: &AutoCommit,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.end_transaction(Transaction::AutoCommit(true), window, cx);
    }

    pub(super) fn manual_commit(
        &mut self,
        _: &ManualCommit,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.end_transaction(Transaction::AutoCommit(false), window, cx);
    }

    fn end_transaction(
        &mut self,
        action: Transaction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(active) = self.current_connection(cx) {
            self.end_transaction_of(active, action, window, cx);
        }
    }

    /// The level of the transactions which begin after this, as the menu of the toolbar says.
    pub(super) fn set_isolation(
        &mut self,
        level: i32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(active) = self.current_connection(cx) else {
            return;
        };
        let generation = active.generation;
        if self.busy_on(Some(generation), window, cx) {
            return;
        }
        if self.console.session(generation).pending > 0 {
            self.report(tr("console.isolation_in_transaction"), window, cx);
            return;
        }
        let name = match level {
            4 => "REPEATABLE READ",
            8 => "SERIALIZABLE",
            _ => "READ COMMITTED",
        };
        self.drop_result(generation, cx);
        let session = self.console.session(generation);
        session.operation += 1;
        let (operation, manual) = (session.operation, !session.auto_commit);
        session.running = Some(Arc::default());
        let task = cx.background_spawn(async move {
            let sql = format!("SET SESSION CHARACTERISTICS AS TRANSACTION ISOLATION LEVEL {name}");
            let mut connection = statements(&active, operation);
            let done = match connection.execute(&sql, &|| false, &mut |_| {}) {
                Outcome::Completed { .. } => Ok(()),
                Outcome::Failed(failure) => Err(failure.message),
                Outcome::Unknown(message) => Err(message),
                Outcome::Canceled => Err(String::new()),
            };
            // without auto-commit the setting is part of a transaction until it is committed
            let done = done.and_then(|()| {
                if !manual {
                    return Ok(());
                }
                let commit = Transaction::Commit;
                transaction(&active.worker, active.session, commit, TRANSACTION_WAIT)
                    .map_err(|(outcome, _)| format!("{outcome:?}"))
            });
            (done, connection.operation)
        });
        cx.spawn_in(window, async move |this, cx| {
            let (done, operation) = task.await;
            _ = this.update_in(cx, |this, window, cx| {
                let session = this.console.session(generation);
                session.running = None;
                session.operation = operation;
                match done {
                    Ok(()) => {
                        session.isolation = Some(level);
                        this.log(format!("Isolation {name}"), cx);
                    }
                    Err(message) => this.report(message, window, cx),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn end_transaction_of(
        &mut self,
        active: Arc<Active>,
        action: Transaction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let generation = active.generation;
        if self.busy_on(Some(generation), window, cx) {
            return;
        }
        // The database closes its cursors with the transaction
        self.drop_result(generation, cx);
        self.console.session(generation).running = Some(Arc::default());
        let task = cx.background_spawn(async move {
            transaction(&active.worker, active.session, action, TRANSACTION_WAIT)
        });
        cx.spawn_in(window, async move |this, cx| {
            let done = task.await;
            _ = this.update_in(cx, |this, window, cx| {
                this.console.session(generation).running = None;
                match done {
                    Ok(()) => {
                        let tx = this.console.session(generation);
                        tx.pending = 0;
                        if let Transaction::AutoCommit(on) = action {
                            tx.auto_commit = on;
                        }
                        this.log(format!("{action:?}"), cx);
                    }
                    Err((outcome, problem)) => {
                        let reason = match problem {
                            bobr_jdbc::execution::Problem::Database(failure) => failure.message.0,
                            bobr_jdbc::execution::Problem::Worker(gone) => gone.error.to_string(),
                        };
                        this.report(format!("{action:?} ({outcome:?}): {reason}"), window, cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}
