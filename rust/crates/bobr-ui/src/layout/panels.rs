//! The panels of the dock: the log and the script editors. The trees are those of [`crate::navigator`].
//!
//! A panel is a [`gpui_kit::component::dock::Panel`] with a name which never changes, because it
//! is written into the layout file, and a builder registered in [`register`].

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use bobr_providers::pg;
use bobr_sql::format::External;
use bobr_workspace::{Buffer, Stamp, write_atomic};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dock::{
    BasePanel, Panel, PanelEvent, PanelInfo, PanelState, panel_handle, register_panel,
};
use gpui_kit::component::input::{EditorState, InputEvent, Position};
use gpui_kit::component::resizable::{ResizableState, h_resizable, resizable_panel, v_resizable};
use gpui_kit::component::tab::{Tab, TabBar};
use gpui_kit::component::{Icon, IconName, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    App, Context, Entity, EntityId, EventEmitter, FocusHandle, Focusable, Global, MouseButton,
    Pixels, Subscription, Task, WeakEntity, Window, div, px,
};
use serde_json::{Value, json};

use super::data::Data;
use super::terminal::{TERMINAL, TerminalPanel};
use crate::components::icon;
use crate::connection::{self, Active, ConnectionEvent, metadata};
use crate::editor::view::{Formatting, SqlEditor, SqlEditorEvent};
use crate::i18n::tr;
use crate::objects::ObjectRef;
use crate::results::ResultsView;
use crate::settings::model::{
    COMPLETION_WORDS, FORMAT_BLANK_LINES, FORMAT_COMMAND, FORMAT_FILE, FORMAT_TIMEOUT, FORMATTER,
    Scope, Values,
};

pub const NAVIGATOR: &str = "navigator";
pub const PROJECTS: &str = "projects";
pub const SCRIPTS: &str = "scripts";
pub const LOG: &str = "log";
/// How high one result is when all are in one tab.
const STACKED_HEIGHT: f32 = 240.;
/// How high the results of a script open.
const RESULTS_HEIGHT: Pixels = px(280.);
const RESULTS_WIDTH: Pixels = px(480.);
const LOOKUP: Duration = Duration::from_secs(30);
pub const EDITOR: &str = "editor";

/// The settings of the formatter.
fn formatting(values: &Values) -> Formatting {
    let get = |key| values.effective(&Scope::Global, key);
    let formatter = get(FORMATTER);
    Formatting {
        compact: formatter == "compact",
        delimiter_on_blank_lines: get(FORMAT_BLANK_LINES) == true,
        external: (formatter == "external").then(|| External {
            command: get(FORMAT_COMMAND).as_str().unwrap_or_default().to_owned(),
            use_file: get(FORMAT_FILE) == true,
            timeout: Duration::from_millis(get(FORMAT_TIMEOUT).as_u64().unwrap_or_default()),
        }),
    }
}

/// What the panels share.
pub(crate) struct Shared {
    pub data: Rc<Data>,
    /// Every editor which is in the dock.
    pub editors: Vec<WeakEntity<EditorPanel>>,
    /// The editor which the commands act on.
    pub active: Option<WeakEntity<EditorPanel>>,
    /// The messages of this run, newest last.
    pub log: Vec<String>,
}

impl Global for Shared {}

