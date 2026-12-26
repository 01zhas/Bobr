//! The tab of one backup or restore.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;

use bobr_providers::pg::dump::{Format, Job};
use futures_channel::mpsc;
use futures_util::StreamExt as _;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::dock::{BasePanel, Panel, PanelEvent, panel_handle, register_panel};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::tab::{Tab, TabBar};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    App, Context, Entity, EventEmitter, FocusHandle, Focusable, PathPromptOptions, Window, div, px,
};

use super::Runner;
use crate::i18n::tr;
use crate::policy::Policy;

/// Written into the layout file. A restored tab is empty: there is no connection yet.
pub const PANEL: &str = "database-tool";

/// Lines of the program which the tab keeps.
const KEPT: usize = 200;

pub(crate) fn register(cx: &mut App) {
    register_panel(cx, PANEL, |_, _, cx| {
        panel_handle(cx.new(|cx| DumpPanel {
            view: None,
            focus: cx.focus_handle(),
        }))
    });
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Backup,
    Restore,
}

const FORMATS: [(Format, &str, &str); 4] = [
    (Format::Custom, "tasks.format.custom", "backup"),
    (Format::Plain, "tasks.format.plain", "sql"),
    (Format::Tar, "tasks.format.tar", "tar"),
    (Format::Directory, "tasks.format.directory", "dir"),
];

/// Keeps a job as a task: its name, the job and the folder of the programs.
pub type Saver = Arc<dyn Fn(&str, &Job, &str) -> Result<(), String>>;

enum Said {
    Line(String),
    Ended(Result<(), String>),
}

/// The names of a list which is separated by commas.
fn names(list: &str) -> Vec<String> {
    let names = list.split(',').map(str::trim).filter(|n| !n.is_empty());
    names.map(str::to_owned).collect()
}

pub struct DumpView {
    kind: Kind,
    database: String,
    /// Where the server is, for the question of a restore.
    server: String,
    runner: Arc<dyn Runner>,
    file: Entity<InputState>,
    /// The folder of the programs, when they are not found by themselves.
    programs: Entity<InputState>,
    format: usize,
    schema_only: bool,
    data_only: bool,
    /// What a backup takes, separated by commas; all when empty.
    schemas: Entity<InputState>,
    tables: Entity<InputState>,
    clean: bool,
    /// The whole server with `pg_dumpall`, and only its roles and tablespaces.
    all: bool,
    globals_only: bool,
    /// A restore which waits for the user to confirm it.
    asked: Option<Job>,
    /// Set while a job runs; setting the flag ends it.
    running: Option<Arc<AtomicBool>>,
    lines: VecDeque<String>,
    message: Option<String>,
    /// The name under which the job is saved as a task, and what saves it.
    task: Entity<InputState>,
    saver: Option<Saver>,
}

impl DumpView {
    pub fn new(
        kind: Kind,
        database: String,
        server: String,
        runner: Arc<dyn Runner>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let file = cx.new(|cx| InputState::new(window, cx).placeholder(tr("tasks.file")));
        let programs = cx.new(|cx| InputState::new(window, cx).placeholder(tr("tasks.programs")));
        let schemas = cx.new(|cx| InputState::new(window, cx).placeholder(tr("tasks.schemas")));
        let tables = cx.new(|cx| InputState::new(window, cx).placeholder(tr("tasks.tables")));
        Self {
            kind,
            database,
            server,
            runner,
            file,
            programs,
            format: 0,
            schema_only: false,
            data_only: false,
            schemas,
            tables,
            clean: false,
            all: false,
            globals_only: false,
            asked: None,
            running: None,
            lines: VecDeque::new(),
            message: None,
            task: cx.new(|cx| InputState::new(window, cx).placeholder(tr("tasks.name"))),
            saver: None,
        }
    }

