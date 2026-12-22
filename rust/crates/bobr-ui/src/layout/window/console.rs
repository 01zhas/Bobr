//! The SQL console of the window: the connection of the toolbar, running the statement or the
//! script of the active editor, cancel, the result below and the transaction.
//!
//! Calls of the worker block, so each one runs on a background task. One runs at a time.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use bobr_data::changes::Dml;
use bobr_data::{Table, Value};
use bobr_jdbc::execution::{Event, Execution, Transaction, transaction};
use bobr_jdbc::script::{Connection as Statements, next_page};
use bobr_providers::Password;
use bobr_sql::analysis::Grammar;
use bobr_sql::script::{Finish, Host, Outcome, Risk, Runner, Status, Stop, Target, Variables};
use bobr_sql::{Options, Splitter};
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
use crate::connection::{self, Active, Java, Profile};
use crate::grid::{Grid, GridEvent, GridView};
use crate::i18n::tr;
use crate::results::{self, ResultsEvent, ResultsView};

/// How long a commit or rollback may take before the worker is stopped.
const TRANSACTION_WAIT: Duration = Duration::from_secs(60);
/// Bytes of loaded pages of one result, BOBR-81.
const TABLE_LIMIT: usize = 256 << 20;
/// Results of one script shown in tabs.
const TABS: usize = 10;
/// More columns than a key of PostgreSQL can have, which is 32.
const KEY_ROWS: u64 = 64;

pub(super) struct Console {
    java: Java,
    /// Counts the connections, so that late answers of an earlier one are dropped.
    generation: u64,
    operation: u64,
    /// Of each connection, by its generation.
    transactions: HashMap<u64, TxState>,
    /// Raised to cancel the running work; `None` when nothing runs.
    running: Option<Arc<AtomicBool>>,
    /// The tabs of results, the first one is always there.
    tabs: Vec<Tab>,
    /// The result which still has rows, and the number of its tab.
    open: Option<(usize, Execution)>,
    variables: Variables,
    /// The panel of the SQL terminal, once it was opened.
    terminal: Option<WeakEntity<TerminalPanel>>,
}

impl Console {
    pub(super) fn new(java: Java) -> Self {
        Self {
            java,
            generation: 0,
            operation: 0,
            transactions: HashMap::new(),
            running: None,
            tabs: Vec::new(),
            open: None,
            variables: Variables::default(),
            terminal: None,
        }
    }

    /// Statements of the open transactions of all connections.
    pub(super) fn pending(&self) -> usize {
        self.transactions.values().map(|tx| tx.pending).sum()
    }

    fn tx(&self, generation: u64) -> TxState {
        self.transactions
            .get(&generation)
            .copied()
            .unwrap_or_default()
    }

    fn tx_mut(&mut self, generation: u64) -> &mut TxState {
        self.transactions.entry(generation).or_default()
    }

    /// Whether a result has changes which were not written.
    pub(super) fn unsaved(&self, cx: &App) -> bool {
        self.tabs.iter().any(|tab| {
            tab.grid.upgrade().is_some_and(|grid| {
                let delegate = grid.read(cx).state.read(cx).delegate();
                delegate.grid.table.is_dirty()
            })
        })
    }

    fn tab(&self, number: usize) -> Option<&Tab> {
        self.tabs.iter().find(|tab| tab.number == number)
    }
}

/// How one connection commits.
#[derive(Clone, Copy)]
struct TxState {
    auto_commit: bool,
    /// Statements sent in the open transaction of a user who commits by hand.
    pending: usize,
}

impl Default for TxState {
    fn default() -> Self {
        Self {
            auto_commit: true,
            pending: 0,
        }
    }
}

/// What one tab of results shows.
struct Tab {
    number: usize,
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
}

/// A run which the user asked for.
#[derive(Clone)]
struct Request {
    text: String,
    target: Target,
    into: Into,
    /// The editor of the text, to put the cursor where it is wrong.
    source: Option<WeakEntity<EditorPanel>>,
    /// The connection to run on, else that of the current tab.
    on: Option<u64>,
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
}