/// What the panels ask of the window.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Request {
    Open(Source),
    Close(WeakEntity<EditorPanel>),
    /// Open the connection of a profile.
    Connect {
        project: String,
        id: String,
    },
    /// Close the open connection of a profile.
    Disconnect {
        project: String,
        id: String,
    },
    /// The properties of an object of the database which is connected.
    Object(ObjectRef),
    /// Export the rows of a table, or import rows into it.
    Transfer {
        object: ObjectRef,
        into: bool,
    },
    /// Back up or restore a database of an open connection: its own without a name.
    Tool {
        project: String,
        id: String,
        database: Option<String>,
        restore: bool,
        /// The file the dialog starts with.
        file: Option<std::path::PathBuf>,
    },
    /// The dashboards of the server of an open connection.
    Dashboard {
        project: String,
        id: String,
    },
    /// The maintenance tools for objects of an open connection.
    Tools {
        project: String,
        id: String,
        objects: Vec<ObjectRef>,
    },
    /// The saved tasks; a new one is made for this connection.
    Tasks {
        project: String,
        id: String,
    },
    /// The debugger of a function.
    Debug(ObjectRef),
    /// The sessions and locks of the server of an open connection.
    Sessions {
        project: String,
        id: String,
    },
    /// An ER diagram of a schema, or of the named tables of it.
    Diagram {
        database: Option<String>,
        schema: String,
        tables: Option<Vec<String>>,
    },
    /// The list of the diagrams of the user's own; a new one starts with `chosen`.
    Diagrams {
        database: Option<String>,
        chosen: Vec<(String, String)>,
    },
    /// A diagram of the user's own.
    OwnDiagram {
        database: Option<String>,
        name: String,
        file: std::path::PathBuf,
    },
    /// A new SQL editor of the open connection with this text.
    Sql(String),
    /// The same for the open connection with this name, and the statement is run.
    RunSql {
        connection: String,
        sql: String,
    },
    /// "Generate SQL" for objects of one database.
    Generate(crate::generate::Generate, Vec<ObjectRef>),
    /// Compare objects of the navigator by their properties.
    Compare(std::sync::Arc<Vec<crate::objects::compare::Target>>),
}

type Handler = Rc<dyn Fn(Request, &mut Window, &mut App)>;

/// The window sets this; panels call it.
pub(crate) struct Requests(pub Handler);

impl Global for Requests {}

pub(crate) fn request(request: Request, window: &mut Window, cx: &mut App) {
    if let Some(requests) = cx.try_global::<Requests>() {
        requests.0.clone()(request, window, cx);
    }
}

pub(crate) fn register(cx: &mut App) {
    for name in [NAVIGATOR, PROJECTS, SCRIPTS] {
        register_panel(cx, name, move |_, window, cx| {
            crate::navigator::panel(name, window, cx)
        });
    }
    register_panel(cx, LOG, |_, _, cx| {
        panel_handle(cx.new(|cx| ToolPanel::new(LOG, cx)))
    });
    register_panel(cx, TERMINAL, |_, _, cx| {
        panel_handle(cx.new(TerminalPanel::new))
    });
    register_panel(cx, EDITOR, |context, window, cx| {
        let info = match context.info() {
            PanelInfo::Panel(value) => value.clone(),
            _ => Value::Null,
        };
        panel_handle(cx.new(|cx| EditorPanel::restore(&info, window, cx)))
    });
}

/// The log of this run.
pub struct ToolPanel {
    name: &'static str,
    focus: FocusHandle,
}

impl ToolPanel {
    pub(crate) fn new(name: &'static str, cx: &mut Context<Self>) -> Self {
        Self {
            name,
            focus: cx.focus_handle(),
        }
    }
}

impl BasePanel for ToolPanel {
    fn panel_name(&self) -> &'static str {
        self.name
    }

    fn closable(&self, _: &App) -> bool {
        false
    }
}

impl Panel for ToolPanel {
    fn title(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        tr("panel.log")
    }
}

impl EventEmitter<PanelEvent> for ToolPanel {}

impl Focusable for ToolPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for ToolPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let lines = cx
            .try_global::<Shared>()
            .map(|shared| shared.log.clone())
            .unwrap_or_default();
        v_flex()
            .id(self.name)
            .track_focus(&self.focus)
            .size_full()
            .overflow_y_scroll()
            .children(lines.into_iter().map(|line| div().pl_2().child(line)))
    }
}

/// Where the text of an editor comes from and goes to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    /// A script of a project of the workspace.
    Script { project: String, path: String },
    /// A file outside the workspace, by its absolute path.
    File(PathBuf),
    /// A script which was never saved, by its number.
    New(usize),
}

