//! The debugger of a PL/pgSQL function: the call, the source with its breakpoints, the stack and
//! the variables, in a tab of its own.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;

use bobr_core::{Error, ErrorCode};
use bobr_jdbc::supervisor::{Session, Supervisor};
use bobr_providers::pg::debug::{Debugger, State, Step, Stopped};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dock::{BasePanel, Panel, PanelEvent, panel_handle, register_panel};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{App, Context, Entity, EventEmitter, FocusHandle, Focusable, Window, div, px};

use crate::connection::Active;
use crate::i18n::tr;

/// Written into the layout file. A restored tab is empty: there is no connection yet.
pub const PANEL: &str = "debug";

/// What the tab asks. The calls block and come from a background thread.
pub trait Source: Send + Sync + 'static {
    fn start(&self, call: &str) -> Result<State, Error>;

    /// Waits for another session, that of the process `pid` or any one, to call the function.
    fn attach(&self, pid: Option<u32>) -> Result<State, Error>;

    /// Ends what waits for a call of another session. It returns at once.
    fn interrupt(&self);

    fn step(&self, step: Step) -> Result<State, Error>;

    fn breakpoint(&self, function: u32, line: u32, set: bool) -> Result<(), Error>;

    /// Ends the call with an error.
    fn stop(&self) -> Result<(), Error>;
}

/// The function `schema.name` of an open PostgreSQL connection.
pub struct PgDebug {
    active: Arc<Active>,
    database: Option<String>,
    schema: String,
    name: String,
    worker: Arc<Supervisor>,
    running: Mutex<Option<Debugger>>,
    cancel: Arc<AtomicBool>,
}

impl PgDebug {
    pub fn new(
        active: Arc<Active>,
        database: Option<String>,
        schema: String,
        name: String,
    ) -> Self {
        Self {
            worker: active.worker.clone(),
            active,
            database,
            schema,
            name,
            running: Mutex::new(None),
            cancel: Arc::default(),
        }
    }

    fn running(&self) -> std::sync::MutexGuard<'_, Option<Debugger>> {
        self.running.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The debugger of a call which stands, or an error.
    fn with<T>(&self, ask: impl FnOnce(&Debugger) -> Result<T, Error>) -> Result<T, Error> {
        match self.running().as_ref() {
            Some(debugger) => ask(debugger),
            None => Err(Error::new(ErrorCode::InvalidArgument, "Nothing runs")),
        }
    }
}

impl PgDebug {
    fn session(&self) -> Result<Session, Error> {
        self.active
            .own_session(self.database.as_deref())
            .map_err(|message| Error::new(ErrorCode::Database, message))
    }
}

impl Source for PgDebug {
    fn attach(&self, pid: Option<u32>) -> Result<State, Error> {
        self.cancel.store(false, Ordering::SeqCst);
        let (debugger, state) = Debugger::attach(
            self.worker.clone(),
            self.session()?,
            self.session()?,
            &self.schema,
            &self.name,
            pid,
            self.cancel.clone(),
        )?;
        *self.running() = matches!(state, State::Stopped(_)).then_some(debugger);
        Ok(state)
    }

    fn interrupt(&self) {
        self.cancel.store(true, Ordering::SeqCst);
    }

    fn start(&self, call: &str) -> Result<State, Error> {
        let (debugger, state) = Debugger::start(
            self.worker.clone(),
            self.session()?,
            self.session()?,
            &self.schema,
            &self.name,
            call,
        )?;
        *self.running() = matches!(state, State::Stopped(_)).then_some(debugger);
        Ok(state)
    }

    fn step(&self, step: Step) -> Result<State, Error> {
        let state = self.with(|debugger| debugger.step(step));
        if !matches!(state, Ok(State::Stopped(_))) {
            // closes the sessions, on this thread of the background
            drop(self.running().take());
        }
        state
    }

    fn breakpoint(&self, function: u32, line: u32, set: bool) -> Result<(), Error> {
        self.with(|debugger| debugger.breakpoint(function, line, set))
    }

    fn stop(&self) -> Result<(), Error> {
        let stopped = self.with(Debugger::abort);
        drop(self.running().take());
        stopped
    }
}

impl Drop for PgDebug {
    fn drop(&mut self) {
        // closing sessions waits for the database, which a window must not
        let left = self.running.get_mut().map(Option::take);
        if let Ok(Some(debugger)) = left {
            thread::spawn(move || drop(debugger));
        }
    }
}

enum Answer {
    State(State),
    Stopped,
    Breakpoint(u32, u32, bool),
}

pub struct DebugView {
    source: Arc<dyn Source>,
    call: Entity<InputState>,
    stopped: Option<Stopped>,
    /// Function and line.
    breakpoints: HashSet<(u32, u32)>,
    busy: bool,
    /// Waits for, or stands in, a call of another session.
    attached: bool,
    interrupted: bool,
    pid: Entity<InputState>,
    message: Option<String>,
}

