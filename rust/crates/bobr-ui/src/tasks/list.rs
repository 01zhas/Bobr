//! The tab of saved tasks: run, delete, a new task of a script, and the history of the runs.

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;

use futures_channel::mpsc;
use futures_util::StreamExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::dock::{BasePanel, Panel, PanelEvent, panel_handle, register_panel};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Sizable as _, WindowExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::*;
use gpui_kit::{
    App, Context, Entity, EventEmitter, FocusHandle, Focusable, SharedString, Window, div, px,
};
use jiff::Timestamp;
use jiff::tz::TimeZone;

use super::saved::{Action, Record, Store, Task};
use crate::i18n::tr;
use crate::policy::Policy;

/// Written into the layout file. A restored tab is empty until it is opened again.
pub const PANEL: &str = "database-tasks";

/// Lines of a run which the tab keeps, and runs of the history which it shows.
const LINES: usize = 8;
const RUNS: usize = 30;

pub(crate) fn register(cx: &mut App) {
    register_panel(cx, PANEL, |_, _, cx| {
        panel_handle(cx.new(|cx| TasksPanel {
            view: None,
            focus: cx.focus_handle(),
        }))
    });
}

/// The connection which a new task of a script belongs to.
#[derive(Debug, Clone, Default)]
pub struct For {
    pub project: String,
    pub id: String,
    pub name: String,
}

enum Said {
    Line(String),
    Ended(Result<(), String>),
}

pub struct TasksView {
    store: Store,
    chosen: For,
    name: Entity<InputState>,
    file: Entity<InputState>,
    /// The folder which is made, or which a task is moved to.
    folder: Entity<InputState>,
    folders: Vec<String>,
    /// The list is grouped by the kind of the tasks in place of their folders.
    grouped: bool,
    /// The history shows the runs of this task alone.
    history_of: Option<String>,
    tasks: Vec<Task>,
    history: Vec<Record>,
    /// A restore or a script which waits for the user to confirm it.
    asked: Option<Task>,
    /// Set while a task runs; setting the flag ends it.
    running: Option<Arc<AtomicBool>>,
    lines: VecDeque<String>,
    message: Option<String>,
}

impl TasksView {
    pub fn new(store: Store, chosen: For, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let name = cx.new(|cx| InputState::new(window, cx).placeholder(tr("tasks.name")));
        let file = cx.new(|cx| InputState::new(window, cx).placeholder(tr("tasks.script_file")));
        let folder = cx.new(|cx| InputState::new(window, cx).placeholder(tr("tasks.folder")));
        let mut this = Self {
            store,
            chosen,
            name,
            file,
            folder,
            folders: Vec::new(),
            grouped: false,
            history_of: None,
            tasks: Vec::new(),
            history: Vec::new(),
            asked: None,
            running: None,
            lines: VecDeque::new(),
            message: None,
        };
        this.reload(cx);
        this
    }

    pub fn choose(&mut self, chosen: For, cx: &mut Context<Self>) {
        self.chosen = chosen;
        self.reload(cx);
    }

    pub fn reload(&mut self, cx: &mut Context<Self>) {
        self.folders = self.store.folders().unwrap_or_default();
        match (self.store.tasks(), self.store.history()) {
            (Ok(tasks), Ok(history)) => {
                self.tasks = tasks;
                self.history = history;
            }
            (Err(message), _) | (_, Err(message)) => self.message = Some(message),
        }
        cx.notify();
    }

    pub fn tasks(&self) -> &[Task] {
        &self.tasks
    }

    pub fn asked(&self) -> Option<&Task> {
        self.asked.as_ref()
    }

    pub fn message(&self) -> Option<&str> {
        self.message.as_deref()
    }

    /// A new task which runs the script of a file on the chosen connection.
    pub fn add_script(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.name.read(cx).value().trim().to_owned();
        let file = std::path::PathBuf::from(self.file.read(cx).value().trim());
        if !file.is_absolute() {
            self.message = Some(tr("tasks.need_path"));
            cx.notify();
            return;
        }
        let task = Task {
            name,
            project: self.chosen.project.clone(),
            connection: self.chosen.id.clone(),
            database: String::new(),
            programs: String::new(),
            folder: String::new(),
            action: Action::Script { file },
        };
        self.message = self.store.save(task).err();
        if self.message.is_none() {
            for input in [&self.name, &self.file] {
                input.update(cx, |input, cx| input.set_value("", window, cx));
            }
        }
        self.reload(cx);
    }