    pub fn set_saver(&mut self, saver: Saver, cx: &mut Context<Self>) {
        self.saver = Some(saver);
        cx.notify();
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let Some(saver) = self.saver.clone() else {
            return;
        };
        let name = self.task.read(cx).value().trim().to_owned();
        let programs = self.programs.read(cx).value().trim().to_owned();
        let saved = self.job(cx).and_then(|job| saver(&name, &job, &programs));
        self.message = Some(saved.err().unwrap_or_else(|| tr("tasks.saved")));
        cx.notify();
    }

    pub fn database(&self) -> &str {
        &self.database
    }

    pub fn kind(&self) -> Kind {
        self.kind
    }

    pub fn set_file(&mut self, path: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.file
            .update(cx, |input, cx| input.set_value(path.to_owned(), window, cx));
        cx.notify();
    }

    /// Backs up every database of the server, or only its roles and tablespaces.
    pub fn set_all(&mut self, all: bool, globals_only: bool, cx: &mut Context<Self>) {
        self.all = all;
        self.globals_only = globals_only;
        cx.notify();
    }

    pub fn running(&self) -> bool {
        self.running.is_some()
    }

    pub fn asked(&self) -> Option<&Job> {
        self.asked.as_ref()
    }

    pub fn message(&self) -> Option<&str> {
        self.message.as_deref()
    }

    pub fn lines(&self) -> impl Iterator<Item = &str> {
        self.lines.iter().map(String::as_str)
    }

    /// What a backup takes: names separated by commas.
    pub fn set_objects(
        &mut self,
        schemas: &str,
        tables: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        for (input, value) in [(&self.schemas, schemas), (&self.tables, tables)] {
            let value = value.to_owned();
            input.update(cx, |input, cx| input.set_value(value, window, cx));
        }
    }

    fn job(&self, cx: &App) -> Result<Job, String> {
        let path = PathBuf::from(self.file.read(cx).value().trim());
        if !path.is_absolute() {
            return Err(tr("tasks.need_path"));
        }
        let database = self.database.clone();
        Ok(match self.kind {
            Kind::Backup if self.all => Job::BackupAll {
                database,
                path,
                globals_only: self.globals_only,
            },
            Kind::Backup => Job::Backup {
                database,
                path,
                format: FORMATS[self.format].0,
                schema_only: self.schema_only,
                data_only: self.data_only,
                schemas: names(&self.schemas.read(cx).value()),
                tables: names(&self.tables.read(cx).value()),
            },
            Kind::Restore => Job::Restore {
                database,
                path,
                clean: self.clean,
            },
        })
    }

