//! The tab of sessions and locks.

use std::sync::Arc;
use std::time::Duration;

use bobr_providers::pg::agent::{AgentJob, JobChange, NewJob, Schedule};
use bobr_providers::pg::{Lock, ServerSession, Stop};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dock::{BasePanel, Panel, PanelEvent, panel_handle, register_panel};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::tab::{Tab, TabBar};
use gpui_kit::component::table::{Column, DataTable, TableDelegate, TableEvent, TableState};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    App, Context, Entity, EventEmitter, FocusHandle, Focusable, Subscription, Task, Window, div, px,
};

use super::Source;
use crate::connection::{self, ConnectionEvent};
use crate::i18n::tr;

/// Written into the layout file. A restored tab is empty: there is no connection yet.
pub const PANEL: &str = "sessions";

/// The seconds between two reads which the user can choose; 0 reads only on demand.
const INTERVALS: [u64; 6] = [5, 10, 30, 60, 0, 1];

pub(crate) fn register(cx: &mut App) {
    register_panel(cx, PANEL, |_, _, cx| {
        panel_handle(cx.new(|cx| AdminPanel {
            view: None,
            focus: cx.focus_handle(),
        }))
    });
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Sessions,
    Locks,
    /// The jobs of pgAgent.
    Jobs,
}

/// A table of texts.
struct Rows {
    columns: &'static [(&'static str, f32)],
    rows: Vec<Vec<String>>,
}

impl TableDelegate for Rows {
    fn columns_count(&self, _: &App) -> usize {
        self.columns.len()
    }

    fn rows_count(&self, _: &App) -> usize {
        self.rows.len()
    }

    fn column(&self, col_ix: usize, _: &App) -> Column {
        let (key, width) = self.columns[col_ix];
        Column::new(key, tr(key)).width(px(width))
    }

    fn render_td(
        &mut self,
        row_ix: usize,
        col_ix: usize,
        _: &mut Window,
        _: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        self.rows[row_ix][col_ix].clone()
    }
}

const SESSION_COLUMNS: &[(&str, f32)] = &[
    ("admin.column.pid", 70.),
    ("admin.column.user", 110.),
    ("admin.column.database", 110.),
    ("admin.column.application", 140.),
    ("admin.column.state", 130.),
    ("admin.column.wait", 160.),
    ("admin.column.blocked_by", 100.),
    ("admin.column.client", 110.),
    ("admin.column.started", 200.),
    ("admin.column.query", 480.),
];

const LOCK_COLUMNS: &[(&str, f32)] = &[
    ("admin.column.pid", 70.),
    ("admin.column.mode", 200.),
    ("admin.column.kind", 120.),
    ("admin.column.relation", 200.),
    ("admin.column.database", 110.),
    ("admin.column.granted", 90.),
    ("admin.column.blocked_by", 100.),
];

const JOB_COLUMNS: &[(&str, f32)] = &[
    ("admin.column.job", 180.),
    ("admin.column.enabled", 90.),
    ("admin.column.status", 90.),
    ("admin.column.last_run", 200.),
    ("admin.column.next_run", 200.),
    ("admin.column.schedules", 240.),
    ("admin.column.steps", 480.),
];

/// The catalog keys of the fields of a new job.
const JOB_FIELDS: [&str; 4] = [
    "admin.field.job",
    "admin.field.database",
    "admin.field.sql",
    "admin.field.daily",
];

fn job_row(job: &AgentJob) -> Vec<String> {
    let enabled = if job.enabled {
        tr("admin.yes")
    } else {
        String::new()
    };
    let status = match job.status.as_str() {
        "s" => tr("admin.status.succeeded"),
        "f" => tr("admin.status.failed"),
        "r" => tr("admin.status.running"),
        other => other.to_owned(),
    };
    let line = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
    vec![
        job.name.clone(),
        enabled,
        status,
        job.last_run.clone(),
        job.next_run.clone(),
        job.schedules.clone(),
        line(&job.steps),
    ]
}