impl Source {
    /// The name on the tab.
    pub fn name(&self) -> String {
        let file = |path: &Path| {
            path.file_name()
                .map_or_else(String::new, |name| name.to_string_lossy().into_owned())
        };
        match self {
            Source::Script { path, .. } => file(Path::new(path)),
            Source::File(path) => file(path),
            Source::New(n) => format!("{} {n}", tr("editor.new")),
        }
    }

    /// What tells two tabs of the same name apart.
    pub fn location(&self) -> String {
        match self {
            Source::Script { project, path } => format!("{project}/{path}"),
            Source::File(path) => path.display().to_string(),
            Source::New(_) => self.name(),
        }
    }
}

/// The text of a source as it is stored now, with its stamp for a script.
fn read(data: &Data, source: &Source) -> Result<(String, Option<Stamp>), String> {
    let text = |bytes: Vec<u8>| String::from_utf8(bytes).map_err(|_| tr("error.not_utf8"));
    match source {
        Source::Script { project, path } => {
            let (content, stamp) = data
                .store
                .read_script(project, path)
                .map_err(|error| error.to_string())?;
            Ok((text(content)?, Some(stamp)))
        }
        Source::File(path) => {
            let content = fs::read(path).map_err(|error| format!("{}: {error}", path.display()))?;
            Ok((text(content)?, None))
        }
        Source::New(_) => Ok((String::new(), None)),
    }
}

/// Why a save did not happen.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum SaveError {
    /// The file is not what the editor read. The user decides.
    Changed,
    Failed(String),
}

