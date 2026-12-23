//! The tab of sessions and locks.

use std::sync::Arc;
use std::time::Duration;

use bobr_providers::pg::{Lock, ServerSession, Stop};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dock::{BasePanel, Panel, PanelEvent, panel_handle, register_panel};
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

const INTERVAL: Duration = Duration::from_secs(5);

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

/// What is told apart from one read to the next: a process number is given out again.
fn identity(session: &ServerSession) -> (&str, &str) {
    (&session.pid, &session.started)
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
    selected: Option<(String, String)>,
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
        let mut subscriptions =
            vec![
                cx.subscribe(&session_table, |this, _, event: &TableEvent, cx| {
                    if let TableEvent::SelectRow(row) = event {
                        this.select(*row, cx);
                    }
                }),
            ];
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
            selected: None,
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
        cx.notify();
    }

    pub fn select(&mut self, row: usize, cx: &mut Context<Self>) {
        self.selected = self.sessions.get(row).map(|found| {
            let (pid, started) = identity(found);
            (pid.to_owned(), started.to_owned())
        });
        cx.notify();
    }

    fn disconnected(&mut self, cx: &mut Context<Self>) {
        self.source = None;
        self.polling = None;
        self.asked = None;
        self.selected = None;
        self.fill(Vec::new(), Vec::new(), cx);
        self.message = Some(tr("objects.disconnected"));
        cx.notify();
    }

    fn fill(&mut self, sessions: Vec<ServerSession>, locks: Vec<Lock>, cx: &mut Context<Self>) {
        let session_rows = sessions.iter().map(session_row).collect();
        let lock_rows = locks.iter().map(|lock| lock_row(lock, &sessions)).collect();
        self.sessions = sessions;
        self.locks = locks;
        // a selected session which is gone is forgotten, not replaced by its neighbor
        if self.selected().is_none() {
            self.selected = None;
        }
        let at = self.selected.as_ref().and_then(|selected| {
            self.sessions
                .iter()
                .position(|found| identity(found) == (&selected.0, &selected.1))
        });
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
        self.polling = Some(cx.spawn(async move |this, cx| {
            loop {
                let from = source.clone();
                let found = cx.background_spawn(async move { from.load() }).await;
                let drawn = this.update(cx, |this, cx| {
                    this.seen = false;
                    match found {
                        Ok((sessions, locks)) => this.fill(sessions, locks, cx),
                        Err(error) => this.message = Some(error.to_string()),
                    }
                    cx.notify();
                });
                if drawn.is_err() {
                    return;
                }
                cx.background_executor().timer(INTERVAL).await;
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
            })
            .on_click(cx.listener(|this, at: &usize, _, cx| {
                this.show(
                    if *at == 0 {
                        Page::Sessions
                    } else {
                        Page::Locks
                    },
                    cx,
                );
            }))
            .child(Tab::new().label(tr("navigator.sessions")))
            .child(Tab::new().label(tr("navigator.locks")));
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
            });
        let asked = self.asked.clone();
        let table = match self.page {
            Page::Sessions => &self.session_table,
            Page::Locks => &self.lock_table,
        };
        v_flex()
            .size_full()
            .child(pages)
            .child(toolbar)
            .when_some(asked, |view, (how, target)| {
                view.child(self.question(how, &target, cx))
            })
            .when_some(self.message.clone(), |view, message| {
                view.child(div().px_2().child(message))
            })
            .child(div().flex_1().min_h_0().child(DataTable::new(table)))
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