/// What the fields of a new job say; the time is `HH:MM`, a line of cron or empty.
fn new_job(values: &[String], batch: bool) -> Option<NewJob> {
    let value = |at: usize| values.get(at).map_or("", |text| text.trim()).to_owned();
    let when = match value(3).as_str() {
        "" => None,
        text => Some(Schedule::parse(text)?),
    };
    Some(NewJob {
        name: value(0),
        database: value(1),
        sql: value(2),
        batch,
        when,
    })
}

fn session_row(found: &ServerSession) -> Vec<String> {
    [
        &found.pid,
        &found.user,
        &found.database,
        &found.application,
        &found.state,
        &found.wait,
        &found.blocked_by,
        &found.client,
        &found.started,
        &found.query,
    ]
    .map(|text| text.split_whitespace().collect::<Vec<_>>().join(" "))
    .to_vec()
}

fn lock_row(lock: &Lock, sessions: &[ServerSession]) -> Vec<String> {
    let blocked_by = sessions
        .iter()
        .find(|session| session.pid == lock.pid && !lock.granted)
        .map_or_else(String::new, |session| session.blocked_by.clone());
    let granted = if lock.granted {
        tr("admin.yes")
    } else {
        tr("admin.waits")
    };
    vec![
        lock.pid.clone(),
        lock.mode.clone(),
        lock.kind.clone(),
        lock.relation.clone(),
        lock.database.clone(),
        granted,
        blocked_by,
    ]
}

/// Whether the row has the text of the filter, which is in small letters.
fn found(row: &[String], filter: &str) -> bool {
    filter.is_empty() || row.iter().any(|cell| cell.to_lowercase().contains(filter))
}

/// What is told apart from one read to the next: a process number is given out again.
fn identity(session: &ServerSession) -> (&str, &str) {
    (&session.pid, &session.started)
}

/// One read of the server.
enum Found {
    Sessions(Vec<ServerSession>, Vec<Lock>),
    Jobs(Vec<AgentJob>),
}

pub struct AdminView {
    /// The generation of the connection; `None` for a source of a test.
    generation: Option<u64>,
    /// Gone with the connection.
    source: Option<Arc<dyn Source>>,
    page: Page,
    sessions: Vec<ServerSession>,
    locks: Vec<Lock>,
    session_table: Entity<TableState<Rows>>,
    lock_table: Entity<TableState<Rows>>,
    jobs: Vec<AgentJob>,
    job_table: Entity<TableState<Rows>>,
    /// The job under the cursor.
    job: Option<i32>,
    /// The fields of a new job, while its form is open.
    job_form: Option<Vec<Entity<InputState>>>,
    /// The step of the form is a batch of the shell.
    batch: bool,
    /// A job which waits for the user to confirm that it is to be deleted.
    deleting: Option<AgentJob>,
    selected: Option<(String, String)>,
    /// The place in `sessions` of each shown row.
    shown: Vec<usize>,
    filter: Entity<InputState>,
    hide_idle: bool,
    /// The place of the chosen time in `INTERVALS`.
    interval: usize,
    /// The plan of the statement of the selected session.
    plan: Vec<String>,
    /// A stop which waits for the user to confirm it.
    asked: Option<(Stop, ServerSession)>,
    message: Option<String>,
    stopping: bool,
    /// Drawn since the last read, so it is on screen.
    seen: bool,
    polling: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl AdminView {
    pub fn new(
        source: Arc<dyn Source>,
        generation: Option<u64>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let table = |columns, window: &mut Window, cx: &mut Context<Self>| {
            let rows = Rows {
                columns,
                rows: Vec::new(),
            };
            cx.new(|cx| TableState::new(rows, window, cx).col_selectable(false))
        };
        let session_table = table(SESSION_COLUMNS, window, cx);
        let lock_table = table(LOCK_COLUMNS, window, cx);
        let job_table = table(JOB_COLUMNS, window, cx);
        let mut subscriptions = vec![
            cx.subscribe(&session_table, |this, _, event: &TableEvent, cx| {
                if let TableEvent::SelectRow(row) = event {
                    this.select(*row, cx);
                }
            }),
            cx.subscribe(&job_table, |this, _, event: &TableEvent, cx| {
                if let TableEvent::SelectRow(row) = event {
                    this.select_job(*row, cx);
                }
            }),
        ];
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder(tr("admin.filter")));
        subscriptions.push(cx.subscribe(&filter, |this, _, event: &InputEvent, cx| {
            if let InputEvent::Change = event {
                this.refill(cx);
            }
        }));
        if let Some(generation) = generation {
            let connections = connection::global(cx);
            subscriptions.push(cx.subscribe(
                &connections,
                move |this, connections, _: &ConnectionEvent, cx| {
                    if connections.read(cx).of(generation).is_none() {
                        this.disconnected(cx);
                    }
                },
            ));
        }
        Self {
            generation,
            source: Some(source),
            page: Page::Sessions,
            sessions: Vec::new(),
            locks: Vec::new(),
            session_table,
            lock_table,
            jobs: Vec::new(),
            job_table,
            job: None,
            job_form: None,
            batch: false,
            deleting: None,
            selected: None,
            shown: Vec::new(),
            filter,
            hide_idle: false,
            interval: 0,
            plan: Vec::new(),
            asked: None,
            message: None,
            stopping: false,
            seen: true,
            polling: None,
            _subscriptions: subscriptions,
        }
    }