/// A script editor: a [`SqlEditor`] with the file and the recovery buffer of its tab.
pub struct EditorPanel {
    pub(crate) source: Source,
    /// The connection the user chose for this tab, over that of the script.
    pub(super) chosen: Option<String>,
    /// The text of the SQL terminal of the tab, when it is on.
    pub(super) terminal: Option<String>,
    /// The tabs of results under the script.
    pub(super) results: Vec<Entity<ResultsView>>,
    /// The shown one.
    selected: usize,
    results_hidden: bool,
    /// The results are beside the script instead of below it.
    results_side: bool,
    /// The results hide the script.
    results_maximized: bool,
    /// All results are under each other instead of in tabs of their own.
    results_stacked: bool,
    /// Results which the next run leaves as they are.
    pinned_results: HashSet<EntityId>,
    split: Entity<ResizableState>,
    /// The name of the recovery buffer.
    pub(crate) buffer: String,
    /// The text of the file when it was read or saved last.
    saved: String,
    base: Option<Stamp>,
    editor: Entity<SqlEditor>,
    /// Of the connection whose proposals the editor has.
    generation: Option<u64>,
    /// The text field of `editor`.
    pub(crate) state: Entity<EditorState>,
    pub(crate) dirty: bool,
    pub(crate) pinned: bool,
    autosave: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl EditorPanel {
    pub fn source(&self) -> &Source {
        &self.source
    }

    pub(crate) fn sql_editor(&self) -> Entity<SqlEditor> {
        self.editor.clone()
    }

    /// The connection which was chosen for the script, over the one of its file.
    pub fn chosen_connection(&self) -> Option<&str> {
        self.chosen.as_deref()
    }

    /// The file of the script outside the workspace was renamed.
    pub(crate) fn file_moved(&mut self, to: PathBuf, cx: &mut Context<Self>) {
        self.source = Source::File(to);
        self.flush(cx);
        cx.emit(PanelEvent::LayoutChanged);
        cx.notify();
    }

    /// The place of the caret in the text, in bytes.
    pub fn cursor(&self, cx: &App) -> usize {
        self.state.read(cx).cursor()
    }

    pub fn text(&self, cx: &App) -> String {
        self.state.read(cx).value().to_string()
    }

    /// Whether the text differs from the file.
    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    pub(crate) fn new(source: Source, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::restore_with(source, Data::buffer_id(), window, cx)
    }

    /// An editor as the layout file describes it, with its unsaved text if it had any.
    pub(crate) fn restore(info: &Value, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let text = |key: &str| info[key].as_str().unwrap_or_default().to_owned();
        let source = match info["source"].as_str() {
            Some("script") => Source::Script {
                project: text("project"),
                path: text("path"),
            },
            Some("file") => Source::File(PathBuf::from(text("path"))),
            _ => Source::New(info["number"].as_u64().unwrap_or(1) as usize),
        };
        let buffer = info["buffer"]
            .as_str()
            .map_or_else(Data::buffer_id, str::to_owned);
        let mut this = Self::restore_with(source, buffer, window, cx);
        this.pinned = info["pinned"].as_bool().unwrap_or(false);
        this.chosen = info["connection"].as_str().map(str::to_owned);
        this.results_side = info["resultsSide"].as_bool().unwrap_or(false);
        let position = Position::new(
            info["line"].as_u64().unwrap_or(0) as u32,
            info["column"].as_u64().unwrap_or(0) as u32,
        );
        this.state.update(cx, |state, cx| {
            state.set_cursor_position(position, window, cx)
        });
        this
    }

    fn restore_with(
        source: Source,
        buffer: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let data = cx.global::<Shared>().data.clone();
        let (saved, mut base) = read(&data, &source).unwrap_or_else(|error| {
            cx.global_mut::<Shared>().log.push(error);
            (String::new(), None)
        });
        let unsaved = data
            .store
            .recovered()
            .ok()
            .and_then(|(buffers, _)| buffers.into_iter().find(|b| b.id == buffer));
        let text = match &unsaved {
            Some(unsaved) => {
                // The base of the buffer, so a change made meanwhile is noticed when saving
                base = unsaved.base;
                unsaved.text.clone()
            }
            None => saved.clone(),
        };
        let dirty = text != saved;
        let editor = cx.new(|cx| {
            let mut editor = SqlEditor::new(window, cx);
            editor.set_text(text, window, cx);
            editor.set_language(metadata::offline(), cx);
            editor.set_formatting(|cx| formatting(&cx.global::<Shared>().data.values()));
            editor.set_word_proposals(|cx| {
                let values = cx.global::<Shared>().data.values();
                values.effective(&Scope::Global, COMPLETION_WORDS) == true
            });
            editor
        });
        let state = editor.read(cx).state().clone();
        let connections = connection::global(cx);
        let focus = state.focus_handle(cx);
        let subscriptions = vec![
            cx.subscribe_in(&state, window, |this, _, event, _, cx| {
                if matches!(event, InputEvent::Change) {
                    this.changed(cx);
                }
            }),
            cx.subscribe(&connections, |this, _, _: &ConnectionEvent, cx| {
                this.connected(cx)
            }),
            cx.subscribe_in(&editor, window, |this, _, event, window, cx| match event {
                SqlEditorEvent::FormatRefused(refused) => {
                    let message = refused.message.clone();
                    cx.global_mut::<Shared>().log.push(message);
                }
                SqlEditorEvent::OpenObject(name) => this.go_to(name.clone(), window, cx),
                _ => {}
            }),
            cx.on_focus_in(&focus, window, |_, _, cx| {
                let this = cx.weak_entity();
                cx.update_global::<Shared, _>(|shared, _| shared.active = Some(this));
                cx.notify();
            }),
            // The connection of the tab with the focus is the active one
            cx.on_focus_in(&focus, window, |this, _, cx| this.follow(cx)),
        ];
        let this = cx.weak_entity();
        cx.global_mut::<Shared>().editors.push(this);
        // a tab opened while connected
        cx.defer_in(window, |this, _, cx| this.connected(cx));
        Self {
            source,
            buffer,
            saved,
            base,
            editor,
            generation: None,
            chosen: None,
            terminal: None,
            results: Vec::new(),
            selected: 0,
            results_hidden: false,
            results_side: false,
            results_maximized: false,
            results_stacked: false,
            pinned_results: HashSet::new(),
            split: cx.new(|_| ResizableState::default()),
            state,
            dirty,
            pinned: false,
            autosave: None,
            _subscriptions: subscriptions,
        }
    }

    /// See [`SqlEditor::metadata_changed`].
    pub(super) fn metadata_changed(&mut self, cx: &mut Context<Self>) {
        self.editor
            .update(cx, |editor, cx| editor.metadata_changed(cx));
    }

    pub(super) fn add_result(&mut self, view: Entity<ResultsView>, cx: &mut Context<Self>) {
        self.results.push(view);
        self.selected = self.results.len() - 1;
        self.results_hidden = false;
        cx.notify();
    }

    /// The result at `place` among those which a run may write to.
    pub(super) fn free_result(&self, place: usize) -> Option<Entity<ResultsView>> {
        let mut free = self
            .results
            .iter()
            .filter(|view| !self.pinned_results.contains(&view.entity_id()));
        free.nth(place).cloned()
    }

    /// Closes the results after the first `kept` which are not pinned.
    pub(super) fn close_results_from(&mut self, kept: usize, cx: &mut Context<Self>) {
        let mut free = 0;
        let pinned = &self.pinned_results;
        self.results.retain(|view| {
            let pinned = pinned.contains(&view.entity_id());
            free += usize::from(!pinned);
            pinned || free <= kept
        });
        for (place, view) in self.results.iter().enumerate() {
            view.update(cx, |view, _| view.number = place);
        }
        self.selected = self.selected.min(self.results.len().saturating_sub(1));
        self.results_hidden = false;
        cx.notify();
    }

    fn close_result(&mut self, index: usize, cx: &mut Context<Self>) {
        if index >= self.results.len() {
            return;
        }
        self.results.remove(index);
        for (place, view) in self.results.iter().enumerate() {
            view.update(cx, |view, _| view.number = place);
        }
        self.selected = self.selected.min(self.results.len().saturating_sub(1));
        cx.notify();
    }

    pub(super) fn toggle_results(&mut self, cx: &mut Context<Self>) {
        self.results_hidden = !self.results_hidden;
        cx.notify();
    }

    pub(super) fn maximize_results(&mut self, cx: &mut Context<Self>) {
        self.results_maximized = !self.results_maximized;
        self.results_hidden = false;
        cx.notify();
    }

    pub(super) fn stack_results(&mut self, cx: &mut Context<Self>) {
        self.results_stacked = !self.results_stacked;
        self.results_hidden = false;
        cx.notify();
    }

    pub(super) fn pin_result(&mut self, cx: &mut Context<Self>) {
        if let Some(view) = self.results.get(self.selected)
            && !self.pinned_results.remove(&view.entity_id())
        {
            self.pinned_results.insert(view.entity_id());
        }
        cx.notify();
    }

    /// Whether the shown result is pinned.
    pub fn result_pinned(&self) -> bool {
        let shown = self.results.get(self.selected);
        shown.is_some_and(|view| self.pinned_results.contains(&view.entity_id()))
    }

    /// Puts the results beside the script, or back below it.
    pub(super) fn turn_results(&mut self, cx: &mut Context<Self>) {
        self.results_side = !self.results_side;
        self.results_hidden = false;
        self.split = cx.new(|_| ResizableState::default());
        cx.notify();
    }

    /// Moves the keyboard from the script to its result, or back.
    pub(super) fn switch_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let shown = self
            .results
            .get(self.selected)
            .filter(|_| !self.results_hidden)
            .map(|view| view.focus_handle(cx));
        match shown {
            Some(result) if !result.contains_focused(window, cx) => result.focus(window, cx),
            _ => self.state.focus_handle(cx).focus(window, cx),
        }
    }