    /// A backup starts at once; a restore asks first.
    pub fn start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.running() {
            return;
        }
        self.message = None;
        match self.job(cx) {
            Ok(job @ (Job::Backup { .. } | Job::BackupAll { .. })) => self.run(job, window, cx),
            Ok(job) => self.asked = Some(job),
            Err(message) => self.message = Some(message),
        }
        cx.notify();
    }

    /// Starts the restore of the question, as it was asked.
    pub fn confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(job) = self.asked.take().filter(|_| !self.running()) {
            self.run(job, window, cx);
            cx.notify();
        }
    }

    pub fn abort(&mut self, cx: &mut Context<Self>) {
        self.asked = None;
        cx.notify();
    }

    pub fn cancel(&mut self) {
        if let Some(cancel) = &self.running {
            cancel.store(true, Ordering::Relaxed);
        }
    }

    fn run(&mut self, job: Job, window: &mut Window, cx: &mut Context<Self>) {
        let policy = Policy::of(cx);
        let restores = matches!(job, Job::Restore { .. });
        if restores && policy.import || !restores && policy.export {
            window.push_notification(tr("policy.forbidden"), cx);
            return;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        self.running = Some(cancel.clone());
        self.lines.clear();
        let runner = self.runner.clone();
        let programs = self.programs.read(cx).value().trim().to_owned();
        let (sender, mut receiver) = mpsc::unbounded();
        // the job may take hours, which is no work for the pool of short ones
        thread::spawn(move || {
            let programs = (!programs.is_empty()).then(|| Path::new(&programs));
            let result = runner.run(&job, programs, &cancel, &mut |line| {
                _ = sender.unbounded_send(Said::Line(line.to_owned()));
            });
            _ = sender.unbounded_send(Said::Ended(result.map_err(|error| error.to_string())));
        });
        cx.spawn_in(window, async move |this, cx| {
            while let Some(said) = receiver.next().await {
                let kept = this.update(cx, |this, cx| {
                    this.take(said);
                    cx.notify();
                });
                if kept.is_err() {
                    return;
                }
            }
        })
        .detach();
    }

    fn take(&mut self, said: Said) {
        match said {
            Said::Line(line) => {
                self.lines.push_back(line);
                if self.lines.len() > KEPT {
                    self.lines.pop_front();
                }
            }
            Said::Ended(result) => {
                self.running = None;
                self.message = Some(match result {
                    Ok(()) => tr("tasks.done"),
                    Err(message) => message,
                });
            }
        }
    }

    fn browse(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let chosen = match self.kind {
            Kind::Backup => {
                let home = std::env::var_os("HOME").map_or_else(|| "/".into(), PathBuf::from);
                let name = if self.all {
                    "all.sql".to_owned()
                } else {
                    format!("{}.{}", self.database, FORMATS[self.format].2)
                };
                let path = cx.prompt_for_new_path(&home, Some(&name));
                cx.background_spawn(async move { path.await.ok()?.ok()? })
            }
            Kind::Restore => {
                let paths = cx.prompt_for_paths(PathPromptOptions {
                    files: true,
                    directories: true,
                    multiple: false,
                    prompt: None,
                });
                cx.background_spawn(async move { paths.await.ok()?.ok()??.into_iter().next() })
            }
        };
        cx.spawn_in(window, async move |this, cx| {
            let Some(path) = chosen.await else { return };
            _ = this.update_in(cx, |this, window, cx| {
                this.set_file(&path.to_string_lossy(), window, cx);
            });
        })
        .detach();
    }

    fn options(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let check = |id: &'static str,
                     key: &str,
                     on: bool,
                     set: fn(&mut Self, bool),
                     cx: &mut Context<Self>| {
            Checkbox::new(id)
                .label(tr(key))
                .checked(on)
                .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                    set(this, *checked);
                    cx.notify();
                }))
        };
        match self.kind {
            // `pg_dumpall` writes one script and takes none of the choices of a database
            Kind::Backup if self.all => h_flex()
                .gap_3()
                .child(check(
                    "all-databases",
                    "tasks.all",
                    self.all,
                    |this, on| this.all = on,
                    cx,
                ))
                .child(check(
                    "globals-only",
                    "tasks.globals_only",
                    self.globals_only,
                    |this, on| this.globals_only = on,
                    cx,
                )),
            Kind::Backup => h_flex()
                .gap_3()
                .child(
                    TabBar::new("format")
                        .segmented()
                        .selected_index(self.format)
                        .on_click(cx.listener(|this, at: &usize, _, cx| {
                            this.format = *at;
                            cx.notify();
                        }))
                        .children(FORMATS.map(|(_, key, _)| Tab::new().label(tr(key)))),
                )
                .child(check(
                    "all-databases",
                    "tasks.all",
                    self.all,
                    |this, on| this.all = on,
                    cx,
                ))
                .child(check(
                    "schema-only",
                    "tasks.schema_only",
                    self.schema_only,
                    |this, on| {
                        this.schema_only = on;
                        this.data_only &= !on;
                    },
                    cx,
                ))
                .child(check(
                    "data-only",
                    "tasks.data_only",
                    self.data_only,
                    |this, on| {
                        this.data_only = on;
                        this.schema_only &= !on;
                    },
                    cx,
                ))
                .child(Input::new(&self.schemas).small())
                .child(Input::new(&self.tables).small()),
            Kind::Restore => h_flex().child(check(
                "clean",
                "tasks.clean",
                self.clean,
                |this, on| this.clean = on,
                cx,
            )),
        }
    }

    fn question(&self, job: &Job, cx: &mut Context<Self>) -> impl IntoElement {
        let what = format!(
            "{} {} · {} · {}",
            tr("tasks.ask_restore"),
            job.database(),
            self.server,
            job.path().display()
        );
        v_flex()
            .gap_1()
            .child(div().text_color(cx.theme().danger).child(what))
            .child(div().child(tr("tasks.script_warning")))
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("confirm")
                            .small()
                            .primary()
                            .label(tr("tasks.restore"))
                            .on_click(cx.listener(|this, _, window, cx| this.confirm(window, cx))),
                    )
                    .child(
                        Button::new("abort")
                            .small()
                            .label(tr("button.cancel"))
                            .on_click(cx.listener(|this, _, _, cx| this.abort(cx))),
                    ),
            )
    }
}