/// A tab which is closed does not go on waiting for a call.
impl Drop for DebugView {
    fn drop(&mut self) {
        if self.attached {
            self.source.interrupt();
        }
    }
}

impl DebugView {
    pub fn new(
        source: Arc<dyn Source>,
        call: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let call = cx.new(|cx| InputState::new(window, cx).default_value(call));
        Self {
            source,
            call,
            stopped: None,
            breakpoints: HashSet::new(),
            busy: false,
            attached: false,
            interrupted: false,
            pid: cx.new(|cx| InputState::new(window, cx).placeholder(tr("debug.pid"))),
            message: None,
        }
    }

    pub fn stopped(&self) -> Option<&Stopped> {
        self.stopped.as_ref()
    }

    pub fn message(&self) -> Option<&str> {
        self.message.as_deref()
    }

    pub fn breakpoints(&self) -> &HashSet<(u32, u32)> {
        &self.breakpoints
    }

    fn run(
        &mut self,
        ask: impl FnOnce(&dyn Source) -> Result<Answer, Error> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        if self.busy {
            return;
        }
        self.busy = true;
        self.message = None;
        cx.notify();
        let source = self.source.clone();
        let answer = cx.background_spawn(async move { ask(&*source) });
        cx.spawn(async move |this, cx| {
            let answer = answer.await;
            _ = this.update(cx, |this, cx| {
                this.busy = false;
                if std::mem::take(&mut this.interrupted) {
                    this.end(tr("debug.stopped"));
                    return cx.notify();
                }
                match answer {
                    Ok(Answer::State(State::Stopped(stopped))) => this.stopped = Some(stopped),
                    // a call of another session gives its result to that session
                    Ok(Answer::State(State::Finished(result))) if this.attached => {
                        debug_assert!(result.is_empty());
                        this.end(tr("debug.ended"));
                    }
                    Ok(Answer::State(State::Finished(result))) => {
                        this.end(format!("{} {result}", tr("debug.finished")));
                    }
                    Ok(Answer::Stopped) => this.end(tr("debug.stopped")),
                    Ok(Answer::Breakpoint(function, line, true)) => {
                        this.breakpoints.insert((function, line));
                    }
                    Ok(Answer::Breakpoint(function, line, false)) => {
                        this.breakpoints.remove(&(function, line));
                    }
                    Err(error) => {
                        this.attached &= this.stopped.is_some();
                        this.message = Some(error.to_string());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn end(&mut self, message: String) {
        self.stopped = None;
        self.attached = false;
        // they belong to the session which is gone
        self.breakpoints.clear();
        self.message = Some(message);
    }

    pub fn start(&mut self, cx: &mut Context<Self>) {
        if self.stopped.is_some() {
            return;
        }
        if !self.busy {
            self.attached = false;
        }
        let call = self.call.read(cx).value().to_string();
        self.run(move |source| source.start(&call).map(Answer::State), cx);
    }

    /// Waits for a call which another session makes.
    pub fn attach(&mut self, cx: &mut Context<Self>) {
        if self.stopped.is_some() || self.busy {
            return;
        }
        let text = self.pid.read(cx).value().trim().to_owned();
        let pid = match text.parse::<u32>() {
            Ok(pid) => Some(pid),
            Err(_) if text.is_empty() => None,
            Err(_) => {
                self.message = Some(tr("debug.bad_pid"));
                return cx.notify();
            }
        };
        self.attached = true;
        self.run(move |source| source.attach(pid).map(Answer::State), cx);
    }

    pub fn step(&mut self, step: Step, cx: &mut Context<Self>) {
        if self.stopped.is_some() {
            self.run(move |source| source.step(step).map(Answer::State), cx);
        }
    }

    pub fn stop(&mut self, cx: &mut Context<Self>) {
        if self.busy && self.attached {
            self.interrupted = true;
            self.source.interrupt();
        } else if self.stopped.is_some() {
            self.run(|source| source.stop().map(|()| Answer::Stopped), cx);
        }
    }

    /// Sets or removes a breakpoint on a line of the running function.
    pub fn toggle(&mut self, line: u32, cx: &mut Context<Self>) {
        let Some(top) = self.stopped.as_ref().and_then(|s| s.stack.first()) else {
            return;
        };
        let function = top.function;
        let set = !self.breakpoints.contains(&(function, line));
        self.run(
            move |source| {
                source.breakpoint(function, line, set)?;
                Ok(Answer::Breakpoint(function, line, set))
            },
            cx,
        );
    }

    fn lines(&self, stopped: &Stopped, cx: &mut Context<Self>) -> gpui_kit::AnyElement {
        let top = stopped.stack.first();
        let (function, current) = top.map_or((0, 0), |frame| (frame.function, frame.line));
        let rows = stopped.source.iter().zip(1u32..).map(|(text, line)| {
            let mark = if self.breakpoints.contains(&(function, line)) {
                "●"
            } else {
                " "
            };
            h_flex()
                .gap_2()
                .when(line == current, |row| row.bg(cx.theme().accent))
                .child(
                    Button::new(("line", line))
                        .xsmall()
                        .ghost()
                        .label(format!("{mark} {line}"))
                        .on_click(cx.listener(move |this, _, _, cx| this.toggle(line, cx))),
                )
                .child(text.replace('\t', "    "))
        });
        v_flex()
            .id("source")
            .size_full()
            .overflow_scroll()
            .font_family(cx.theme().mono_font_family.clone())
            .children(rows)
            .into_any_element()
    }
}

impl Render for DebugView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let paused = self.stopped.is_some() && !self.busy;
        let button = |id: &'static str, key: &str, on: bool| {
            Button::new(id).small().disabled(!on).label(tr(key))
        };
        let bar = h_flex()
            .p_2()
            .gap_2()
            .child(div().flex_1().child(Input::new(&self.call).small()))
            .child(
                button("start", "debug.start", self.stopped.is_none() && !self.busy)
                    .primary()
                    .on_click(cx.listener(|this, _, _, cx| this.start(cx))),
            )
            .child(div().w(px(120.)).child(Input::new(&self.pid).small()))
            .child(
                button(
                    "attach",
                    "debug.attach",
                    self.stopped.is_none() && !self.busy,
                )
                .on_click(cx.listener(|this, _, _, cx| this.attach(cx))),
            )
            .child(
                button("into", "debug.into", paused)
                    .on_click(cx.listener(|this, _, _, cx| this.step(Step::Into, cx))),
            )
            .child(
                button("over", "debug.over", paused)
                    .on_click(cx.listener(|this, _, _, cx| this.step(Step::Over, cx))),
            )
            .child(
                button("continue", "debug.continue", paused)
                    .on_click(cx.listener(|this, _, _, cx| this.step(Step::Continue, cx))),
            )
            .child(
                button("stop", "debug.stop", paused || (self.busy && self.attached))
                    .on_click(cx.listener(|this, _, _, cx| this.stop(cx))),
            );
        let note = match &self.message {
            _ if self.busy && self.attached && self.stopped.is_none() => tr("debug.waiting"),
            _ if self.busy => tr("debug.running"),
            Some(message) => message.clone(),
            None => tr("debug.warning"),
        };
        let source = match &self.stopped {
            Some(stopped) => self.lines(stopped, cx),
            None => div().into_any_element(),
        };
        let side = self.stopped.as_ref().map(|stopped| {
            let stack = stopped.stack.iter().map(|frame| {
                div().child(format!(
                    "{}({}) : {}",
                    frame.name, frame.arguments, frame.line
                ))
            });
            let variables = stopped.variables.iter().map(|[name, kind, value]| {
                h_flex()
                    .gap_2()
                    .child(div().w(px(110.)).child(name.clone()))
                    .child(div().w(px(90.)).child(kind.clone()))
                    .child(value.clone())
            });
            v_flex()
                .id("side")
                .w(px(360.))
                .h_full()
                .overflow_scroll()
                .p_2()
                .gap_1()
                .text_sm()
                .child(
                    div()
                        .text_color(cx.theme().muted_foreground)
                        .child(tr("debug.stack")),
                )
                .children(stack)
                .child(
                    div()
                        .pt_2()
                        .text_color(cx.theme().muted_foreground)
                        .child(tr("debug.variables")),
                )
                .children(variables)
        });
        v_flex()
            .size_full()
            .child(bar)
            .child(div().px_2().text_sm().child(note))
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .items_start()
                    .child(div().flex_1().h_full().min_w_0().child(source))
                    .children(side),
            )
    }
}

pub(crate) fn register(cx: &mut App) {
    register_panel(cx, PANEL, |_, _, cx| {
        panel_handle(cx.new(|cx| DebugPanel {
            view: None,
            title: String::new(),
            focus: cx.focus_handle(),
        }))
    });
}

pub struct DebugPanel {
    view: Option<Entity<DebugView>>,
    title: String,
    focus: FocusHandle,
}

impl DebugPanel {
    pub fn new(
        source: Arc<dyn Source>,
        schema: &str,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let quoted = bobr_providers::pg::quote_identifier;
        let call = format!("select {}.{}()", quoted(schema), quoted(name));
        Self {
            view: Some(cx.new(|cx| DebugView::new(source, call, window, cx))),
            title: name.to_owned(),
            focus: cx.focus_handle(),
        }
    }

    pub fn view(&self) -> Option<&Entity<DebugView>> {
        self.view.as_ref()
    }
}

impl BasePanel for DebugPanel {
    fn panel_name(&self) -> &'static str {
        PANEL
    }
}

impl Panel for DebugPanel {
    fn title(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        format!("{} {}", tr("debug.title"), self.title)
    }
}

impl EventEmitter<PanelEvent> for DebugPanel {}

impl Focusable for DebugPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for DebugPanel {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let panel = div().track_focus(&self.focus).size_full();
        match &self.view {
            Some(view) => panel.child(view.clone()),
            None => panel.p_2().child(tr("objects.disconnected")),
        }
    }
}