    /// Whether a result of the script has changes which were not written.
    pub(super) fn unsaved_results(&self, cx: &App) -> bool {
        self.results.iter().any(|view| dirty(view, cx))
    }

    /// The text of the SQL terminal of the tab, when it is on.
    pub fn terminal_text(&self) -> Option<&str> {
        self.terminal.as_deref()
    }

    /// The open connection of this tab; the active one for a tab without its own.
    fn own(&self, cx: &App) -> Option<Arc<Active>> {
        let linked = || match &self.source {
            Source::Script { project, path } => {
                cx.global::<Shared>().data.connection_of(project, path)
            }
            _ => None,
        };
        let project = match &self.source {
            Source::Script { project, .. } => Some(project.as_str()),
            _ => None,
        };
        let connections = connection::existing(cx)?;
        let connections = connections.read(cx);
        match self.chosen.clone().or_else(linked) {
            Some(name) => connections.named(project, &name),
            None => connections.active(),
        }
    }

    /// Makes the connection of this tab the active one, if it is open.
    pub(super) fn follow(&mut self, cx: &mut Context<Self>) {
        if let Some(own) = self.own(cx) {
            connection::global(cx).update(cx, |all, cx| all.select(own.generation, cx));
        }
        self.connected(cx);
    }

    /// Takes the proposals of the connection of the tab, or drops them without one.
    fn connected(&mut self, cx: &mut Context<Self>) {
        let editor = self.editor.clone();
        let active = self.own(cx);
        let generation = active.as_ref().map(|active| active.generation);
        if std::mem::replace(&mut self.generation, generation) == generation {
            return;
        }
        let Some(active) = active else {
            editor.update(cx, |editor, cx| {
                editor.set_language(metadata::offline(), cx)
            });
            return;
        };
        let asked = active.clone();
        let schema = cx.background_spawn(async move { metadata::current_schema(&asked) });
        cx.spawn(async move |this, cx| {
            let schema = schema.await;
            cx.update(|cx| {
                // another connection may have taken its place meanwhile
                let current = this.upgrade().and_then(|this| this.read(cx).generation);
                if current == Some(active.generation) {
                    let language = metadata::language(active, schema, cx);
                    editor.update(cx, |editor, cx| editor.set_language(language, cx));
                }
            });
        })
        .detach();
    }