    pub fn generation(&self) -> Option<u64> {
        self.generation
    }

    pub fn sessions(&self) -> &[ServerSession] {
        &self.sessions
    }

    pub fn locks(&self) -> &[Lock] {
        &self.locks
    }

    pub fn selected(&self) -> Option<&ServerSession> {
        let selected = self.selected.as_ref()?;
        self.sessions
            .iter()
            .find(|found| identity(found) == (&selected.0, &selected.1))
    }

    pub fn asked(&self) -> Option<&(Stop, ServerSession)> {
        self.asked.as_ref()
    }

    pub fn message(&self) -> Option<&str> {
        self.message.as_deref()
    }

    pub fn show(&mut self, page: Page, cx: &mut Context<Self>) {
        self.page = page;
        self.message = None;
        // the lists of the new page are not waited for
        self.poll(cx);
        cx.notify();
    }

    pub fn jobs(&self) -> &[AgentJob] {
        &self.jobs
    }

    pub fn selected_job(&self) -> Option<&AgentJob> {
        self.jobs.iter().find(|job| Some(job.id) == self.job)
    }

    pub fn select_job(&mut self, row: usize, cx: &mut Context<Self>) {
        self.job = self.jobs.get(row).map(|job| job.id);
        cx.notify();
    }

    fn fill_jobs(&mut self, jobs: Vec<AgentJob>, cx: &mut Context<Self>) {
        let rows = jobs.iter().map(job_row).collect();
        self.jobs = jobs;
        if self.selected_job().is_none() {
            self.job = None;
        }
        let at = self.jobs.iter().position(|job| Some(job.id) == self.job);
        self.job_table.update(cx, |table, cx| {
            table.delegate_mut().rows = rows;
            match at {
                Some(at) => table.set_selected_row(at, cx),
                None => table.clear_selection(cx),
            }
            cx.notify();
        });
        cx.notify();
    }

    /// Enables or disables the selected job.
    pub fn enable_job(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(job) = self.selected_job() {
            let change = JobChange::Enable(job.id, !job.enabled);
            self.change(change, window, cx);
        }
    }

    /// Asks the agent to run the selected job as soon as it can.
    pub fn run_job(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(job) = self.selected_job() {
            let change = JobChange::RunNow(job.id);
            self.change(change, window, cx);
        }
    }