/// The [`Host`] of a run on the background task.
struct Sender<'a> {
    statements: Statements<'a>,
    cancel: &'a AtomicBool,
    /// The user has said yes to the dangerous statements.
    approved: bool,
    asked: bool,
    ran: Ran,
}

impl Host for Sender<'_> {
    fn confirm(&mut self, _: &[Risk]) -> bool {
        self.asked = !self.approved;
        self.approved
    }

    fn execute(&mut self, sql: &str) -> Outcome {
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
        settings: Default::default(),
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
        ran: Ran::default(),
    };
    let report = runner.run(&job.text, &job.target, variables, &mut host);
    if host.asked {
        return None;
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
    // Nothing else is asked of a script about its end with the default settings
    debug_assert_eq!(report.finish, Finish::Leave);
    Some(ran)
}

impl MainWindow {
    /// What the toolbar shows: the connection of the current tab, chosen in the toolbar or else
    /// that of its script, and whether it is open.
    pub fn session_shown(&self, cx: &App) -> Session {
        let mut session = self.session.clone();
        let chosen = Self::active_editor(cx).and_then(|e| e.read(cx).chosen.clone());
        session.connection = chosen.or_else(|| Self::linked(cx)).or(session.connection);
        session.connected = false;
        session.auto_commit = true;
        session.pending = 0;
        if let Some(active) = Self::open_of(session.connection.as_deref(), cx) {
            let tx = self.console.tx(active.generation);
            session.connected = true;
            session.auto_commit = tx.auto_commit;
            session.pending = tx.pending;
        }
        session
    }

    /// The open connection with the name, of the project of the current script.
    fn open_of(name: Option<&str>, cx: &App) -> Option<Arc<Active>> {
        let project = match Self::active_editor(cx).map(|e| e.read(cx).source.clone()) {
            Some(Source::Script { project, .. }) => Some(project),
            _ => None,
        };
        connection::existing(cx)?
            .read(cx)
            .named(project.as_deref(), name?)
    }