    /// Shows the window of the object which the script names at the cursor.
    fn go_to(&mut self, name: Vec<String>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(active) = self
            .own(cx)
            .filter(|active| active.driver.provider == pg::ID)
        else {
            return;
        };
        let written = name.join(".");
        let found = cx.background_spawn(async move {
            pg::find_object(&active.worker, active.session, &name, LOOKUP)
        });
        cx.spawn_in(window, async move |_, cx| {
            let found = found.await;
            _ = cx.update(|window, cx| {
                let message = match found {
                    Ok(Some((kind, schema, name))) => {
                        let object = ObjectRef::new(kind, schema, name);
                        return request(Request::Object(object), window, cx);
                    }
                    Ok(None) => format!("{}: {written}", tr("console.no_object")),
                    Err(error) => error.to_string(),
                };
                cx.global_mut::<Shared>().log.push(message);
            });
        })
        .detach();
    }

    fn changed(&mut self, cx: &mut Context<Self>) {
        self.dirty = self.state.read(cx).value().as_ref() != self.saved;
        // Kept after a second without typing; `flush` does it at once
        self.autosave = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(1)).await;
            _ = this.update(cx, |this, cx| this.flush(cx));
        }));
        cx.notify();
    }

    /// Follows a rename or a move of its script or of a folder above it.
    pub(crate) fn moved(&mut self, project: &str, from: &str, to: &str, cx: &mut Context<Self>) {
        let Source::Script { project: own, path } = &mut self.source else {
            return;
        };
        if own != project {
            return;
        }
        let Some(new) = crate::navigator::model::moved_path(path, from, to) else {
            return;
        };
        *path = new;
        self.flush(cx);
        cx.emit(PanelEvent::LayoutChanged);
        cx.notify();
    }

    /// Writes the recovery buffer, or removes it when there is nothing to recover.
    pub(crate) fn flush(&mut self, cx: &mut Context<Self>) {
        let data = cx.global::<Shared>().data.clone();
        let result = if self.dirty {
            let (project, path) = match &self.source {
                Source::Script { project, path } => (project.clone(), path.clone()),
                Source::File(path) => (String::new(), path.display().to_string()),
                Source::New(_) => (String::new(), String::new()),
            };
            data.store.autosave(&Buffer {
                id: self.buffer.clone(),
                project,
                path,
                text: self.state.read(cx).value().to_string(),
                base: self.base,
            })
        } else {
            data.store.discard(&self.buffer)
        };
        if let Err(error) = result {
            cx.global_mut::<Shared>().log.push(error.to_string());
        }
    }

    /// Forgets the unsaved text, which the user gave up.
    pub(crate) fn discard(&mut self, cx: &mut Context<Self>) {
        self.autosave = None;
        self.dirty = false;
        self.flush(cx);
    }

    /// Writes the text to its file. `overwrite` replaces a file which changed outside.
    pub(crate) fn save(
        &mut self,
        overwrite: bool,
        cx: &mut Context<Self>,
    ) -> Result<(), SaveError> {
        let data = cx.global::<Shared>().data.clone();
        let text = self.state.read(cx).value().to_string();
        let failed = |error: bobr_workspace::Error| match error {
            bobr_workspace::Error::Conflict(_)
            | bobr_workspace::Error::Exists(_)
            | bobr_workspace::Error::Missing(_) => SaveError::Changed,
            other => SaveError::Failed(other.to_string()),
        };
        match self.source.clone() {
            Source::Script { project, path } => {
                let expected = if overwrite {
                    data.store.stamp(&project, &path).ok()
                } else {
                    self.base
                };
                self.base = Some(
                    data.store
                        .save_script(&project, &path, text.as_bytes(), expected)
                        .map_err(failed)?,
                );
            }
            Source::File(path) => {
                // A link stays a link: its target is what gets replaced
                let target = fs::canonicalize(&path).unwrap_or(path);
                if !overwrite && fs::read(&target).ok().as_deref() != Some(self.saved.as_bytes()) {
                    return Err(SaveError::Changed);
                }
                let permissions = fs::metadata(&target).ok().map(|m| m.permissions());
                write_atomic(&target, text.as_bytes()).map_err(failed)?;
                if let Some(permissions) = permissions {
                    _ = fs::set_permissions(&target, permissions);
                }
            }
            Source::New(_) => {
                let project = data
                    .default_project()
                    .unwrap_or_else(|| super::data::DEFAULT_PROJECT.to_owned());
                let path = data.new_script_path(&project);
                self.base = Some(
                    data.store
                        .save_script(&project, &path, text.as_bytes(), None)
                        .map_err(failed)?,
                );
                self.source = Source::Script { project, path };
            }
        }
        self.saved = text;
        self.dirty = false;
        self.autosave = None;
        self.flush(cx);
        cx.emit(PanelEvent::LayoutChanged);
        cx.notify();
        Ok(())
    }
}