    /// Asks the user whether the selected job is to be deleted.
    pub fn ask_delete(&mut self, cx: &mut Context<Self>) {
        self.deleting = self.selected_job().cloned();
        cx.notify();
    }

    pub fn confirm_delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(job) = self.deleting.take() {
            self.change(JobChange::Delete(job.id), window, cx);
        }
    }

    /// Opens or closes the form of a new job.
    pub fn toggle_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.batch = false;
        self.job_form = match self.job_form {
            Some(_) => None,
            None => Some(
                JOB_FIELDS
                    .iter()
                    .map(|key| cx.new(|cx| InputState::new(window, cx).placeholder(tr(key))))
                    .collect(),
            ),
        };
        cx.notify();
    }

    pub fn fill_form(
        &mut self,
        field: usize,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(input) = self.job_form.as_ref().and_then(|form| form.get(field)) {
            input.update(cx, |input, cx| input.set_value(text.to_owned(), window, cx));
        }
    }

    /// Says whether the step of the form is SQL or a batch of the shell.
    pub fn toggle_batch(&mut self, cx: &mut Context<Self>) {
        self.batch = !self.batch;
        cx.notify();
    }

    /// Makes the job of the form.
    pub fn create_job(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(job) = self.filled_job(cx) {
            self.change(JobChange::Create(job), window, cx);
        }
    }

    /// Adds the step and the schedule of the form to the selected job.
    pub fn add_to_job(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let id = self.selected_job().map(|job| job.id);
        if let (Some(id), Some(parts)) = (id, self.filled_job(cx)) {
            self.change(JobChange::Add(id, parts), window, cx);
        }
    }

    /// Writes the statement, the database or the time of the form over the step and the
    /// schedule of its name in the selected job.
    pub fn edit_in_job(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let id = self.selected_job().map(|job| job.id);
        if let (Some(id), Some(parts)) = (id, self.filled_job(cx)) {
            self.change(JobChange::Edit(id, parts), window, cx);
        }
    }

    /// Takes the step and the schedule with the name of the form out of the selected job.
    pub fn remove_from_job(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let id = self.selected_job().map(|job| job.id);
        if let (Some(id), Some(parts)) = (id, self.filled_job(cx))
            && !parts.name.is_empty()
        {
            self.change(JobChange::Remove(id, parts.name), window, cx);
        }
    }

    fn filled_job(&mut self, cx: &mut Context<Self>) -> Option<NewJob> {
        let form = self.job_form.as_ref()?;
        let values: Vec<String> = form
            .iter()
            .map(|field| field.read(cx).value().to_string())
            .collect();
        let job = new_job(&values, self.batch);
        if job.is_none() {
            self.message = Some(tr("admin.bad_time"));
            cx.notify();
        }
        job
    }

    fn change(&mut self, change: JobChange, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(source), false) = (self.source.clone(), self.stopping) else {
            return;
        };
        self.stopping = true;
        self.message = None;
        cx.notify();
        let made = matches!(
            change,
            JobChange::Create(_) | JobChange::Add(..) | JobChange::Edit(..)
        );
        let run = cx.background_spawn(async move { source.change(&change) });
        cx.spawn_in(window, async move |this, cx| {
            let result = run.await;
            _ = this.update(cx, |this, cx| {
                this.stopping = false;
                if this.source.is_some() {
                    this.poll(cx);
                    match result {
                        Ok(()) if made => this.job_form = None,
                        Ok(()) => {}
                        Err(error) => this.message = Some(error.to_string()),
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn select(&mut self, row: usize, cx: &mut Context<Self>) {
        let found = self.shown.get(row).and_then(|at| self.sessions.get(*at));
        let selected = found.map(|found| {
            let (pid, started) = identity(found);
            (pid.to_owned(), started.to_owned())
        });
        if selected != self.selected {
            self.plan.clear();
        }
        self.selected = selected;
        cx.notify();
    }

    /// The sessions of the shown rows.
    pub fn shown(&self) -> Vec<&ServerSession> {
        self.shown.iter().map(|at| &self.sessions[*at]).collect()
    }

    pub fn filter(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.filter
            .update(cx, |input, cx| input.set_value(text.to_owned(), window, cx));
        self.refill(cx);
    }

    pub fn toggle_idle(&mut self, cx: &mut Context<Self>) {
        self.hide_idle = !self.hide_idle;
        self.refill(cx);
    }

    /// Takes the next of the times between two reads.
    pub fn next_interval(&mut self, cx: &mut Context<Self>) {
        self.interval = (self.interval + 1) % INTERVALS.len();
        self.poll(cx);
        cx.notify();
    }

    pub fn plan(&self) -> &[String] {
        &self.plan
    }

    /// Reads the plan of the statement of the selected session.
    pub fn explain(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(source), Some(target)) = (self.source.clone(), self.selected().cloned()) else {
            return;
        };
        self.message = None;
        self.plan.clear();
        let asked = self.selected.clone();
        let run = cx.background_spawn(async move { source.explain(&target) });
        cx.spawn_in(window, async move |this, cx| {
            let result = run.await;
            _ = this.update(cx, |this, cx| {
                // the answer of a session which is no longer chosen is dropped
                if this.selected != asked || this.source.is_none() {
                    return;
                }
                match result {
                    Ok(plan) => this.plan = plan,
                    Err(error) => this.message = Some(error.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn refill(&mut self, cx: &mut Context<Self>) {
        let sessions = std::mem::take(&mut self.sessions);
        let locks = std::mem::take(&mut self.locks);
        self.fill(sessions, locks, cx);
    }

    fn disconnected(&mut self, cx: &mut Context<Self>) {
        self.source = None;
        self.polling = None;
        self.asked = None;
        self.selected = None;
        self.deleting = None;
        self.job_form = None;
        self.fill(Vec::new(), Vec::new(), cx);
        self.fill_jobs(Vec::new(), cx);
        self.message = Some(tr("objects.disconnected"));
        cx.notify();
    }

    fn fill(&mut self, sessions: Vec<ServerSession>, locks: Vec<Lock>, cx: &mut Context<Self>) {
        let filter = self.filter.read(cx).value().to_lowercase();
        let mut shown = Vec::new();
        let mut session_rows = Vec::new();
        for (at, session) in sessions.iter().enumerate() {
            let row = session_row(session);
            if !(self.hide_idle && session.state.starts_with("idle")) && found(&row, &filter) {
                shown.push(at);
                session_rows.push(row);
            }
        }
        let lock_rows = locks
            .iter()
            .map(|lock| lock_row(lock, &sessions))
            .filter(|row| found(row, &filter))
            .collect();
        self.sessions = sessions;
        self.locks = locks;
        self.shown = shown;
        let at = self.selected.as_ref().and_then(|selected| {
            self.shown
                .iter()
                .position(|at| identity(&self.sessions[*at]) == (&selected.0, &selected.1))
        });
        // a selected session which is gone or hidden is forgotten, not replaced by its neighbor
        if at.is_none() {
            self.selected = None;
            self.plan.clear();
        }
        self.session_table.update(cx, |table, cx| {
            table.delegate_mut().rows = session_rows;
            match at {
                Some(at) => table.set_selected_row(at, cx),
                None => table.clear_selection(cx),
            }
            cx.notify();
        });
        self.lock_table.update(cx, |table, cx| {
            table.delegate_mut().rows = lock_rows;
            cx.notify();
        });
        cx.notify();
    }

    /// Reads now and then every few seconds, until the tab is no longer drawn.
    fn poll(&mut self, cx: &mut Context<Self>) {
        let Some(source) = self.source.clone() else {
            return;
        };
        let jobs = self.page == Page::Jobs;
        self.polling = Some(cx.spawn(async move |this, cx| {
            loop {
                let from = source.clone();
                let found = cx
                    .background_spawn(async move {
                        if jobs {
                            from.jobs().map(Found::Jobs)
                        } else {
                            from.load().map(|(s, l)| Found::Sessions(s, l))
                        }
                    })
                    .await;
                let drawn = this.update(cx, |this, cx| {
                    this.seen = false;
                    match found {
                        Ok(Found::Sessions(sessions, locks)) => this.fill(sessions, locks, cx),
                        Ok(Found::Jobs(jobs)) => this.fill_jobs(jobs, cx),
                        Err(error) => this.message = Some(error.to_string()),
                    }
                    cx.notify();
                });
                if drawn.is_err() {
                    return;
                }
                let Ok(seconds) = this.update(cx, |this, _| INTERVALS[this.interval]) else {
                    return;
                };
                // `polling` stays set, so that drawing does not read again
                if seconds == 0 {
                    return;
                }
                cx.background_executor()
                    .timer(Duration::from_secs(seconds))
                    .await;
                let again = this.update(cx, |this, _| {
                    let again = this.seen;
                    if !again {
                        this.polling = None;
                    }
                    again
                });
                if !again.unwrap_or(false) {
                    return;
                }
            }
        }));
    }

    pub fn polls(&self) -> bool {
        self.polling.is_some()
    }

    /// Reads at once, as the Refresh button.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        self.message = None;
        self.poll(cx);
    }

    /// Asks the user whether the selected session is to be stopped.
    pub fn ask(&mut self, how: Stop, cx: &mut Context<Self>) {
        self.asked = self.selected().cloned().map(|target| (how, target));
        self.message = None;
        cx.notify();
    }

    pub fn abort(&mut self, cx: &mut Context<Self>) {
        self.asked = None;
        cx.notify();
    }

    /// Stops the session of the question. It is named as it was when the user was asked.
    pub fn confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(source), false) = (self.source.clone(), self.stopping) else {
            return;
        };
        let Some((how, target)) = self.asked.take() else {
            return;
        };
        self.stopping = true;
        cx.notify();
        let run = cx.background_spawn(async move { source.stop(how, &target) });
        cx.spawn_in(window, async move |this, cx| {
            let result = run.await;
            _ = this.update(cx, |this, cx| {
                this.stopping = false;
                // the connection may have been closed meanwhile
                if this.source.is_some() {
                    this.poll(cx);
                    this.message = Some(match result {
                        Ok(()) => tr("admin.sent"),
                        Err(error) => error.to_string(),
                    });
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn question(
        &self,
        how: Stop,
        target: &ServerSession,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let what = match how {
            Stop::Cancel => tr("admin.ask_cancel"),
            Stop::Terminate => tr("admin.ask_terminate"),
        };
        let who = format!(
            "{what} {} · {} · {}",
            target.pid, target.user, target.database
        );
        h_flex()
            .p_2()
            .gap_2()
            .child(div().text_color(cx.theme().danger).child(who))
            .child(
                Button::new("confirm")
                    .small()
                    .primary()
                    .label(tr("admin.confirm"))
                    .on_click(cx.listener(|this, _, window, cx| this.confirm(window, cx))),
            )
            .child(
                Button::new("abort")
                    .small()
                    .label(tr("button.cancel"))
                    .on_click(cx.listener(|this, _, _, cx| this.abort(cx))),
            )
    }
}

impl Render for AdminView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.seen = true;
        // the tab came back on screen
        if self.polling.is_none() {
            self.poll(cx);
        }
        let idle = self.selected().is_none() || self.stopping || self.source.is_none();
        let button = |id: &'static str, label: &'static str| {
            Button::new(id).xsmall().ghost().label(tr(label))
        };
        let pages = TabBar::new("pages")
            .selected_index(match self.page {
                Page::Sessions => 0,
                Page::Locks => 1,
                Page::Jobs => 2,
            })
            .on_click(cx.listener(|this, at: &usize, _, cx| {
                let page = [Page::Sessions, Page::Locks, Page::Jobs];
                if let Some(page) = page.get(*at) {
                    this.show(*page, cx);
                }
            }))
            .child(Tab::new().label(tr("navigator.sessions")))
            .child(Tab::new().label(tr("navigator.locks")))
            .child(Tab::new().label(tr("admin.jobs")));
        let job = self.selected_job();
        let unpicked = job.is_none() || self.stopping;
        let enable = match job {
            Some(job) if job.enabled => "admin.disable",
            _ => "admin.enable",
        };
        let toolbar = h_flex()
            .px_2()
            .gap_1()
            .child(
                button("refresh", "menu.refresh")
                    .disabled(self.source.is_none())
                    .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
            )
            .when(self.page == Page::Sessions, |bar| {
                bar.child(
                    button("cancel-query", "admin.cancel_query")
                        .disabled(idle)
                        .on_click(cx.listener(|this, _, _, cx| this.ask(Stop::Cancel, cx))),
                )
                .child(
                    button("terminate", "admin.terminate")
                        .disabled(idle)
                        .on_click(cx.listener(|this, _, _, cx| this.ask(Stop::Terminate, cx))),
                )
            })
            .when(self.page == Page::Jobs, |bar| {
                bar.child(
                    button("new-job", "admin.new_job")
                        .disabled(self.source.is_none())
                        .on_click(cx.listener(|this, _, window, cx| this.toggle_form(window, cx))),
                )
                .child(
                    button("enable-job", enable)
                        .disabled(unpicked)
                        .on_click(cx.listener(|this, _, window, cx| this.enable_job(window, cx))),
                )
                .child(
                    button("run-job", "admin.run_now")
                        .disabled(unpicked)
                        .on_click(cx.listener(|this, _, window, cx| this.run_job(window, cx))),
                )
                .child(
                    button("delete-job", "menu.delete")
                        .disabled(unpicked)
                        .on_click(cx.listener(|this, _, _, cx| this.ask_delete(cx))),
                )
            });
        let every = match INTERVALS[self.interval] {
            0 => tr("admin.no_refresh"),
            seconds => format!("{} {seconds}", tr("admin.every")),
        };
        let idle_label = if self.hide_idle {
            "admin.show_idle"
        } else {
            "admin.hide_idle"
        };
        let toolbar = toolbar
            .child(
                Button::new("interval")
                    .xsmall()
                    .ghost()
                    .label(every)
                    .on_click(cx.listener(|this, _, _, cx| this.next_interval(cx))),
            )
            .when(self.page == Page::Sessions, |bar| {
                bar.child(
                    button("hide-idle", idle_label)
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_idle(cx))),
                )
            })
            .when(self.page != Page::Jobs, |bar| {
                bar.child(div().w(px(220.)).child(Input::new(&self.filter).xsmall()))
            });
        let details = self
            .selected()
            .filter(|_| self.page == Page::Sessions)
            .map(|found| {
                let head = [
                    found.pid.as_str(),
                    &found.user,
                    &found.database,
                    &found.application,
                    &found.client,
                    &found.state,
                    &found.wait,
                ]
                .into_iter()
                .filter(|text| !text.is_empty())
                .collect::<Vec<_>>()
                .join(" · ");
                v_flex()
                    .id("details")
                    .h(px(200.))
                    .p_2()
                    .gap_1()
                    .overflow_scroll()
                    .border_t_1()
                    .border_color(cx.theme().border)
                    .text_xs()
                    .child(head)
                    .child(
                        h_flex().child(
                            Button::new("explain")
                                .xsmall()
                                .label(tr("admin.plan"))
                                .disabled(found.query.is_empty())
                                .on_click(
                                    cx.listener(|this, _, window, cx| this.explain(window, cx)),
                                ),
                        ),
                    )
                    .children(found.query.lines().map(|line| div().child(line.to_owned())))
                    .children(self.plan.iter().map(|line| div().child(line.clone())))
            });
        let asked = self.asked.clone();
        let table = match self.page {
            Page::Sessions => &self.session_table,
            Page::Locks => &self.lock_table,
            Page::Jobs => &self.job_table,
        };
        let jobs = self.page == Page::Jobs;
        let form = self.job_form.as_ref().filter(|_| jobs).map(|fields| {
            h_flex()
                .p_2()
                .gap_2()
                .children(
                    fields
                        .iter()
                        .map(|field| div().w(px(220.)).child(Input::new(field).small())),
                )
                .child(
                    Button::new("step-kind")
                        .small()
                        .label(tr(if self.batch {
                            "admin.step_batch"
                        } else {
                            "admin.step_sql"
                        }))
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_batch(cx))),
                )
                .child(
                    Button::new("create-job")
                        .small()
                        .primary()
                        .disabled(self.stopping)
                        .label(tr("objects.execute"))
                        .on_click(cx.listener(|this, _, window, cx| this.create_job(window, cx))),
                )
                .when(self.selected_job().is_some(), |form| {
                    form.child(
                        Button::new("add-to-job")
                            .small()
                            .disabled(self.stopping)
                            .label(tr("admin.add_to_job"))
                            .on_click(
                                cx.listener(|this, _, window, cx| this.add_to_job(window, cx)),
                            ),
                    )
                    .child(
                        Button::new("edit-in-job")
                            .small()
                            .disabled(self.stopping)
                            .label(tr("admin.edit_in_job"))
                            .on_click(
                                cx.listener(|this, _, window, cx| this.edit_in_job(window, cx)),
                            ),
                    )
                    .child(
                        Button::new("remove-from-job")
                            .small()
                            .disabled(self.stopping)
                            .label(tr("admin.remove_from_job"))
                            .on_click(
                                cx.listener(|this, _, window, cx| this.remove_from_job(window, cx)),
                            ),
                    )
                })
        });
        let deleting = self.deleting.as_ref().filter(|_| jobs).map(|job| {
            h_flex()
                .p_2()
                .gap_2()
                .child(div().text_color(cx.theme().danger).child(format!(
                    "{} {}",
                    tr("admin.ask_delete"),
                    job.name
                )))
                .child(
                    Button::new("confirm-delete")
                        .small()
                        .primary()
                        .label(tr("admin.confirm"))
                        .on_click(
                            cx.listener(|this, _, window, cx| this.confirm_delete(window, cx)),
                        ),
                )
                .child(
                    Button::new("abort-delete")
                        .small()
                        .label(tr("button.cancel"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.deleting = None;
                            cx.notify();
                        })),
                )
        });
        v_flex()
            .size_full()
            .child(pages)
            .child(toolbar)
            .when_some(asked, |view, (how, target)| {
                view.child(self.question(how, &target, cx))
            })
            .children(form)
            .children(deleting)
            .when_some(self.message.clone(), |view, message| {
                view.child(div().px_2().child(message))
            })
            .child(div().flex_1().min_h_0().child(DataTable::new(table)))
            .children(details)
    }
}

pub struct AdminPanel {
    view: Option<Entity<AdminView>>,
    focus: FocusHandle,
}

impl AdminPanel {
    pub fn new(
        source: Arc<dyn Source>,
        generation: Option<u64>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            view: Some(cx.new(|cx| AdminView::new(source, generation, window, cx))),
            focus: cx.focus_handle(),
        }
    }

    pub fn view(&self) -> Option<&Entity<AdminView>> {
        self.view.as_ref()
    }
}

impl BasePanel for AdminPanel {
    fn panel_name(&self) -> &'static str {
        PANEL
    }
}

impl Panel for AdminPanel {
    fn title(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        tr("admin.title")
    }
}

impl EventEmitter<PanelEvent> for AdminPanel {}

impl Focusable for AdminPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for AdminPanel {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let panel = div().track_focus(&self.focus).size_full();
        match &self.view {
            Some(view) => panel.child(view.clone()),
            None => panel.p_2().child(tr("objects.disconnected")),
        }
    }
}