    /// The open connection of the current tab, which becomes the active one.
    fn current_connection(&self, cx: &mut Context<Self>) -> Option<Arc<Active>> {
        let active = Self::open_of(self.session_shown(cx).connection.as_deref(), cx)?;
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

    /// The tabs of results which are open, the first one first.
    pub fn result_views(&self) -> Vec<Entity<ResultsView>> {
        let views = self
            .console
            .tabs
            .iter()
            .filter_map(|tab| tab.view.upgrade());
        views.collect()
    }

    /// What the log panel shows.
    pub fn messages(cx: &App) -> Vec<String> {
        cx.global::<Shared>().log.clone()
    }

    /// The connection the active script is linked to.
    fn linked(cx: &App) -> Option<String> {
        match &Self::active_editor(cx)?.read(cx).source {
            Source::Script { project, path } => Self::data(cx).connection_of(project, path),
            _ => None,
        }
    }

    fn chosen_profile(&self, cx: &App) -> Option<Profile> {
        let name = self.session_shown(cx).connection?;
        let project = match Self::active_editor(cx).map(|e| e.read(cx).source.clone()) {
            Some(Source::Script { project, .. }) => Some(project),
            _ => Self::data(cx).projects().into_iter().next(),
        };
        let mut profiles = Self::data(cx).profiles().into_iter();
        profiles.find(|p| p.name == name && project.as_ref().is_none_or(|x| *x == p.project))
    }

    /// Whether work runs now; then the user is told to wait.
    pub(super) fn busy(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let busy = self.console.running.is_some();
        if busy {
            self.report(tr("console.busy"), window, cx);
        }
        busy
    }

    /// An open transaction is not dropped by itself.
    fn held(
        &mut self,
        active: Option<Arc<Active>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let held = active.is_some_and(|a| self.console.tx(a.generation).pending > 0);
        if held {
            self.report(tr("console.commit_first"), window, cx);
        }
        held
    }

    pub(super) fn connect(&mut self, _: &Connect, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy(window, cx) {
            return;
        }
        let Some(profile) = self.chosen_profile(cx) else {
            self.report(tr("console.no_profile"), window, cx);
            return;
        };
        // Connecting again closes the connection which is open
        if self.held(Self::open_of(Some(&profile.name), cx), window, cx) {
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
        if self.busy(window, cx) || window.has_active_dialog(cx) {
            return;
        }
        let mut profiles = Self::data(cx).profiles().into_iter();
        if let Some(profile) = profiles.find(|p| p.project == project && p.id == id) {
            if self.held(Self::open_of(Some(&profile.name), cx), window, cx) {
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
        profile: Profile,
        password: Option<Password>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.drop_result(cx);
        self.console.generation += 1;
        let generation = self.console.generation;
        let java = self.console.java.clone();
        self.console.running = Some(Arc::default());
        let task =
            cx.background_spawn(
                async move { connection::open(&java, &profile, password, generation) },
            );
        cx.spawn_in(window, async move |this, cx| {
            let opened = task.await;
            _ = this.update_in(cx, |this, window, cx| {
                this.console.running = None;
                match opened {
                    Ok(active) => {
                        this.session.connection = Some(active.name.clone());
                        Self::keep(&active.name, cx);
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
        if self.busy(window, cx) {
            return;
        }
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
        if !self.busy(window, cx) {
            self.close_connection(active, window, cx);
        }
    }

    fn close_connection(
        &mut self,
        active: Arc<Active>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.held(Some(active.clone()), window, cx) {
            return;
        }
        self.drop_result(cx);
        self.console.generation += 1;
        self.console.transactions.remove(&active.generation);
        connection::global(cx).update(cx, |all, cx| {
            all.select(active.generation, cx);
            all.set(None, cx);
        });
        cx.notify();
    }

    pub(super) fn reconnect(&mut self, _: &Reconnect, window: &mut Window, cx: &mut Context<Self>) {
        self.connect(&Connect, window, cx);
    }

    /// Forgets the rows which were not read; the shown ones stay.
    fn drop_result(&mut self, cx: &mut Context<Self>) {
        if let Some((_, mut open)) = self.console.open.take() {
            open.close();
        }
        for tab in &self.console.tabs {
            if let Some(grid) = tab.grid.upgrade() {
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

    pub(super) fn cancel_query(&mut self, _: &CancelQuery, _: &mut Window, _: &mut Context<Self>) {
        if let Some(cancel) = &self.console.running {
            cancel.store(true, Ordering::Relaxed);
        }
    }

    /// The selection, else the statement at the cursor or the whole script.
    fn execute(&mut self, script: bool, window: &mut Window, cx: &mut Context<Self>) {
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
        let source = Some(editor.downgrade());
        self.send(
            Request {
                text,
                target,
                into: Into::Replace,
                source,
                on: None,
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
        if self.busy(window, cx) {
            return;
        }
        // A new tab leaves the others as they are
        if !matches!(request.into, Into::NewTab) && self.unsaved_rows(window, cx) {
            return;
        }
        let active = match request.on {
            Some(on) => connection::global(cx).read(cx).of(on),
            None => self.current_connection(cx),
        };
        let Some(active) = active else {
            match request.on {
                Some(_) => self.report(tr("console.no_profile"), window, cx),
                None => self.connect(&Connect, window, cx),
            }
            return;
        };
        if request.on.is_none() {
            Self::keep(&active.name, cx);
        }
        self.drop_result(cx);
        let results = self.main_results(window, cx);
        let page_rows = results.read(cx).fetch_size(cx) as u64;
        let job = Job {
            text: request.text.clone(),
            target: request.target.clone(),
            approved,
            page_rows,
            operation: self.console.operation,
        };
        let mut variables = self.console.variables.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        self.console.running = Some(cancel.clone());
        let started = Instant::now();
        let editor = Self::active_editor(cx).map(|editor| editor.downgrade());
        let task = cx.background_spawn(async move {
            let ran = run(&active, &job, &mut variables, &cancel);
            (ran, variables)
        });
        cx.spawn_in(window, async move |this, cx| {
            let (ran, variables) = task.await;
            _ = this.update_in(cx, |this, window, cx| {
                this.console.running = None;
                match ran {
                    Some(ran) => {
                        this.console.variables = variables;
                        if let Some(editor) = &editor {
                            this.print(editor, &request.text, &ran, cx);
                        }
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
        self.console.operation = ran.operation;
        let tx = self.console.tx_mut(ran.generation);
        if !tx.auto_commit {
            tx.pending += ran.sent;
        }
        self.remember(std::mem::take(&mut ran.history), cx);
        if let Some(at) = ran.error_at {
            self.jump(&request, at, window, cx);
        }
        // the last message is shown, all are kept in the log
        let last = ran.messages.last().cloned();
        for message in ran.messages {
            self.log(message, cx);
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
        let count = ran.results.len();
        for (index, result) in ran.results.into_iter().enumerate() {
            let number = match &request.into {
                Into::Replace => self.tab_at(index, window, cx),
                Into::NewTab => self.new_tab(window, cx),
                Into::Again(number, _) => *number,
            };
            // Only the last statement may have rows left to read
            let open = (index + 1 == count).then(|| ran.open.take()).flatten();
            self.show_in(number, result, &request.into, open, elapsed, window, cx);
        }
        if matches!(request.into, Into::Replace) {
            self.close_tabs_from(count.max(1), window, cx);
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
        } = result;
        let Some(view) = self.console.tab(number).and_then(|tab| tab.view.upgrade()) else {
            return;
        };
        let mut table = Table::new(columns.len(), TABLE_LIMIT);
        if table.append(rows).is_err() {
            self.report(tr("console.too_large"), window, cx);
            return;
        }
        if open.is_none() {
            table.finish();
        }
        let sql = match into {
            Into::Again(_, base) => base.clone(),
            _ => sql,
        };
        let writable = save::source_table(&sql).is_some();
        let names = columns.iter().map(|(name, _)| name.clone()).collect();
        let more = open.is_some();
        let grid = view.update(cx, |view, cx| {
            view.show(Grid::new(table, names), elapsed, !writable, window, cx)
        });
        grid.update(cx, |grid, cx| grid.update(cx, |d| d.more = more));
        if let Some(open) = open {
            self.console.open = Some((number, open));
        }
        if let Some(tab) = self.console.tabs.iter_mut().find(|t| t.number == number) {
            tab.grid = grid.downgrade();
            tab.sql = Some(sql);
            tab.columns = columns;
            tab.generation = generation;
        }
    }

    /// The first tab of results, opened with the lower area if it was closed.
    fn main_results(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Entity<ResultsView> {
        if let Some(view) = self.console.tabs.first().and_then(|tab| tab.view.upgrade()) {
            return view;
        }
        let view = match results::current(cx) {
            Some(view) => view,
            None => {
                self.open_lower(window, cx);
                results::current(cx).expect("the lower area holds the results")
            }
        };
        // A lower area which was made anew has none of the other tabs
        self.console.tabs.clear();
        self.hear(0, &view, window, cx);
        view
    }

    fn hear(
        &mut self,
        number: usize,
        view: &Entity<ResultsView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.subscribe_in(view, window, move |this, _, event, window, cx| {
            this.result_event(number, event, window, cx)
        })
        .detach();
        self.console.tabs.push(Tab {
            number,
            view: view.downgrade(),
            grid: WeakEntity::new_invalid(),
            sql: None,
            columns: Vec::new(),
            generation: 0,
        });
    }

    fn new_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) -> usize {
        self.main_results(window, cx);
        self.console.tabs.retain(|tab| tab.view.upgrade().is_some());
        let used = |n: &usize| self.console.tab(*n).is_some();
        let number = (1..).find(|n| !used(n)).expect("a free number");
        let view = cx.new(|cx| ResultsView::new(window, cx));
        view.update(cx, |view, _| view.number = number);
        self.hear(number, &view, window, cx);
        let handle = panel_handle(view);
        let id = handle.panel_id(cx);
        self.area.update(cx, |area, cx| {
            area.add_panel_view(handle, DockPlacement::Bottom, None, window, cx);
            area.select_panel(id, window, cx);
        });
        number
    }

    /// The number of the tab at the place, a new one if there are not so many.
    fn tab_at(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) -> usize {
        self.main_results(window, cx);
        self.console.tabs.retain(|tab| tab.view.upgrade().is_some());
        match self.console.tabs.get(index) {
            Some(tab) => tab.number,
            None => self.new_tab(window, cx),
        }
    }

    fn close_tabs_from(&mut self, kept: usize, window: &mut Window, cx: &mut Context<Self>) {
        let kept = kept.min(self.console.tabs.len());
        for tab in self.console.tabs.split_off(kept) {
            if let Some(view) = tab.view.upgrade() {
                self.area
                    .update(cx, |area, cx| area.remove_panel(view, window, cx));
            }
        }
    }

    /// Puts the cursor where the statement is wrong, if the script is still the same.
    fn jump(&mut self, request: &Request, at: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = request.source.as_ref().and_then(WeakEntity::upgrade) else {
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
    fn open_sql(&mut self, sql: String, window: &mut Window, cx: &mut Context<Self>) {
        let number = self.next_number(cx);
        self.open(Source::New(number), window, cx);
        if let Some(editor) = Self::active_editor(cx) {
            let state = editor.read(cx).state.clone();
            state.update(cx, |state, cx| state.set_value(sql, window, cx));
        }
    }

    /// The one statement under the cursor or selected.
    fn statement(&mut self, cx: &mut Context<Self>) -> Option<String> {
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
        let Some(statement) = self.statement(cx) else {
            self.report(tr("console.one_statement"), window, cx);
            return;
        };
        // With the options given, what follows has to be a statement: `ANALYZE`, which would
        // run it, is a syntax error there
        let text = format!("EXPLAIN (VERBOSE false) {statement}");
        let end = text.encode_utf16().count();
        let request = Request {
            text,
            target: Target::Selection(0..end),
            into: Into::Replace,
            source: None,
            on: None,
        };
        // Nothing is run, so nothing is asked about. A semicolon could start a second
        // statement, which the usual question then covers.
        let approved = !statement.contains(';');
        self.send(request, approved, window, cx);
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
        // The lower area with its results has to be there
        self.main_results(window, cx);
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
        let request = Request {
            text: statement,
            target: Target::Selection(0..end),
            into: Into::NewTab,
            source: None,
            on: None,
        };
        self.send(request, false, window, cx);
    }

    fn unsaved_rows(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let unsaved = self.console.unsaved(cx);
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
            ResultsEvent::Refresh => self.query_again(number, String::new(), window, cx),
            ResultsEvent::Filter(condition) => {
                self.query_again(number, condition.clone(), window, cx)
            }
            ResultsEvent::Save => self.save_rows(number, window, cx),
            ResultsEvent::Grid(GridEvent::EditRefused(message)) => {
                self.report(message.clone(), window, cx)
            }
            _ => {}
        }
    }

    /// Finds the table of the result and shows the statements before any of them is sent.
    fn save_rows(&mut self, number: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy(window, cx) {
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
        self.drop_result(cx);
        let operation = self.console.operation + 1;
        self.console.operation = operation;
        let cancel = Arc::new(AtomicBool::new(false));
        self.console.running = Some(cancel.clone());
        let task = cx.background_spawn(async move {
            let cancelled = || cancel.load(Ordering::Relaxed);
            save::target(
                &mut statements(&active, operation),
                &table,
                &columns,
                &cancelled,
            )
        });
        cx.spawn_in(window, async move |this, cx| {
            let target = task.await;
            _ = this.update_in(cx, |this, window, cx| {
                this.console.running = None;
                // the query of the key took the next number
                this.console.operation += 1;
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
                    Ok(statements) => this.confirm_save(number, statements, window, cx),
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
                        _ = this
                            .update(cx, |this, cx| this.write_rows(number, planned, window, cx));
                    });
                    true
                })
        });
    }

    fn write_rows(
        &mut self,
        number: usize,
        planned: Arc<Vec<Dml>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.busy(window, cx) {
            return;
        }
        let generation = self.console.tab(number).map(|tab| tab.generation);
        let Some(active) = generation.and_then(|g| connection::global(cx).read(cx).of(g)) else {
            return;
        };
        let generation = active.generation;
        let manual = !self.console.tx(generation).auto_commit;
        let operation = self.console.operation;
        // savepoint, statements and release
        self.console.operation += planned.len() as u64 + 3;
        let cancel = Arc::new(AtomicBool::new(false));
        self.console.running = Some(cancel.clone());
        let task = cx.background_spawn(async move {
            let cancelled = || cancel.load(Ordering::Relaxed);
            save::write(
                &mut statements(&active, operation),
                &planned,
                manual,
                &cancelled,
            )
        });
        cx.spawn_in(window, async move |this, cx| {
            let written = task.await;
            _ = this.update_in(cx, |this, window, cx| {
                this.console.running = None;
                if manual {
                    this.console.tx_mut(generation).pending += 1;
                }
                match written {
                    Ok(()) => {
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
        let (Some(sql), on) = (tab.sql.clone(), tab.generation) else {
            return;
        };
        let text = if condition.trim().is_empty() {
            sql.clone()
        } else {
            // On lines of their own, so that a comment at the end of either does not eat the rest
            format!("SELECT * FROM (\n{sql}\n) AS bobr_filter WHERE (\n{condition}\n)")
        };
        let end = text.encode_utf16().count();
        // As one statement: a selection of the whole text. Refreshing again filters the statement
        // itself, not the filtered one.
        let request = Request {
            text,
            target: Target::Selection(0..end),
            into: Into::Again(number, sql),
            source: None,
            on: Some(on),
        };
        self.send(request, false, window, cx);
    }

    fn fetch(&mut self, number: usize, all: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.console.running.is_some() {
            return;
        }
        if self
            .console
            .open
            .as_ref()
            .is_none_or(|(tab, _)| *tab != number)
        {
            return;
        }
        let sql = self.console.tab(number).and_then(|tab| tab.sql.clone());
        let (Some((_, open)), Some(sql)) = (self.console.open.take(), sql) else {
            return;
        };
        let cancel = Arc::new(AtomicBool::new(false));
        self.console.running = Some(cancel.clone());
        let task = cx.background_spawn(async move {
            let mut rows = Vec::new();
            let mut open = Some(open);
            let mut outcome = Outcome::Canceled;
            while let Some(execution) = open.take() {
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
                this.console.running = None;
                let more = open.is_some();
                this.console.open = open.map(|open| (number, open));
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
                    this.drop_result(cx);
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
        if self.busy(window, cx) {
            return;
        }
        let Some(active) = self.current_connection(cx) else {
            return;
        };
        let generation = active.generation;
        // The database closes its cursors with the transaction
        self.drop_result(cx);
        self.console.running = Some(Arc::default());
        let task = cx.background_spawn(async move {
            transaction(&active.worker, active.session, action, TRANSACTION_WAIT)
        });
        cx.spawn_in(window, async move |this, cx| {
            let done = task.await;
            _ = this.update_in(cx, |this, window, cx| {
                this.console.running = None;
                match done {
                    Ok(()) => {
                        let tx = this.console.tx_mut(generation);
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