impl BasePanel for EditorPanel {
    fn panel_name(&self) -> &'static str {
        EDITOR
    }

    /// Never closed by the dock itself, only by the window, which asks about unsaved text first.
    fn closable(&self, _: &App) -> bool {
        false
    }

    fn set_active(&mut self, active: bool, window: &mut Window, cx: &mut Context<Self>) {
        if active {
            let this = cx.weak_entity();
            cx.update_global::<Shared, _>(|shared, _| shared.active = Some(this));
            self.state.focus_handle(cx).focus(window, cx);
            self.follow(cx);
        }
    }

    fn on_removed(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        let this = cx.weak_entity();
        cx.update_global::<Shared, _>(|shared, _| {
            shared.editors.retain(|editor| *editor != this);
            if shared.active.as_ref() == Some(&this) {
                shared.active = None;
            }
        });
    }

    fn dump(&self, cx: &App) -> PanelState {
        let position = self.state.read(cx).cursor_position();
        let mut info = match &self.source {
            Source::Script { project, path } => {
                json!({"source": "script", "project": project, "path": path})
            }
            Source::File(path) => json!({"source": "file", "path": path.to_string_lossy()}),
            Source::New(number) => json!({"source": "new", "number": number}),
        };
        info["buffer"] = self.buffer.clone().into();
        info["pinned"] = self.pinned.into();
        info["connection"] = self.chosen.clone().into();
        info["resultsSide"] = self.results_side.into();
        info["line"] = position.line.into();
        info["column"] = position.character.into();
        let mut state = PanelState::new(EDITOR);
        state.info = PanelInfo::panel(info);
        state
    }
}