    pub fn set_script(
        &mut self,
        name: &str,
        file: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.name
            .update(cx, |input, cx| input.set_value(name.to_owned(), window, cx));
        self.file
            .update(cx, |input, cx| input.set_value(file.to_owned(), window, cx));
    }

    pub fn delete(&mut self, name: &str, cx: &mut Context<Self>) {
        self.message = self.store.remove(name).err();
        self.reload(cx);
    }

    pub fn folders(&self) -> &[String] {
        &self.folders
    }

    pub fn copy(&mut self, name: &str, cx: &mut Context<Self>) {
        self.message = self.store.copy(name).err();
        self.reload(cx);
    }

    pub fn set_folder(&mut self, folder: &str, window: &mut Window, cx: &mut Context<Self>) {
        let folder = folder.to_owned();
        self.folder
            .update(cx, |input, cx| input.set_value(folder, window, cx));
    }

    /// Makes the folder of the typed name.
    pub fn add_folder(&mut self, cx: &mut Context<Self>) {
        let folder = self.folder.read(cx).value().trim().to_owned();
        self.message = self.store.add_folder(&folder).err();
        self.reload(cx);
    }

    pub fn remove_folder(&mut self, folder: &str, cx: &mut Context<Self>) {
        self.message = self.store.remove_folder(folder).err();
        self.reload(cx);
    }

    /// Moves the task into the typed folder, or out of its folder when none is typed.
    pub fn move_task(&mut self, name: &str, cx: &mut Context<Self>) {
        let folder = self.folder.read(cx).value().trim().to_owned();
        self.message = self.store.move_to(name, &folder).err();
        self.reload(cx);
    }

    pub fn group_by_kind(&mut self, on: bool, cx: &mut Context<Self>) {
        self.grouped = on;
        cx.notify();
    }

    pub fn clear_history(&mut self, cx: &mut Context<Self>) {
        let task = self.history_of.as_deref();
        self.message = self.store.clear_history(task).err();
        self.reload(cx);
    }

    /// The tasks under the header of their group, in the order of the list.
    pub fn groups(&self) -> Vec<(String, Vec<&Task>)> {
        let of = |task: &Task| match self.grouped {
            true => kind(&task.action),
            false => task.folder.clone(),
        };
        let mut keys: Vec<String> = match self.grouped {
            true => self.tasks.iter().map(of).collect(),
            false => std::iter::once(String::new())
                .chain(self.folders.iter().cloned())
                .collect(),
        };
        keys.sort();
        keys.dedup();
        keys.into_iter()
            .map(|key| {
                let tasks = self.tasks.iter().filter(|task| of(task) == key).collect();
                (key, tasks)
            })
            .collect()
    }

    /// A backup and an export start at once; what changes the database asks first.
    pub fn start(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.running.is_some() {
            return;
        }
        let Some(task) = self.tasks.iter().find(|task| task.name == name).cloned() else {
            return;
        };
        self.message = None;
        match task.action {
            Action::Backup { .. } | Action::BackupAll { .. } | Action::Export(_) => {
                self.run(task, window, cx)
            }
            _ => self.asked = Some(task),
        }
        cx.notify();
    }

    pub fn confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(task) = self.asked.take().filter(|_| self.running.is_none()) {
            self.run(task, window, cx);
            cx.notify();
        }
    }

    fn run(&mut self, task: Task, window: &mut Window, cx: &mut Context<Self>) {
        if Policy::of(cx).forbids(&task.action) {
            self.message = Some(tr("policy.forbidden"));
            return;
        }
        let connections = crate::connection::global(cx);
        let active = connections
            .read(cx)
            .all()
            .iter()
            .find(|open| open.project == task.project && open.id == task.connection)
            .cloned();
        let Some(active) = active else {
            self.message = Some(tr("tasks.connect_first"));
            return;
        };
        let cancel = Arc::new(AtomicBool::new(false));
        let task_name = task.name.clone();
        self.running = Some(cancel.clone());
        self.lines.clear();
        let store = self.store.clone();
        let (sender, mut receiver) = mpsc::unbounded();
        // a task may take hours, which is no work for the pool of short ones
        thread::spawn(move || {
            let result = store.run(&task, &active, true, &cancel, &mut |line| {
                _ = sender.unbounded_send(Said::Line(line.to_owned()));
            });
            _ = sender.unbounded_send(Said::Ended(result));
        });
        let name = task_name;
        cx.spawn_in(window, async move |this, cx| {
            while let Some(said) = receiver.next().await {
                let kept = this.update_in(cx, |this, window, cx| {
                    match said {
                        Said::Line(line) => {
                            this.lines.push_back(line);
                            if this.lines.len() > LINES {
                                this.lines.pop_front();
                            }
                        }
                        Said::Ended(result) => {
                            this.running = None;
                            let said = match result {
                                Ok(()) => tr("tasks.done"),
                                Err(message) => message,
                            };
                            // also seen when another tab is in front
                            window.push_notification(format!("{name}: {said}"), cx);
                            this.message = Some(said);
                            this.reload(cx);
                        }
                    }
                    cx.notify();
                });
                if kept.is_err() {
                    return;
                }
            }
        })
        .detach();
    }

    pub fn cancel(&mut self) {
        if let Some(cancel) = &self.running {
            cancel.store(true, Ordering::Relaxed);
        }
    }
}