/// A tab which is closed takes its job with it.
impl Drop for DumpView {
    fn drop(&mut self) {
        self.cancel();
    }
}

impl Render for DumpView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let running = self.running();
        let title = match self.kind {
            Kind::Backup => tr("tasks.backup"),
            Kind::Restore => tr("tasks.restore"),
        };
        let asked = self.asked.clone();
        v_flex()
            .size_full()
            .p_2()
            .gap_2()
            .child(format!("{title}: {} · {}", self.database, self.server))
            .child(
                h_flex()
                    .gap_2()
                    .child(div().w(px(520.)).child(Input::new(&self.file).small()))
                    .child(
                        Button::new("browse")
                            .small()
                            .label(tr("tasks.browse"))
                            .on_click(cx.listener(|this, _, window, cx| this.browse(window, cx))),
                    ),
            )
            .child(self.options(cx))
            .child(div().w(px(520.)).child(Input::new(&self.programs).small()))
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("start")
                            .small()
                            .primary()
                            .disabled(running)
                            .label(tr("tasks.start"))
                            .on_click(cx.listener(|this, _, window, cx| this.start(window, cx))),
                    )
                    .child(
                        Button::new("cancel")
                            .small()
                            .disabled(!running)
                            .label(tr("tasks.cancel"))
                            .on_click(cx.listener(|this, _, _, _| this.cancel())),
                    ),
            )
            .when(self.saver.is_some(), |view| {
                view.child(
                    h_flex()
                        .gap_2()
                        .child(div().w(px(220.)).child(Input::new(&self.task).small()))
                        .child(
                            Button::new("save-task")
                                .small()
                                .label(tr("tasks.save"))
                                .on_click(cx.listener(|this, _, _, cx| this.save(cx))),
                        ),
                )
            })
            .when_some(asked, |view, job| view.child(self.question(&job, cx)))
            .when_some(self.message.clone(), |view, message| {
                view.child(div().child(message))
            })
            .child(
                v_flex()
                    .id("tool-lines")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .font_family(cx.theme().mono_font_family.clone())
                    // the newest first, so that it is seen without scrolling
                    .children(self.lines.iter().rev().cloned()),
            )
    }
}

pub struct DumpPanel {
    view: Option<Entity<DumpView>>,
    focus: FocusHandle,
}

impl DumpPanel {
    pub fn new(view: Entity<DumpView>, cx: &mut Context<Self>) -> Self {
        Self {
            view: Some(view),
            focus: cx.focus_handle(),
        }
    }

    pub fn view(&self) -> Option<&Entity<DumpView>> {
        self.view.as_ref()
    }
}

impl BasePanel for DumpPanel {
    fn panel_name(&self) -> &'static str {
        PANEL
    }
}

impl Panel for DumpPanel {
    fn title(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        match &self.view {
            Some(view) => {
                let view = view.read(cx);
                let what = match view.kind() {
                    Kind::Backup => tr("tasks.backup"),
                    Kind::Restore => tr("tasks.restore"),
                };
                format!("{what}: {}", view.database())
            }
            None => tr("tasks.title"),
        }
    }
}

impl EventEmitter<PanelEvent> for DumpPanel {}

impl Focusable for DumpPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for DumpPanel {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let panel = div().track_focus(&self.focus).size_full();
        match &self.view {
            Some(view) => panel.child(view.clone()),
            None => panel.p_2().child(tr("objects.disconnected")),
        }
    }
}