impl Panel for EditorPanel {
    fn title(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let this = cx.weak_entity();
        let close = move |window: &mut Window, cx: &mut App| {
            request(Request::Close(this.clone()), window, cx)
        };
        let middle = close.clone();
        h_flex()
            .gap_1()
            .child(icon("script"))
            .child(format!(
                "{}{}",
                if self.dirty { "*" } else { "" },
                self.source.name()
            ))
            .when(self.pinned, |row| {
                row.child(Icon::new(IconName::Star).xsmall())
            })
            .when(!self.pinned, |row| {
                row.child(
                    Button::new("close")
                        .icon(IconName::Close)
                        .ghost()
                        .xsmall()
                        .accessibility_label(tr("command.close_tab"))
                        .on_click(move |_, window, cx| {
                            cx.stop_propagation();
                            close(window, cx);
                        }),
                )
            })
            .on_mouse_down(MouseButton::Middle, move |_, window, cx| middle(window, cx))
    }
}

impl EventEmitter<PanelEvent> for EditorPanel {}

impl Focusable for EditorPanel {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.state.focus_handle(cx)
    }
}

impl Render for EditorPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let editor = div().size_full().child(self.editor.clone());
        let Some(shown) = self
            .results
            .get(self.selected)
            .filter(|_| !self.results_hidden)
        else {
            return editor.into_any_element();
        };
        let tabs = self.results.iter().enumerate().map(|(index, view)| {
            let number = match index {
                0 => tr("results.title"),
                n => format!("{} {}", tr("results.title"), n + 1),
            };
            let number = match self.pinned_results.contains(&view.entity_id()) {
                true => format!("{number} · {}", tr("results.pinned")),
                false => number,
            };
            // The first one stays, and changes which were not written keep their tab
            let closable = index > 0 && !dirty(view, cx);
            let close = Button::new(("close-result", index))
                .icon(IconName::Close)
                .ghost()
                .xsmall()
                .accessibility_label(tr("command.close_tab"))
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.close_result(index, cx);
                }));
            Tab::new()
                .label(number)
                .when(closable, |tab| tab.suffix(close))
        });
        let side = self.results_side;
        let turn = Button::new("turn-results")
            .icon(match side {
                true => IconName::PanelBottom,
                false => IconName::PanelRight,
            })
            .ghost()
            .xsmall()
            .accessibility_label(tr("command.results_side"))
            .tooltip(tr("command.results_side"))
            .on_click(cx.listener(|this, _, _, cx| this.turn_results(cx)));
        let tabs = TabBar::new("results")
            .selected_index(self.selected)
            .suffix(turn)
            .children(tabs.collect::<Vec<_>>())
            .on_click(cx.listener(|this, index: &usize, _, cx| {
                this.selected = *index;
                cx.notify();
            }));
        // the tab bar gives way to the results themselves
        let body = match self.results_stacked && self.results.len() > 1 {
            true => v_flex()
                .id("stacked-results")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .children(
                    self.results
                        .iter()
                        .map(|view| div().h(px(STACKED_HEIGHT)).flex_none().child(view.clone())),
                )
                .into_any_element(),
            false => div()
                .flex_1()
                .min_h_0()
                .child(shown.clone())
                .into_any_element(),
        };
        let results = v_flex().size_full().child(tabs).child(body);
        if self.results_maximized {
            return results.into_any_element();
        }
        let split = match side {
            true => h_resizable(("script-side", cx.entity_id())),
            false => v_resizable(("script", cx.entity_id())),
        };
        split
            .with_state(&self.split)
            .child(resizable_panel().child(editor))
            .child(
                resizable_panel()
                    .size(if side { RESULTS_WIDTH } else { RESULTS_HEIGHT })
                    .child(results),
            )
            .into_any_element()
    }
}

/// Whether the result has changes which were not written.
fn dirty(view: &Entity<ResultsView>, cx: &App) -> bool {
    view.read(cx).grid().is_some_and(|grid| {
        let delegate = grid.read(cx).state.read(cx).delegate();
        delegate.grid.table.is_dirty()
    })
}