/// A tab which is closed takes its task with it.
impl Drop for TasksView {
    fn drop(&mut self) {
        self.cancel();
    }
}

fn kind(action: &Action) -> String {
    tr(match action {
        Action::Backup { .. } | Action::BackupAll { .. } => "tasks.backup",
        Action::Restore { .. } => "tasks.restore",
        Action::Script { .. } => "tasks.script",
        Action::Sql { .. } => "tasks.tool",
        Action::Export(_) => "results.export",
        Action::Import(_) => "transfer.import",
    })
}

fn when(seconds: u64) -> String {
    let time = i64::try_from(seconds)
        .ok()
        .and_then(|seconds| Timestamp::from_second(seconds).ok());
    time.map_or_else(String::new, |time| {
        time.to_zoned_datetime(TimeZone::system())
            .strftime("%Y-%m-%d %H:%M:%S")
            .to_string()
    })
}

impl Render for TasksView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let running = self.running.is_some();
        let muted = cx.theme().muted_foreground;
        let mut rows = Vec::new();
        let mut at = 0_usize;
        for (group, tasks) in self.groups() {
            if !group.is_empty() {
                let folder = (!self.grouped).then(|| {
                    let folder = group.clone();
                    Button::new(SharedString::from(format!("remove-folder-{group}")))
                        .xsmall()
                        .label(tr("tasks.delete_folder"))
                        .on_click(
                            cx.listener(move |this, _, _, cx| this.remove_folder(&folder, cx)),
                        )
                });
                rows.push(
                    h_flex()
                        .gap_2()
                        .pt_1()
                        .child(div().text_color(muted).child(group.clone()))
                        .children(folder),
                );
            }
            for task in tasks {
                at += 1;
                let [run, delete, copy, moved, of] = std::array::from_fn(|_| task.name.clone());
                rows.push(
                    h_flex()
                        .gap_2()
                        .child(
                            Button::new(("history", at))
                                .xsmall()
                                .ghost()
                                .label(task.name.clone())
                                .tooltip(tr("tasks.show_runs"))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    let same = this.history_of.as_deref() == Some(&of);
                                    this.history_of = (!same).then(|| of.clone());
                                    cx.notify();
                                })),
                        )
                        .child(div().w(px(90.)).child(kind(&task.action)))
                        .child(div().flex_1().truncate().child(task.action.detail()))
                        .child(
                            Button::new(("run", at))
                                .xsmall()
                                .primary()
                                .disabled(running)
                                .label(tr("tasks.start"))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.start(&run, window, cx);
                                })),
                        )
                        .child(
                            Button::new(("copy", at))
                                .xsmall()
                                .label(tr("tasks.copy"))
                                .on_click(cx.listener(move |this, _, _, cx| this.copy(&copy, cx))),
                        )
                        .child(
                            Button::new(("move", at))
                                .xsmall()
                                .label(tr("tasks.move"))
                                .on_click(
                                    cx.listener(move |this, _, _, cx| this.move_task(&moved, cx)),
                                ),
                        )
                        .child(
                            Button::new(("delete", at))
                                .xsmall()
                                .disabled(running)
                                .label(tr("tasks.delete"))
                                .on_click(
                                    cx.listener(move |this, _, _, cx| this.delete(&delete, cx)),
                                ),
                        ),
                );
            }
        }
        let bar = h_flex()
            .gap_2()
            .child(div().w(px(200.)).child(Input::new(&self.folder).small()))
            .child(
                Button::new("new-folder")
                    .small()
                    .label(tr("tasks.new_folder"))
                    .on_click(cx.listener(|this, _, _, cx| this.add_folder(cx))),
            )
            .child(
                Checkbox::new("group-tasks")
                    .label(tr("tasks.group_by_kind"))
                    .checked(self.grouped)
                    .on_click(cx.listener(|this, on: &bool, _, cx| this.group_by_kind(*on, cx))),
            );
        let new = h_flex()
            .gap_2()
            .child(div().w(px(200.)).child(Input::new(&self.name).small()))
            .child(div().w(px(420.)).child(Input::new(&self.file).small()))
            .child(
                Button::new("add")
                    .small()
                    .label(format!("{} {}", tr("tasks.add_script"), self.chosen.name))
                    .on_click(cx.listener(|this, _, window, cx| this.add_script(window, cx))),
            );
        let question = self.asked.clone().map(|task| {
            h_flex()
                .gap_2()
                .child(div().text_color(cx.theme().danger).child(format!(
                    "{} {} · {}",
                    tr("tasks.ask_run"),
                    task.name,
                    task.action.detail()
                )))
                .child(
                    Button::new("confirm")
                        .small()
                        .primary()
                        .label(tr("tasks.start"))
                        .on_click(cx.listener(|this, _, window, cx| this.confirm(window, cx))),
                )
                .child(
                    Button::new("abort")
                        .small()
                        .label(tr("button.cancel"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.asked = None;
                            cx.notify();
                        })),
                )
        });
        let of = self.history_of.clone();
        let runs = self
            .history
            .iter()
            .rev()
            .filter(|run| of.as_ref().is_none_or(|of| *of == run.task));
        let history = runs.take(RUNS).map(|run| {
            let outcome = run.error.clone().unwrap_or_else(|| tr("tasks.done"));
            h_flex()
                .gap_2()
                .child(div().w(px(160.)).child(when(run.started)))
                .child(div().w(px(200.)).truncate().child(run.task.clone()))
                .child(div().w(px(60.)).child(format!("{} s", run.seconds)))
                .child(div().flex_1().truncate().child(outcome))
        });
        v_flex()
            .id("tasks")
            .size_full()
            .overflow_y_scroll()
            .p_2()
            .gap_2()
            .child(bar)
            .children(rows)
            .child(new)
            .children(question)
            .when(running, |view| {
                view.child(
                    Button::new("cancel")
                        .small()
                        .label(tr("tasks.cancel"))
                        .on_click(cx.listener(|this, _, _, _| this.cancel())),
                )
            })
            .when_some(self.message.clone(), |view, message| {
                view.child(div().child(message))
            })
            .children(self.lines.iter().cloned())
            .child(
                h_flex()
                    .pt_2()
                    .gap_2()
                    .child(div().text_color(muted).child(match &self.history_of {
                        Some(task) => format!("{} · {task}", tr("tasks.history")),
                        None => tr("tasks.history"),
                    }))
                    .child(
                        Button::new("clear-history")
                            .xsmall()
                            .label(tr("tasks.clear_history"))
                            .on_click(cx.listener(|this, _, _, cx| this.clear_history(cx))),
                    ),
            )
            .children(history)
    }
}

pub struct TasksPanel {
    view: Option<Entity<TasksView>>,
    focus: FocusHandle,
}

impl TasksPanel {
    pub fn new(view: Entity<TasksView>, cx: &mut Context<Self>) -> Self {
        Self {
            view: Some(view),
            focus: cx.focus_handle(),
        }
    }

    pub fn view(&self) -> Option<&Entity<TasksView>> {
        self.view.as_ref()
    }
}

impl BasePanel for TasksPanel {
    fn panel_name(&self) -> &'static str {
        PANEL
    }
}

impl Panel for TasksPanel {
    fn title(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        tr("tasks.list_title")
    }
}

impl EventEmitter<PanelEvent> for TasksPanel {}

impl Focusable for TasksPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for TasksPanel {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let panel = div().track_focus(&self.focus).size_full();
        match &self.view {
            Some(view) => panel.child(view.clone()),
            None => panel.p_2().child(tr("objects.disconnected")),
        }
    }
}
