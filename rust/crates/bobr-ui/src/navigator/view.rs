//! One panel per view. All panels share the [`Hub`]: the answers of the databases and the
//! favorites. What is open and selected belongs to the panel.

use std::collections::BTreeSet;
use std::ops::Range;
use std::sync::Arc;
use std::time::Duration;

use bobr_catalog::{Answer, ObjectKind, Segment};
use bobr_core::{Error, ErrorCode};
use bobr_providers::pg;
use bobr_workspace::write_atomic;
use futures_channel::oneshot;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dock::{BasePanel, BasePanelView, Panel, PanelEvent, panel_handle};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenu};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{
    ActiveTheme as _, Icon, IconName, Selectable as _, Sizable as _, WindowExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, ClickEvent, Context, Entity, EventEmitter, FocusHandle, Focusable, Global,
    MouseButton, ScrollStrategy, SharedString, Subscription, UniformListScrollHandle, WeakEntity,
    Window, div, px, uniform_list,
};
use serde_json::Value;

use super::backend::{ActiveBackend, Backend};
use super::find::{Scope, Source as SearchSource};
use super::model::{
    Catalogs, DoubleClick, FILE_FOLDERS, Filtered, List, Node, Note, Row, Snapshot, Tree, View,
    moved_node,
};
use super::{
    AdvancedView, BackupDatabase, BindConnection, CONTEXT, ClearFilter, CollapseRow,
    CompareObjects, ConstraintFromColumns, CopyName, CopyQualifiedName, DebugFunction, DeleteRows,
    DisconnectRow, EditConnection, ExpandAll, ExpandRow, ExportRows, FilterAll, FilterConnections,
    FilterContainers, FilterNames, FilterObjects, GenerateCall, GenerateCheck, GenerateDdl,
    GenerateDelete, GenerateInnerJoin, GenerateInsert, GenerateJoin, GenerateMerge, GenerateSelect,
    GenerateUpdate, HideSelected, ImportRows, IndexFromColumns, LinkFile, LinkFolder, LoadFiles,
    MoveRow, NewFile, NewFolder, NewObject, NewProject, OpenProperties, OpenRow, PasteRows,
    RefreshRow, RenameRow, RestoreDatabase, RevealFile, RunNative, SaveFileAs, SearchData,
    SearchDatabase, SearchObjects, SelectDown, SelectUp, SetActiveProject, ShowDashboard,
    ShowDiagram, ShowDiagrams, ShowSelected, ShowSessions, ShowTasks, ShowTools, SimpleView,
    ToggleConnected, ToggleFavorite, ToggleFilter,
};
use crate::components::icon;
use crate::connection::{self, Active, ConnectionEvent};
use crate::editor::view::MetadataRefreshed;
use crate::generate::Generate;
use crate::i18n::tr;
use crate::layout::commands::NewConnection;
use crate::layout::panels::{self, Request, Shared, Source};
use crate::objects::pg::PgSource;
use crate::objects::{ObjectRef, compare, create};

mod commands;
mod files;
mod manage;

const FAVORITES: &str = "favorites.json";

const TIMEOUT: Duration = Duration::from_secs(60);

/// The object with a properties window, if the path leads to one.
fn object_of(path: &[Segment]) -> Option<ObjectRef> {
    use ObjectKind::*;
    let (database, inside) = match pg::within(path) {
        // the database itself
        (Some(_), []) => (None, path),
        found => found,
    };
    let (schema, object) = match inside {
        [object]
            if matches!(
                object.kind,
                Schema
                    | Database
                    | Role
                    | Tablespace
                    | Extension
                    | EventTrigger
                    | Publication
                    | ForeignWrapper
                    | Subscription
            ) =>
        {
            ("", object)
        }
        [wrapper, server] if server.kind == ForeignServer => (&*wrapper.name, server),
        [schema, object]
            if matches!(
                object.kind,
                Table | ForeignTable | View | Procedure | Aggregate | Sequence | DataType
            ) =>
        {
            (&*schema.name, object)
        }
        [schema, relation, child]
            if matches!(relation.kind, Table | ForeignTable | View)
                && matches!(child.kind, Column | Key | Index | Trigger | Rule | Policy) =>
        {
            let found = ObjectRef::new(child.kind, &*schema.name, &*child.name);
            return Some(found.under(relation.clone()).in_database(database));
        }
        _ => return None,
    };
    Some(ObjectRef::new(object.kind, schema, &*object.name).in_database(database))
}

/// Whether opening the node shows its window. What holds other things is expanded instead.
fn opens_window(object: &ObjectRef) -> bool {
    !matches!(
        object.kind,
        ObjectKind::Database | ObjectKind::Schema | ObjectKind::ForeignWrapper
    )
}

/// What all the trees share.
pub(crate) struct Hub {
    pub catalogs: Catalogs,
    backend: Arc<dyn Backend>,
    /// The open connections of the window.
    open: Vec<Arc<Active>>,
    pub favorites: BTreeSet<String>,
    pub panels: Vec<WeakEntity<TreePanel>>,
    /// The rows of the last copy, for a paste.
    copied: Vec<Node>,
}

struct HubHandle(Entity<Hub>);

impl Global for HubHandle {}

/// Replaces how databases are reached. Call before the window is made.
pub fn set_backend(backend: Arc<dyn Backend>, cx: &mut App) {
    let connections = connection::global(cx);
    let hub = cx.new(|cx| {
        cx.subscribe(
            &connections,
            |hub: &mut Hub, connections, _: &ConnectionEvent, cx| {
                let open = connections.read(cx).all().to_vec();
                hub.set_open(open, cx);
            },
        )
        .detach();
        Hub {
            catalogs: Catalogs::default(),
            backend,
            open: Vec::new(),
            favorites: BTreeSet::new(),
            panels: Vec::new(),
            copied: Vec::new(),
        }
    });
    cx.set_global(HubHandle(hub));
}

pub(crate) fn hub(cx: &mut App) -> Entity<Hub> {
    if !cx.has_global::<HubHandle>() {
        set_backend(Arc::new(ActiveBackend), cx);
    }
    cx.global::<HubHandle>().0.clone()
}

impl Hub {
    /// Reads the lists which open nodes need.
    fn load(&mut self, lists: Vec<List>, snapshot: &Snapshot, cx: &mut Context<Self>) {
        let backend = self.backend.clone();
        for list in lists {
            if self.catalogs.listed(&list).is_some()
                || !self.catalogs.connected(&list.project, &list.id)
            {
                continue;
            }
            let provider = snapshot
                .profile(&list.project, &list.id)
                .map(|p| p.provider.clone())
                .unwrap_or_default();
            let (ticket, key) = self.catalogs.start(list.clone());
            let (sender, receiver) = oneshot::channel();
            let from = self
                .open
                .iter()
                .find(|a| a.project == list.project && a.id == list.id);
            backend.load(
                from.cloned(),
                provider,
                key.clone(),
                Box::new(move |answer| _ = sender.send(answer)),
            );
            cx.spawn(async move |hub, cx| {
                let answer = receiver.await.unwrap_or_else(|_| {
                    Answer::Failed(Error::new(ErrorCode::Internal, "The load was abandoned"))
                });
                _ = hub.update(cx, |hub, cx| {
                    hub.catalogs.answer(&list, ticket, &key, answer);
                    cx.notify();
                });
            })
            .detach();
        }
        cx.notify();
    }

    /// The window opened or closed a connection.
    fn set_open(&mut self, open: Vec<Arc<Active>>, cx: &mut Context<Self>) {
        let profiles = open
            .iter()
            .map(|a| ((a.project.clone(), a.id.clone()), a.generation))
            .collect();
        self.open = open;
        let new = self.catalogs.set_open(profiles);
        self.expand(new, cx);
    }

    /// Opens the tree of the profiles which were just connected.
    fn expand(&mut self, profiles: Vec<(String, String)>, cx: &mut Context<Self>) {
        for panel in self.panels.iter().filter_map(WeakEntity::upgrade) {
            for (project, id) in profiles.clone() {
                let panel = panel.clone();
                cx.defer(move |cx| {
                    panel.update(cx, |panel, cx| panel.connected(project, id, cx));
                });
            }
        }
        cx.notify();
    }
}

/// Shows the trees of the profiles as connected, for tests without a database.
pub fn set_connected(profiles: &[(&str, &str)], cx: &mut App) {
    let open = profiles
        .iter()
        .map(|(project, id)| (((*project).to_owned(), (*id).to_owned()), 0))
        .collect();
    hub(cx).update(cx, |hub, cx| {
        let new = hub.catalogs.set_open(open);
        hub.expand(new, cx);
    });
}

/// The panel of one of the three views, by its name in the layout file.
pub fn panel(name: &'static str, window: &mut Window, cx: &mut App) -> Arc<dyn BasePanelView> {
    panel_handle(cx.new(|cx| TreePanel::new(name, window, cx)))
}

pub struct TreePanel {
    name: &'static str,
    view: View,
    pub(crate) tree: Tree,
    hub: Entity<Hub>,
    /// The rows of the last drawing, which the keys move over.
    rows: Vec<Row>,
    snapshot: Snapshot,
    filter: Entity<InputState>,
    scroll: UniformListScrollHandle,
    focus: FocusHandle,
    /// Follow the active editor.
    linked: bool,
    last_linked: Option<Source>,
    _subscriptions: Vec<Subscription>,
    /// A node to scroll to as soon as it has been read.
    wanted: Option<Node>,
}

const EXPANDED: &str = "navigator-expanded.json";

fn data(cx: &App) -> std::rc::Rc<crate::layout::data::Data> {
    cx.global::<Shared>().data.clone()
}

impl TreePanel {
    /// The panel of a view, if the window has one.
    pub fn of(view: View, cx: &mut App) -> Option<Entity<TreePanel>> {
        let hub = hub(cx);
        hub.read(cx)
            .panels
            .iter()
            .rev()
            .filter_map(WeakEntity::upgrade)
            .find(|panel| panel.read(cx).view == view)
    }

    fn new(name: &'static str, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let view = match name {
            panels::NAVIGATOR => View::Connections,
            panels::PROJECTS => View::Projects,
            _ => View::Files,
        };
        let hub = hub(cx);
        let this = cx.weak_entity();
        let stored = data(cx)
            .read_json(FAVORITES)
            .and_then(|v| serde_json::from_value::<Vec<String>>(v).ok());
        hub.update(cx, |hub, _| {
            hub.panels.retain(|panel| panel.upgrade().is_some());
            hub.panels.push(this);
            hub.favorites.extend(stored.into_iter().flatten());
        });
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder(tr("navigator.filter")));
        let subscriptions = vec![
            cx.observe(&hub, |_, _, cx| cx.notify()),
            cx.subscribe(&filter, |this, filter, event, cx| {
                if matches!(event, InputEvent::Change) {
                    this.tree.filter = filter.read(cx).value().to_string();
                    this.save_filter(cx);
                    cx.notify();
                }
            }),
            cx.observe_global_in::<Shared>(window, |this, window, cx| {
                this.follow_editor(cx);
                window.refresh();
                cx.notify();
            }),
        ];
        let mut this = Self {
            name,
            view,
            tree: Tree::default(),
            hub,
            rows: Vec::new(),
            snapshot: Snapshot::default(),
            filter,
            scroll: UniformListScrollHandle::new(),
            focus: cx.focus_handle(),
            linked: false,
            last_linked: None,
            wanted: None,
            _subscriptions: subscriptions,
        };
        // Projects and their script folders start open
        for project in data(cx).projects() {
            this.tree.expanded.insert(Node::Project(project.clone()));
            if view == View::Files {
                this.tree.expanded.insert(Node::Dir {
                    project,
                    path: "Scripts".into(),
                });
            }
        }
        this.update_rows(cx);
        this.restore_filter(window, cx);
        this.restore_expanded(cx);
        this
    }

    pub fn rows(&self) -> &[Row] {
        &self.rows
    }

    pub fn tree(&self) -> &Tree {
        &self.tree
    }

    /// Reads the disk and lays out the rows; asks for the lists which are missing.
    pub fn update_rows(&mut self, cx: &mut Context<Self>) {
        self.snapshot = Snapshot::read(&data(cx));
        let hub = self.hub.read(cx);
        let (rows, missing) =
            self.tree
                .rows(self.view, &self.snapshot, &hub.catalogs, &hub.favorites);
        self.rows = rows;
        if let Some(node) = self.wanted.take() {
            match self.position(&node) {
                Some(_) => self.scroll_to(&node),
                None => self.wanted = Some(node),
            }
        }
        let wanted = missing
            .iter()
            .any(|list| hub.catalogs.connected(&list.project, &list.id));
        if wanted {
            let hub = self.hub.clone();
            let snapshot = Snapshot::read(&data(cx));
            cx.defer(move |cx| hub.update(cx, |hub, cx| hub.load(missing, &snapshot, cx)));
        }
    }

    fn changed(&mut self, cx: &mut Context<Self>) {
        self.update_rows(cx);
        self.save_expanded(cx);
        cx.notify();
    }

    fn position(&self, node: &Node) -> Option<usize> {
        self.rows
            .iter()
            .position(|row| row.note.is_none() && row.node == *node)
    }

    /// [`Self::reveal`] for a node which may not be read yet: it is brought into view once it
    /// is there.
    pub(crate) fn reveal_later(&mut self, node: Node, cx: &mut Context<Self>) {
        self.reveal(node.clone(), cx);
        if self.position(&node).is_none() {
            self.wanted = Some(node);
        }
    }

    /// The search of the server for what the cursor stands on.
    pub fn find(&mut self, data: bool, window: &mut Window, cx: &mut Context<Self>) {
        super::find::show(self.find_scope(), data, window, cx);
    }

    /// The connections, databases, schemas and tables of the cursor and the selection.
    pub fn find_scope(&self) -> Scope {
        let mut scope = Scope::default();
        let cursor = self.tree.cursor.as_ref();
        let selected = self.tree.selected.iter().filter(|&n| Some(n) != cursor);
        for node in cursor.into_iter().chain(selected) {
            let Some((project, id)) = node.connection() else {
                continue;
            };
            let mut source = SearchSource {
                connection: (project.to_owned(), id.to_owned()),
                ..SearchSource::default()
            };
            let path = match node {
                Node::Object { path, .. } | Node::Group { path, .. } => &path[..],
                _ => &[],
            };
            let (database, inside) = pg::within(path);
            source.database = database.map(str::to_owned);
            let schema = inside.first().filter(|s| s.kind == ObjectKind::Schema);
            source.schema = schema.map(|s| s.name.to_string());
            if let [_, relation, ..] = inside
                && matches!(
                    relation.kind,
                    ObjectKind::Table | ObjectKind::View | ObjectKind::ForeignTable
                )
            {
                source.tables.push(relation.name.to_string());
            }
            // the tables of one schema are one source
            let same = scope.sources.iter().position(|known| {
                !source.tables.is_empty()
                    && !known.tables.is_empty()
                    && (&known.connection, &known.database, &known.schema)
                        == (&source.connection, &source.database, &source.schema)
            });
            match same {
                Some(at) => {
                    for table in source.tables {
                        if !scope.sources[at].tables.contains(&table) {
                            scope.sources[at].tables.push(table);
                        }
                    }
                }
                None if !scope.sources.contains(&source) => scope.sources.push(source),
                None => {}
            }
        }
        scope
    }

    /// Shows one more portion of the long list under `node`.
    pub fn show_more(&mut self, node: &Node, cx: &mut Context<Self>) {
        *self.tree.pages.entry(node.clone()).or_default() += 1;
        self.changed(cx);
    }

    /// Makes the editor use the connection of the cursor, if the preference says so.
    fn follow_cursor(&self, cx: &mut Context<Self>) {
        if !self.snapshot.options.sync_editor {
            return;
        }
        let Some((project, id)) = self.tree.cursor.as_ref().and_then(Node::connection) else {
            return;
        };
        let open = self.hub.read(cx).open.iter();
        let found = open
            .filter(|active| active.project == project && active.id == id)
            .map(|active| active.generation)
            .next();
        if let Some(generation) = found {
            connection::global(cx).update(cx, |all, cx| all.select(generation, cx));
        }
    }

    /// The nodes open in this view, for the next start.
    fn save_expanded(&self, cx: &App) {
        if self.snapshot.options.restore_depth == 0 {
            return;
        }
        let expanded: Vec<Value> = self.tree.expanded.iter().map(Node::to_json).collect();
        let data = data(cx);
        let mut stored = data.read_json(EXPANDED).unwrap_or_default();
        if !stored.is_object() {
            stored = Value::Object(Default::default());
        }
        stored[self.name] = expanded.into();
        _ = data.write_json(EXPANDED, &stored);
    }

    /// Opens what was open at the last end, down to the depth of the preference.
    fn restore_expanded(&mut self, cx: &mut Context<Self>) {
        let depth = self.snapshot.options.restore_depth;
        if depth == 0 {
            return;
        }
        let stored = data(cx).read_json(EXPANDED);
        let nodes = stored.as_ref().and_then(|all| all[self.name].as_array());
        let levels = |node: &Node| std::iter::successors(Some(node.clone()), Node::parent).count();
        for node in nodes.into_iter().flatten().filter_map(Node::from_json) {
            // a connection which is not open has nothing to show
            if levels(&node) <= depth + 1 {
                self.tree.expanded.insert(node);
            }
        }
        self.changed(cx);
    }

    fn scroll_to(&self, node: &Node) {
        if let Some(at) = self.position(node) {
            self.scroll.scroll_to_item(at, ScrollStrategy::Nearest);
        }
    }

    /// Opens everything above a node, selects it and brings it into view.
    pub fn reveal(&mut self, node: Node, cx: &mut Context<Self>) {
        self.tree.reveal(node.clone());
        self.changed(cx);
        self.scroll_to(&node);
    }

    fn follow_editor(&mut self, cx: &mut Context<Self>) {
        if !self.linked || self.view != View::Files {
            return;
        }
        let source = cx
            .global::<Shared>()
            .active
            .as_ref()
            .and_then(WeakEntity::upgrade)
            .map(|editor| editor.read(cx).source().clone());
        // Only a change of the editor moves the selection, not a refresh of the tree
        if source == self.last_linked {
            return;
        }
        self.last_linked = source.clone();
        if let Some(Source::Script { project, path }) = source {
            self.reveal(Node::File { project, path }, cx);
        }
    }

    /// Which rows the text of the filter is compared with.
    pub fn set_filtered(&mut self, filtered: Filtered, cx: &mut Context<Self>) {
        self.tree.filtered = filtered;
        self.changed(cx);
    }

    pub fn set_linked(&mut self, linked: bool, cx: &mut Context<Self>) {
        self.linked = linked;
        self.last_linked = None;
        self.follow_editor(cx);
        cx.notify();
    }

    fn move_cursor(&mut self, by: isize, cx: &mut Context<Self>) {
        let nodes: Vec<&Node> = self
            .rows
            .iter()
            .filter(|row| row.note.is_none())
            .map(|row| &row.node)
            .collect();
        if nodes.is_empty() {
            return;
        }
        let at = self
            .tree
            .cursor
            .as_ref()
            .and_then(|cursor| nodes.iter().position(|node| *node == cursor));
        let next = match at {
            Some(at) => at.saturating_add_signed(by).min(nodes.len() - 1),
            None => 0,
        };
        let next = nodes[next].clone();
        self.tree.select(next.clone());
        self.follow_cursor(cx);
        self.scroll_to(&next);
        cx.notify();
    }

    pub fn set_expanded(
        &mut self,
        node: &Node,
        open: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !open {
            self.tree.expanded.remove(node);
            self.changed(cx);
            return;
        }
        self.tree.expanded.insert(node.clone());
        if let Node::Connection { project, id } = node
            && !self.hub.read(cx).catalogs.connected(project, id)
        {
            let (project, id) = (project.clone(), id.clone());
            panels::request(Request::Connect { project, id }, window, cx);
        }
        self.changed(cx);
    }

    fn connected(&mut self, project: String, id: String, cx: &mut Context<Self>) {
        if !self.snapshot.options.expand_on_connect {
            return self.changed(cx);
        }
        self.tree.expanded.insert(Node::Connection { project, id });
        self.changed(cx);
    }

    /// What a double click or Enter does.
    pub fn open(&mut self, node: &Node, window: &mut Window, cx: &mut Context<Self>) {
        match node {
            Node::File { project, path } => {
                let source = Source::Script {
                    project: project.clone(),
                    path: path.clone(),
                };
                panels::request(Request::Open(source), window, cx);
            }
            Node::Object { path, .. }
                if object_of(path).as_ref().is_some_and(opens_window)
                    && (self.snapshot.options.object_double_click != DoubleClick::Expand
                        || self.is_leaf(node)) =>
            {
                if let Some(object) = object_of(path) {
                    panels::request(Request::Object(object), window, cx);
                }
            }
            Node::Connection { project, id }
                if self.snapshot.options.connection_double_click != DoubleClick::Expand =>
            {
                let (project, id) = (project.clone(), id.clone());
                self.open_connection(project, id, window, cx);
            }
            _ => {
                let open = self.tree.expanded.contains(node);
                if !self.is_leaf(node) {
                    self.set_expanded(node, !open, window, cx);
                }
            }
        }
    }

    fn is_leaf(&self, node: &Node) -> bool {
        self.position(node)
            .is_some_and(|at| self.rows[at].expanded.is_none())
    }

    /// Backup or restore of the database under the cursor, or of that of the connection.
    fn database_tool(&mut self, restore: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(node) = self.tree.cursor.as_ref() else {
            return;
        };
        let Some((project, id)) = node.connection() else {
            return;
        };
        let database = match node {
            Node::Object { path, .. } | Node::Group { path, .. } => {
                pg::within(path).0.map(str::to_owned)
            }
            _ => None,
        };
        let request = Request::Tool {
            project: project.to_owned(),
            id: id.to_owned(),
            database,
            restore,
            file: None,
        };
        panels::request(request, window, cx);
    }

    /// The dialog of a new object of the group under the cursor.
    fn new_object(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(node) = self.tree.cursor.clone() {
            self.new_object_in(node, None, window, cx);
        }
    }

    /// The same for the group `node`, with one field filled in.
    fn new_object_in(
        &mut self,
        node: Node,
        fill: Option<(usize, String)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Node::Group {
            project,
            id,
            path,
            kind,
        } = &node
        else {
            return;
        };
        let kind = *kind;
        let hub = self.hub.read(cx);
        let active = hub.open.iter().find(|open| {
            open.project == *project && open.id == *id && open.driver.provider == pg::ID
        });
        let Some(active) = active.filter(|_| create::creatable(kind)).cloned() else {
            return;
        };
        let (database, inside) = pg::within(path);
        let database = database.map(str::to_owned);
        let name_at = |at: usize| {
            let segment = inside.get(at);
            segment.map_or_else(String::new, |s| s.name.to_string())
        };
        let (schema, relation) = (name_at(0), name_at(1));
        let from = active.clone();
        let session = cx.background_spawn(async move { from.session_of(database.as_deref()) });
        cx.spawn_in(window, async move |this, cx| {
            let session = session.await;
            _ = this.update_in(cx, |this, window, cx| match session {
                Ok(session) => {
                    let source = Arc::new(PgSource::new(active.worker.clone(), session, TIMEOUT));
                    let panel = cx.weak_entity();
                    let done: create::Done = Box::new(move |_, cx| {
                        _ = panel.update(cx, |panel, cx| {
                            panel.hub.update(cx, |hub, cx| {
                                hub.catalogs.refresh(&node);
                                cx.notify();
                            });
                            panel.changed(cx);
                        });
                    });
                    let view =
                        this.create_dialog(kind, (schema, relation), source, done, window, cx);
                    if let Some((field, text)) = fill {
                        view.update(cx, |view, cx| view.fill(field, &text, window, cx));
                    }
                }
                Err(message) => window.push_notification(message, cx),
            });
        })
        .detach();
    }

    fn create_dialog(
        &mut self,
        kind: ObjectKind,
        (schema, relation): (String, String),
        source: Arc<PgSource>,
        done: create::Done,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<create::CreateView> {
        let view =
            cx.new(|cx| create::CreateView::new(kind, schema, relation, source, done, window, cx));
        if let Some(shared) = cx.try_global::<Shared>() {
            let profiles = shared.data.profiles();
            view.update(cx, |view, _| view.offer(&profiles));
        }
        let title = tr("navigator.new_object");
        let shown = view.clone();
        window.open_dialog(cx, move |dialog, _, _| {
            dialog.title(title.clone()).child(shown.clone())
        });
        view
    }

    /// Export of the rows of the table under the cursor, or import into it. A view has no
    /// import.
    fn transfer(&mut self, into: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Node::Object { path, .. }) = &self.tree.cursor else {
            return;
        };
        let Some(object) = object_of(path) else {
            return;
        };
        let fits = match object.kind {
            ObjectKind::Table | ObjectKind::ForeignTable => true,
            ObjectKind::View => !into,
            _ => false,
        };
        if fits {
            panels::request(Request::Transfer { object, into }, window, cx);
        }
    }

    /// "Generate SQL" for the chosen objects it fits, of one database.
    fn generate(&mut self, what: Generate, window: &mut Window, cx: &mut Context<Self>) {
        let chosen = self.rows.iter().map(|row| &row.node).filter(|node| {
            self.tree.selected.contains(*node) || self.tree.cursor.as_ref() == Some(*node)
        });
        let mut objects: Vec<ObjectRef> = Vec::new();
        for node in chosen {
            let Node::Object { path, .. } = node else {
                continue;
            };
            let Some(object) = object_of(path) else {
                continue;
            };
            let fits = object.under.is_none()
                && match what {
                    Generate::Ddl => true,
                    Generate::Call | Generate::Check => object.kind == ObjectKind::Procedure,
                    _ => matches!(
                        object.kind,
                        ObjectKind::Table | ObjectKind::ForeignTable | ObjectKind::View
                    ),
                };
            let same = objects
                .first()
                .is_none_or(|first| first.database == object.database);
            if fits && same {
                objects.push(object);
            }
        }
        if objects.is_empty() {
            window.push_notification(tr("navigator.generate_nothing"), cx);
            return;
        }
        panels::request(Request::Generate(what, objects), window, cx);
    }

    /// The maintenance tools for the selected objects of one connection, or the one under the
    /// cursor.
    fn tools(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut connection = None;
        let mut objects = Vec::new();
        for node in self.rows.iter().map(|row| &row.node) {
            let cursor = self.tree.cursor.as_ref() == Some(node);
            if !self.tree.selected.contains(node) && !cursor {
                continue;
            }
            let Node::Object { path, .. } = node else {
                continue;
            };
            let (Some(found), Some(object)) = (node.connection(), object_of(path)) else {
                continue;
            };
            let found = (found.0.to_owned(), found.1.to_owned());
            if *connection.get_or_insert_with(|| found.clone()) == found {
                objects.push(object);
            }
        }
        match connection {
            Some((project, id)) if !crate::objects::tools::actions(&objects).is_empty() => {
                let request = Request::Tools {
                    project,
                    id,
                    objects,
                };
                panels::request(request, window, cx);
            }
            _ => window.push_notification(tr("objects.tools.select"), cx),
        }
    }

    /// The diagram of the schema under the cursor, or of the selected tables of one schema.
    fn diagram(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let chosen = self.rows.iter().map(|row| &row.node).filter(|node| {
            self.tree.selected.contains(*node) || self.tree.cursor.as_ref() == Some(*node)
        });
        let mut found: Option<(Option<String>, String)> = None;
        let mut tables = Vec::new();
        let mut whole = false;
        for node in chosen {
            let (path, folder) = match node {
                Node::Object { path, .. } => (path, false),
                Node::Group { path, .. } => (path, true),
                _ => continue,
            };
            let Some(object) = object_of(path) else {
                continue;
            };
            let schema = match object.kind {
                ObjectKind::Schema => object.name.clone(),
                ObjectKind::Table | ObjectKind::ForeignTable => object.schema.clone(),
                _ => continue,
            };
            let place = (object.database.clone(), schema);
            if *found.get_or_insert_with(|| place.clone()) != place {
                continue;
            }
            match object.kind {
                ObjectKind::Schema => whole |= folder || tables.is_empty(),
                _ => tables.push(object.name),
            }
        }
        let Some((database, schema)) = found else {
            window.push_notification(tr("erd.select"), cx);
            return;
        };
        let tables = (!whole && !tables.is_empty()).then_some(tables);
        let request = Request::Diagram {
            database,
            schema,
            tables,
        };
        panels::request(request, window, cx);
    }

    /// The list of the user's own diagrams; the selected tables are offered for a new one.
    fn diagrams(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut database = None;
        let mut chosen = Vec::new();
        for node in self.rows.iter().map(|row| &row.node) {
            let cursor = self.tree.cursor.as_ref() == Some(node);
            if !cursor && !self.tree.selected.contains(node) {
                continue;
            }
            let Node::Object { path, .. } = node else {
                continue;
            };
            let Some(object) = object_of(path) else {
                continue;
            };
            if cursor {
                database.clone_from(&object.database);
            }
            if matches!(
                object.kind,
                ObjectKind::Table | ObjectKind::ForeignTable | ObjectKind::View
            ) {
                chosen.push((object.schema, object.name));
            }
        }
        panels::request(Request::Diagrams { database, chosen }, window, cx);
    }

    /// The selected objects and folders of open PostgreSQL connections, in the order of the
    /// tree, are what gets compared.
    fn compare(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut targets = Vec::new();
        for row in &self.rows {
            if !self.tree.selected.contains(&row.node) {
                continue;
            }
            let (project, id, path, folder) = match &row.node {
                Node::Object { project, id, path } => (project, id, path, None),
                Node::Group {
                    project,
                    id,
                    path,
                    kind,
                } => (project, id, path, Some(*kind)),
                _ => continue,
            };
            let open = self.hub.read(cx).open.iter().find(|open| {
                open.project == *project && open.id == *id && open.driver.provider == pg::ID
            });
            let Some(active) = open.cloned() else {
                continue;
            };
            let mut full_name = vec![
                self.snapshot
                    .profile(project, id)
                    .map_or_else(|| id.clone(), |profile| profile.name.clone()),
            ];
            full_name.extend(path.iter().map(|segment| segment.name.to_string()));
            if let Some(kind) = folder {
                full_name.push(crate::objects::group_label(kind));
            }
            let database = pg::within(path).0.map(str::to_owned);
            targets.push(compare::Target {
                open: Box::new(move || {
                    let session = active.session_of(database.as_deref())?;
                    let source = PgSource::new(active.worker.clone(), session, TIMEOUT);
                    Ok(Arc::new(source) as Arc<dyn crate::objects::Source>)
                }),
                path: path.clone(),
                folder,
                full_name: full_name.join("/"),
            });
        }
        if targets.len() < 2 {
            window.push_notification(tr("objects.compare.select"), cx);
            return;
        }
        panels::request(Request::Compare(Arc::new(targets)), window, cx);
    }

    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let nodes: Vec<Node> = self.tree.cursor.iter().cloned().collect();
        let all = nodes.iter().all(|node| node.connection().is_none());
        let connections: Vec<Node> = if all {
            self.snapshot
                .profiles
                .iter()
                .map(|p| Node::Connection {
                    project: p.project.clone(),
                    id: p.id.clone(),
                })
                .collect()
        } else {
            nodes
        };
        self.hub.update(cx, |hub, cx| {
            for node in &connections {
                hub.catalogs.refresh(node);
            }
            cx.notify();
        });
        cx.default_global::<MetadataRefreshed>();
        self.changed(cx);
    }

    /// Reads the objects of one connection again.
    pub(crate) fn refresh_connection(&mut self, project: &str, id: &str, cx: &mut Context<Self>) {
        let node = Node::Connection {
            project: project.to_owned(),
            id: id.to_owned(),
        };
        self.hub.update(cx, |hub, cx| {
            hub.catalogs.refresh(&node);
            cx.notify();
        });
        cx.default_global::<MetadataRefreshed>();
        self.changed(cx);
    }

    pub fn toggle_favorite(&mut self, cx: &mut Context<Self>) {
        let keys: Vec<String> = self
            .tree
            .selected
            .iter()
            .map(Node::to_json)
            .filter(|key| *key != Value::Null)
            .map(|key| key.to_string())
            .collect();
        self.hub.update(cx, |hub, cx| {
            for key in keys {
                if !hub.favorites.remove(&key) {
                    hub.favorites.insert(key);
                }
            }
            cx.notify();
        });
        self.save_favorites(cx);
        self.changed(cx);
    }

    fn save_favorites(&mut self, cx: &mut Context<Self>) {
        let favorites: Vec<String> = self.hub.read(cx).favorites.iter().cloned().collect();
        let path = data(cx).root().join(FAVORITES);
        let text = serde_json::to_string(&favorites).unwrap_or_default();
        if let Err(error) = write_atomic(&path, text.as_bytes()) {
            cx.global_mut::<Shared>().log.push(error.to_string());
        }
    }

    /// Renames or moves a file or a folder to a path inside its project. Open editors, links
    /// and favorites go with it.
    pub fn move_file(
        &mut self,
        project: &str,
        from: &str,
        to: &str,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        if from == to {
            return Ok(());
        }
        data(cx)
            .store
            .rename(project, from, to)
            .map_err(|error| error.to_string())?;
        let editors: Vec<_> = cx.global::<Shared>().editors.clone();
        for editor in editors.iter().filter_map(WeakEntity::upgrade) {
            editor.update(cx, |editor, cx| editor.moved(project, from, to, cx));
        }
        self.hub.update(cx, |hub, _| {
            hub.favorites = hub
                .favorites
                .iter()
                .map(|key| {
                    serde_json::from_str(key)
                        .ok()
                        .and_then(|value| Node::from_json(&value))
                        .map_or_else(
                            || key.clone(),
                            |node| moved_node(&node, project, from, to).to_json().to_string(),
                        )
                })
                .collect();
        });
        self.save_favorites(cx);
        self.tree.moved(project, from, to);
        // Other trees draw the new name at once
        self.hub.update(cx, |_, cx| cx.notify());
        self.changed(cx);
        Ok(())
    }

    /// The files which deleting the selection takes, for the preview.
    pub fn delete_preview(&self, cx: &App) -> Vec<String> {
        let mut preview = Vec::new();
        for (project, path) in self.tree.selected_files() {
            let linked = data(cx).store.linked(&project).unwrap_or_default();
            if linked.contains_key(&path) {
                preview.push(format!("{project}/{path} ({})", tr("navigator.link_only")));
                continue;
            }
            let folder = format!("{path}/");
            let inside: Vec<String> = self
                .snapshot
                .files
                .get(&project)
                .into_iter()
                .flatten()
                .filter(|file| **file == path || file.starts_with(&folder))
                .map(|file| format!("{project}/{file}"))
                .collect();
            preview.extend(inside);
        }
        preview
    }

    /// Moves the selected files and folders into the trash of the workspace.
    pub fn delete_selected(&mut self, cx: &mut Context<Self>) {
        for (project, path) in self.tree.selected_files() {
            if let Err(error) = data(cx).store.delete(&project, &path, true) {
                cx.global_mut::<Shared>().log.push(error.to_string());
            }
        }
        self.tree.selected.clear();
        self.tree.cursor = None;
        self.hub.update(cx, |_, cx| cx.notify());
        self.changed(cx);
    }

    fn selected_file(&self) -> Option<(String, String)> {
        match self.tree.cursor.as_ref()? {
            Node::Dir { project, path } | Node::File { project, path }
                if !FILE_FOLDERS.contains(&path.as_str()) =>
            {
                Some((project.clone(), path.clone()))
            }
            _ => None,
        }
    }

    /// Asks for the new name, or for the new folder.
    fn ask_path(&mut self, moving: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.ask_folder(moving, window, cx) {
            return;
        }
        let Some((project, from)) = self.selected_file() else {
            return;
        };
        let (folder, name) = from.rsplit_once('/').unwrap_or(("", &from));
        let (folder, name) = (folder.to_owned(), name.to_owned());
        let value = if moving { folder.clone() } else { name.clone() };
        let input = cx.new(|cx| InputState::new(window, cx).default_value(value));
        input.focus_handle(cx).focus(window, cx);
        let this = cx.weak_entity();
        let title = tr(if moving {
            "navigator.move"
        } else {
            "menu.rename"
        });
        window.open_dialog(cx, move |dialog, _, _| {
            let (this, input_value) = (this.clone(), input.clone());
            let (project, from) = (project.clone(), from.clone());
            let (folder, name) = (folder.clone(), name.clone());
            dialog
                .title(SharedString::from(title.clone()))
                .child(Input::new(&input))
                .footer(h_flex().justify_end().child(
                    Button::new("ok").label(tr("button.ok")).primary().on_click(
                        move |_, window, cx| {
                            let typed = input_value.read(cx).value().trim().to_owned();
                            let to = match (moving, typed.as_str()) {
                                (true, "") => name.clone(),
                                (true, folder) => {
                                    format!("{}/{name}", folder.trim_end_matches('/'))
                                }
                                (false, "") => return,
                                (false, new) if new.contains('/') => return,
                                (false, new) if folder.is_empty() => new.to_owned(),
                                (false, new) => format!("{folder}/{new}"),
                            };
                            window.close_dialog(cx);
                            let result = this
                                .update(cx, |this, cx| this.move_file(&project, &from, &to, cx));
                            if let Ok(Err(error)) = result {
                                window.push_notification(error, cx);
                            }
                        },
                    ),
                ))
        });
    }

    fn ask_delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.ask_delete_folder(window, cx) {
            return;
        }
        if self.tree.selected_files().is_empty() {
            return;
        }
        let preview = self.delete_preview(cx);
        let this = cx.weak_entity();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let this = this.clone();
            let mut list = v_flex()
                .id("delete-preview")
                .max_h(px(240.))
                .overflow_y_scroll()
                .child(tr("navigator.delete_text"));
            list = list.children(preview.iter().cloned());
            alert
                .title(tr("menu.delete"))
                .child(list)
                .ok_text(tr("menu.delete"))
                .show_cancel(true)
                .on_ok(move |_, _, cx| {
                    _ = this.update(cx, |this, cx| this.delete_selected(cx));
                    true
                })
        });
    }

    fn click(
        &mut self,
        node: Node,
        event: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.focus.focus(window, cx);
        if event.modifiers().secondary(cx) {
            self.tree.toggle_selected(node);
            cx.notify();
            return;
        }
        self.tree.select(node.clone());
        self.follow_cursor(cx);
        if event.click_count() == 2 {
            self.open(&node, window, cx);
        }
        cx.notify();
    }

    fn connection_color(&self, node: &Node, cx: &App) -> Option<gpui_kit::Hsla> {
        let all = self.snapshot.options.color_all;
        if !all && !matches!(node, Node::Connection { .. }) {
            return None;
        }
        let (project, id) = node.connection()?;
        let profile = self.snapshot.profile(project, id)?;
        match profile.configuration["type"].as_str()? {
            "prod" => Some(cx.theme().danger),
            "test" => Some(cx.theme().success),
            _ => None,
        }
    }

    fn row(&self, at: usize, cx: &mut Context<Self>) -> AnyElement {
        let row = &self.rows[at];
        let pad = px(4. + 14. * row.depth as f32);
        let muted = cx.theme().muted_foreground;
        if let Some(note) = &row.note {
            let (text, color) = match note {
                Note::Loading => (tr("navigator.loading"), muted),
                Note::Empty => (tr("navigator.empty"), muted),
                Note::Partial => (tr("navigator.partial"), cx.theme().warning),
                Note::More => (tr("navigator.more"), cx.theme().link),
                Note::Error(error) => (error.clone(), cx.theme().danger),
            };
            return h_flex()
                .id(at)
                .w_full()
                .pl(pad + px(18.))
                .text_color(color)
                .whitespace_nowrap()
                .child(text)
                .when(*note == Note::More, |this| {
                    let node = row.node.clone();
                    this.on_click(cx.listener(move |this, _, _, cx| this.show_more(&node, cx)))
                })
                .into_any_element();
        }
        let node = row.node.clone();
        let connected = node
            .connection()
            .is_some_and(|(p, i)| self.hub.read(cx).catalogs.connected(p, i));
        let image = match &node {
            Node::Connection { .. } => "database",
            Node::Object { path, .. } => match path.last().map(|s| s.kind) {
                Some(bobr_catalog::ObjectKind::Table | bobr_catalog::ObjectKind::ForeignTable) => {
                    "table"
                }
                Some(bobr_catalog::ObjectKind::View) => "view",
                Some(bobr_catalog::ObjectKind::Column) => "column",
                Some(bobr_catalog::ObjectKind::Database) => "database",
                _ => "folder",
            },
            Node::File { .. } => "script",
            _ => "folder",
        };
        let selected = self.tree.selected.contains(&node);
        let open = row.expanded;
        let chevron = div().w(px(16.)).flex_none().when_some(open, |this, open| {
            let node = node.clone();
            this.child(
                Button::new("chevron")
                    .icon(if open {
                        IconName::ChevronDown
                    } else {
                        IconName::ChevronRight
                    })
                    .ghost()
                    .xsmall()
                    .accessibility_label(row.name.clone())
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.set_expanded(&node, !open, window, cx);
                    })),
            )
        });
        let right = node.clone();
        let hover = cx.theme().list_hover;
        let dragged = dragged_table(&node);
        let moved = matches!(
            node,
            Node::Connection { .. } | Node::File { .. } | Node::Dir { .. }
        )
        .then(|| DraggedRow {
            node: node.clone(),
            name: row.name.clone().into(),
        });
        let takes = matches!(
            node,
            Node::Project(_)
                | Node::Connections(_)
                | Node::ConnectionFolder { .. }
                | Node::Dir { .. }
        );
        let onto = node.clone();
        let tooltip = self.snapshot.options.tooltips.then(|| {
            let parts = [&row.name, &row.detail, &row.comment];
            let mut text: Vec<&str> = Vec::new();
            for part in parts {
                // The detail may hold the comment already
                if !part.is_empty() && !text.iter().any(|known| known.contains(part.as_str())) {
                    text.push(part);
                }
            }
            SharedString::from(text.join("\n"))
        });
        let file = match &node {
            Node::File { project, path } if self.snapshot.options.file_tooltips => {
                Some((project.clone(), path.clone()))
            }
            _ => None,
        };
        let group = SharedString::from(format!("navigator-row-{at}"));
        let buttons = match &node {
            Node::Connection { project, id } if self.snapshot.options.node_actions => self
                .snapshot
                .profile(project, id)
                .map(|profile| (profile.read_only, project.clone(), id.clone())),
            _ => None,
        };
        h_flex()
            .id(at)
            .group(group.clone())
            .w_full()
            .gap_1()
            .pl(pad)
            .pr_2()
            .whitespace_nowrap()
            .when(selected, |this| this.bg(cx.theme().list_active))
            .when(!selected, |this| this.hover(move |this| this.bg(hover)))
            .child(chevron)
            .when_some(self.connection_color(&node, cx), |this, color| {
                this.child(div().size_2().flex_none().bg(color))
            })
            .child(icon(image))
            .child(row.name.clone())
            .when(
                connected && matches!(node, Node::Connection { .. }),
                |this| this.child(Icon::new(IconName::Check).xsmall()),
            )
            .child(div().flex_1())
            .child(div().text_color(muted).child(row.detail.clone()))
            .when_some(buttons, |this, (read_only, project, id)| {
                this.when(read_only, |this| {
                    this.child(Icon::new(IconName::Eye).xsmall().text_color(muted))
                })
                .child(
                    div()
                        .invisible()
                        .group_hover(group, |this| this.visible())
                        .child(
                            Button::new("settings")
                                .icon(IconName::Settings)
                                .ghost()
                                .xsmall()
                                .accessibility_label(tr("navigator.settings_button"))
                                .tooltip(tr("navigator.settings_button"))
                                .on_click(cx.listener(move |_, _, window, cx| {
                                    cx.stop_propagation();
                                    let root = data(cx).root().to_owned();
                                    connection::view::show(&root, &project, Some(&id), window, cx);
                                })),
                        ),
                )
            })
            .when_some(tooltip, |this, text| {
                this.tooltip(move |window, cx| {
                    let contents = file.as_ref().and_then(|(project, path)| {
                        let (content, _) = data(cx).store.read_script(project, path).ok()?;
                        let text = String::from_utf8_lossy(&content);
                        Some(text.lines().take(20).collect::<Vec<_>>().join("\n"))
                    });
                    let text = contents.map_or_else(|| text.clone(), SharedString::from);
                    Tooltip::new(text).build(window, cx)
                })
            })
            .when_some(dragged, |this, dragged| {
                this.on_drag(dragged, |dragged, _, _, cx| cx.new(|_| dragged.clone()))
            })
            .when_some(moved, |this, moved| {
                this.on_drag(moved, |moved, _, _, cx| cx.new(|_| moved.clone()))
            })
            .when(takes, |this| {
                this.drag_over::<DraggedRow>(move |style, _, _, _| style.bg(hover))
                    .on_drop(cx.listener(move |this, dragged: &DraggedRow, window, cx| {
                        this.drop_row(&dragged.node, &onto, window, cx)
                    }))
            })
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, _, window, cx| {
                    this.focus.focus(window, cx);
                    if !this.tree.selected.contains(&right) {
                        this.tree.select(right.clone());
                    }
                    cx.notify();
                }),
            )
            .on_click(cx.listener(move |this, event, window, cx| {
                this.click(node.clone(), event, window, cx)
            }))
            .into_any_element()
    }

    fn toolbar(&self, cx: &mut Context<Self>) -> AnyElement {
        let button = |id: &'static str, image: IconName, label: &str| {
            Button::new(id)
                .icon(image)
                .ghost()
                .xsmall()
                .tooltip(tr(label))
                .accessibility_label(tr(label))
        };
        h_flex()
            .gap_1()
            .px_1()
            .child(div().flex_1().child(Input::new(&self.filter).xsmall()))
            .child(
                button("refresh", IconName::Redo, "menu.refresh")
                    .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
            )
            .child(
                button("collapse", IconName::Minus, "navigator.collapse").on_click(cx.listener(
                    |this, _, _, cx| {
                        this.tree.expanded.clear();
                        this.changed(cx);
                    },
                )),
            )
            .when(self.view == View::Files, |this| {
                this.child(
                    button("link", IconName::ArrowLeft, "navigator.link")
                        .selected(self.linked)
                        .on_click(cx.listener(|this, _, _, cx| this.set_linked(!this.linked, cx))),
                )
            })
            .child(
                button("favorites", IconName::Star, "navigator.favorites")
                    .selected(self.tree.favorites_only)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.tree.favorites_only = !this.tree.favorites_only;
                        this.changed(cx);
                    })),
            )
            .child(
                button("search", IconName::Search, "navigator.search")
                    .on_click(|_, window, cx| window.dispatch_action(Box::new(SearchObjects), cx)),
            )
            .child(button("menu", IconName::Ellipsis, "button.menu").dropdown_menu(commands))
            .into_any_element()
    }
}

/// What dragging the row gives a diagram: tables and views can be dropped there.
fn dragged_table(node: &Node) -> Option<crate::erd::view::DraggedTable> {
    let Node::Object { path, .. } = node else {
        return None;
    };
    let object = object_of(path)?;
    let (_, connection) = node.connection()?;
    matches!(
        object.kind,
        ObjectKind::Table | ObjectKind::ForeignTable | ObjectKind::View
    )
    .then(|| crate::erd::view::DraggedTable {
        connection: connection.to_owned(),
        database: object.database,
        schema: object.schema,
        table: object.name,
    })
}

/// A connection, file or folder on its way to a folder.
#[derive(Clone)]
struct DraggedRow {
    node: Node,
    name: SharedString,
}

impl Render for DraggedRow {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_2()
            .bg(cx.theme().list_active)
            .child(self.name.clone())
    }
}

/// The context menu and the menu of the toolbar.
fn commands(menu: PopupMenu, window: &mut Window, cx: &mut Context<PopupMenu>) -> PopupMenu {
    menu.menu(tr("navigator.open"), Box::new(OpenRow))
        .menu(tr("navigator.properties"), Box::new(OpenProperties))
        .submenu(tr("navigator.generate_sql"), window, cx, |menu, _, _| {
            menu.menu("SELECT", Box::new(GenerateSelect))
                .menu("INSERT", Box::new(GenerateInsert))
                .menu("UPDATE", Box::new(GenerateUpdate))
                .menu("DELETE", Box::new(GenerateDelete))
                .menu("MERGE", Box::new(GenerateMerge))
                .menu("SIMPLE JOIN", Box::new(GenerateJoin))
                .menu("INNER JOIN", Box::new(GenerateInnerJoin))
                .menu("CALL", Box::new(GenerateCall))
                .menu("CHECK (plpgsql_check)", Box::new(GenerateCheck))
                .menu("DDL", Box::new(GenerateDdl))
        })
        .menu(tr("navigator.new_object"), Box::new(NewObject))
        .menu(tr("navigator.debug"), Box::new(DebugFunction))
        .menu(tr("navigator.show_sessions"), Box::new(ShowSessions))
        .menu(tr("navigator.show_dashboard"), Box::new(ShowDashboard))
        .menu(tr("navigator.tools"), Box::new(ShowTools))
        .menu(tr("navigator.tasks"), Box::new(ShowTasks))
        .menu(tr("navigator.backup"), Box::new(BackupDatabase))
        .menu(tr("navigator.restore"), Box::new(RestoreDatabase))
        .menu(tr("menu.refresh"), Box::new(RefreshRow))
        .menu(tr("menu.copy"), Box::new(CopyName))
        .menu(tr("navigator.compare"), Box::new(CompareObjects))
        .menu(tr("navigator.diagram"), Box::new(ShowDiagram))
        .menu(tr("navigator.diagrams"), Box::new(ShowDiagrams))
        .menu(tr("navigator.favorite"), Box::new(ToggleFavorite))
        .menu(tr("transfer.export_menu"), Box::new(ExportRows))
        .menu(tr("transfer.import_menu"), Box::new(ImportRows))
        .separator()
        .menu(tr("menu.rename"), Box::new(RenameRow))
        .menu(tr("navigator.move"), Box::new(MoveRow))
        .menu(tr("menu.delete"), Box::new(DeleteRows))
        .menu(tr("navigator.new_folder"), Box::new(NewFolder))
        .menu(tr("navigator.filter_objects"), Box::new(FilterObjects))
        .submenu(
            tr("navigator.filter_applies_to"),
            window,
            cx,
            |menu, _, _| {
                menu.menu(tr("navigator.filtered_all"), Box::new(FilterAll))
                    .menu(tr("navigator.connections"), Box::new(FilterConnections))
                    .menu(
                        tr("navigator.filtered_containers"),
                        Box::new(FilterContainers),
                    )
                    .menu(tr("navigator.filtered_objects"), Box::new(FilterNames))
            },
        )
        .menu(tr("find.objects_menu"), Box::new(SearchDatabase))
        .menu(tr("find.data_menu"), Box::new(SearchData))
        .menu(tr("navigator.toggle_filter"), Box::new(ToggleFilter))
        .menu(tr("navigator.connected_only"), Box::new(ToggleConnected))
        .menu(tr("navigator.expand_all"), Box::new(ExpandAll))
        .submenu(tr("navigator.connection_view"), window, cx, |menu, _, _| {
            menu.menu(tr("navigator.view_simple"), Box::new(SimpleView))
                .menu(tr("navigator.view_advanced"), Box::new(AdvancedView))
                .menu(tr("navigator.view_custom"), Box::new(EditConnection))
        })
        .menu(tr("navigator.paste"), Box::new(PasteRows))
        .menu(tr("navigator.hide_selected"), Box::new(HideSelected))
        .menu(tr("navigator.show_selected"), Box::new(ShowSelected))
        .menu(tr("navigator.clear_filter"), Box::new(ClearFilter))
        .menu(tr("navigator.copy_qualified"), Box::new(CopyQualifiedName))
        .menu(
            tr("navigator.index_from_columns"),
            Box::new(IndexFromColumns),
        )
        .menu(
            tr("navigator.constraint_from_columns"),
            Box::new(ConstraintFromColumns),
        )
        .submenu(tr("navigator.files"), window, cx, |menu, _, _| {
            menu.menu(tr("navigator.new_file"), Box::new(NewFile))
                .menu(tr("navigator.load_files"), Box::new(LoadFiles))
                .menu(tr("navigator.link_file"), Box::new(LinkFile))
                .menu(tr("navigator.link_folder"), Box::new(LinkFolder))
                .menu(tr("navigator.save_copy"), Box::new(SaveFileAs))
                .menu(tr("navigator.bind"), Box::new(BindConnection))
                .menu(tr("navigator.reveal"), Box::new(RevealFile))
                .menu(tr("navigator.run_native"), Box::new(RunNative))
        })
        .menu(tr("navigator.new_project"), Box::new(NewProject))
        .menu(
            tr("navigator.set_active_project"),
            Box::new(SetActiveProject),
        )
        .separator()
        .menu(tr("command.new_connection"), Box::new(NewConnection))
        .menu(tr("navigator.edit_connection"), Box::new(EditConnection))
        .menu(tr("navigator.disconnect"), Box::new(DisconnectRow))
}

impl BasePanel for TreePanel {
    fn panel_name(&self) -> &'static str {
        self.name
    }

    fn closable(&self, _: &App) -> bool {
        false
    }
}

impl Panel for TreePanel {
    fn title(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        tr(match self.view {
            View::Connections => "panel.navigator",
            View::Projects => "panel.projects",
            View::Files => "panel.scripts",
        })
    }
}

impl EventEmitter<PanelEvent> for TreePanel {}

impl Focusable for TreePanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for TreePanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.update_rows(cx);
        let toolbar = self.toolbar(cx);
        v_flex()
            .id(self.name)
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .size_full()
            .on_action(cx.listener(|this, _: &SelectUp, _, cx| this.move_cursor(-1, cx)))
            .on_action(cx.listener(|this, _: &SelectDown, _, cx| this.move_cursor(1, cx)))
            .on_action(cx.listener(|this, _: &ExpandRow, window, cx| {
                if let Some(node) = this.tree.cursor.clone() {
                    this.set_expanded(&node, true, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &CollapseRow, window, cx| {
                let Some(node) = this.tree.cursor.clone() else {
                    return;
                };
                if this.tree.expanded.contains(&node) {
                    this.set_expanded(&node, false, window, cx);
                } else if let Some(parent) = node.parent()
                    && this.position(&parent).is_some()
                {
                    this.tree.select(parent);
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|this, _: &OpenRow, window, cx| {
                if let Some(node) = this.tree.cursor.clone() {
                    this.open(&node, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &RefreshRow, _, cx| this.refresh(cx)))
            .on_action(cx.listener(|this, _: &NewObject, window, cx| this.new_object(window, cx)))
            .on_action(cx.listener(|this, _: &BackupDatabase, window, cx| {
                this.database_tool(false, window, cx)
            }))
            .on_action(cx.listener(|this, _: &RestoreDatabase, window, cx| {
                this.database_tool(true, window, cx)
            }))
            .on_action(cx.listener(|this, _: &DebugFunction, window, cx| {
                if let Some(Node::Object { path, .. }) = this.tree.cursor.as_ref()
                    && let Some(object) = object_of(path)
                    && object.kind == ObjectKind::Procedure
                {
                    panels::request(Request::Debug(object), window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &ShowSessions, window, cx| {
                let node = this.tree.cursor.as_ref().and_then(Node::connection);
                if let Some((project, id)) = node {
                    let (project, id) = (project.to_owned(), id.to_owned());
                    panels::request(Request::Sessions { project, id }, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &ShowTasks, window, cx| {
                let node = this.tree.cursor.as_ref().and_then(Node::connection);
                if let Some((project, id)) = node {
                    let (project, id) = (project.to_owned(), id.to_owned());
                    panels::request(Request::Tasks { project, id }, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &ShowTools, window, cx| this.tools(window, cx)))
            .on_action(cx.listener(|this, _: &ShowDashboard, window, cx| {
                let node = this.tree.cursor.as_ref().and_then(Node::connection);
                if let Some((project, id)) = node {
                    let (project, id) = (project.to_owned(), id.to_owned());
                    panels::request(Request::Dashboard { project, id }, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &OpenProperties, window, cx| {
                if let Some(Node::Object { path, .. }) = this.tree.cursor.as_ref()
                    && let Some(object) = object_of(path)
                {
                    panels::request(Request::Object(object), window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &ExportRows, window, cx| {
                this.transfer(false, window, cx);
            }))
            .on_action(cx.listener(|this, _: &ImportRows, window, cx| {
                this.transfer(true, window, cx);
            }))
            .on_action(cx.listener(|this, _: &CompareObjects, window, cx| this.compare(window, cx)))
            .on_action(cx.listener(|this, _: &ShowDiagram, window, cx| this.diagram(window, cx)))
            .on_action(cx.listener(|this, _: &ShowDiagrams, window, cx| this.diagrams(window, cx)))
            .on_action(cx.listener(|this, _: &GenerateSelect, window, cx| {
                this.generate(Generate::Select, window, cx);
            }))
            .on_action(cx.listener(|this, _: &GenerateInsert, window, cx| {
                this.generate(Generate::Insert, window, cx);
            }))
            .on_action(cx.listener(|this, _: &GenerateUpdate, window, cx| {
                this.generate(Generate::Update, window, cx);
            }))
            .on_action(cx.listener(|this, _: &GenerateDelete, window, cx| {
                this.generate(Generate::Delete, window, cx);
            }))
            .on_action(cx.listener(|this, _: &GenerateMerge, window, cx| {
                this.generate(Generate::Merge, window, cx);
            }))
            .on_action(cx.listener(|this, _: &GenerateJoin, window, cx| {
                this.generate(Generate::Join, window, cx);
            }))
            .on_action(cx.listener(|this, _: &GenerateInnerJoin, window, cx| {
                this.generate(Generate::InnerJoin, window, cx);
            }))
            .on_action(cx.listener(|this, _: &GenerateCall, window, cx| {
                this.generate(Generate::Call, window, cx);
            }))
            .on_action(cx.listener(|this, _: &GenerateCheck, window, cx| {
                this.generate(Generate::Check, window, cx);
            }))
            .on_action(cx.listener(|this, _: &GenerateDdl, window, cx| {
                this.generate(Generate::Ddl, window, cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleFavorite, _, cx| this.toggle_favorite(cx)))
            .on_action(
                cx.listener(|this, _: &NewProject, window, cx| this.ask_new_project(window, cx)),
            )
            .on_action(cx.listener(|this, _: &SetActiveProject, _, cx| this.set_active_project(cx)))
            .on_action(cx.listener(|this, _: &NewFile, window, cx| this.ask_new_file(window, cx)))
            .on_action(
                cx.listener(|this, _: &LoadFiles, window, cx| this.ask_load_files(window, cx)),
            )
            .on_action(cx.listener(|this, _: &SaveFileAs, _, cx| this.ask_save_copy(cx)))
            .on_action(cx.listener(|this, _: &RevealFile, _, cx| this.reveal_in_file_manager(cx)))
            .on_action(
                cx.listener(|this, _: &BindConnection, window, cx| this.ask_bind_file(window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &RenameRow, window, cx| this.ask_path(false, window, cx)),
            )
            .on_action(cx.listener(|this, _: &MoveRow, window, cx| this.ask_path(true, window, cx)))
            .on_action(cx.listener(|this, _: &DeleteRows, window, cx| this.ask_delete(window, cx)))
            .on_action(
                cx.listener(|this, _: &NewFolder, window, cx| this.ask_new_folder(window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &FilterObjects, window, cx| this.ask_filter(window, cx)),
            )
            .on_action(cx.listener(|this, _: &EditConnection, window, cx| {
                // only the connections saved by the wizard; it says so for the others
                let node = this.tree.cursor.as_ref().and_then(Node::connection);
                if let Some((project, id)) = node {
                    let (project, id) = (project.to_owned(), id.to_owned());
                    let root = data(cx).root().to_owned();
                    connection::view::show(&root, &project, Some(&id), window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &DisconnectRow, window, cx| {
                let profile = this
                    .tree
                    .cursor
                    .as_ref()
                    .and_then(Node::connection)
                    .filter(|(p, i)| this.hub.read(cx).catalogs.connected(p, i))
                    .map(|(p, i)| (p.to_owned(), i.to_owned()));
                if let Some((project, id)) = profile {
                    panels::request(Request::Disconnect { project, id }, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &CopyName, _, cx| this.copy_names(false, cx)))
            .on_action(cx.listener(|this, _: &CopyQualifiedName, _, cx| this.copy_names(true, cx)))
            .on_action(
                cx.listener(|this, _: &FilterAll, _, cx| this.set_filtered(Filtered::All, cx)),
            )
            .on_action(cx.listener(|this, _: &FilterConnections, _, cx| {
                this.set_filtered(Filtered::Connections, cx)
            }))
            .on_action(cx.listener(|this, _: &FilterContainers, _, cx| {
                this.set_filtered(Filtered::Containers, cx)
            }))
            .on_action(
                cx.listener(|this, _: &FilterNames, _, cx| {
                    this.set_filtered(Filtered::Objects, cx)
                }),
            )
            .on_action(
                cx.listener(|this, _: &LinkFile, window, cx| this.ask_link(false, window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &LinkFolder, window, cx| this.ask_link(true, window, cx)),
            )
            .on_action(cx.listener(|this, _: &SearchDatabase, window, cx| {
                this.find(false, window, cx);
            }))
            .on_action(cx.listener(|this, _: &SearchData, window, cx| this.find(true, window, cx)))
            .on_action(cx.listener(|this, _: &ToggleConnected, _, cx| this.toggle_connected(cx)))
            .on_action(cx.listener(|this, _: &ToggleFilter, _, cx| this.toggle_filter(cx)))
            .on_action(cx.listener(|this, _: &ExpandAll, _, cx| this.expand_all(cx)))
            .on_action(cx.listener(|this, _: &SimpleView, _, cx| this.set_simple_view(true, cx)))
            .on_action(cx.listener(|this, _: &AdvancedView, _, cx| this.set_simple_view(false, cx)))
            .on_action(cx.listener(|this, _: &PasteRows, _, cx| this.paste(cx)))
            .on_action(cx.listener(|this, _: &HideSelected, _, cx| this.filter_selected(true, cx)))
            .on_action(cx.listener(|this, _: &ShowSelected, _, cx| this.filter_selected(false, cx)))
            .on_action(cx.listener(|this, _: &ClearFilter, _, cx| this.clear_filter(cx)))
            .on_action(cx.listener(|this, _: &IndexFromColumns, window, cx| {
                this.new_from_columns(ObjectKind::Index, window, cx)
            }))
            .on_action(cx.listener(|this, _: &ConstraintFromColumns, window, cx| {
                this.new_from_columns(ObjectKind::Key, window, cx)
            }))
            .on_action(cx.listener(|this, _: &RunNative, window, cx| this.run_native(window, cx)))
            .child(toolbar)
            .when(self.view == View::Files, |this| {
                this.child(
                    h_flex()
                        .px_2()
                        .justify_between()
                        .text_color(cx.theme().muted_foreground)
                        .border_b_1()
                        .border_color(cx.theme().border)
                        .child(tr("navigator.name"))
                        .child(tr("navigator.datasource")),
                )
            })
            .child(
                div()
                    .id("tree-rows")
                    .flex_1()
                    .min_h_0()
                    .context_menu(commands)
                    .child(
                        uniform_list(
                            "rows",
                            self.rows.len(),
                            cx.processor(|this: &mut Self, range: Range<usize>, _, cx| {
                                range
                                    .filter(|at| *at < this.rows.len())
                                    .map(|at| this.row(at, cx))
                                    .collect::<Vec<_>>()
                            }),
                        )
                        .track_scroll(&self.scroll)
                        .size_full(),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn path(segments: &[(ObjectKind, &str)]) -> Vec<Segment> {
        segments
            .iter()
            .map(|(kind, name)| Segment::new(*kind, *name))
            .collect()
    }

    #[test]
    fn a_window_is_known_by_the_database_it_was_found_in() {
        use ObjectKind::*;
        let found = |segments: &[(ObjectKind, &str)]| object_of(&path(segments));
        let table = found(&[(Database, "d"), (Schema, "s"), (Table, "t")]);
        let expected = ObjectRef::new(Table, "s", "t").in_database(Some("d"));
        assert_eq!(table, Some(expected));
        let database = found(&[(Database, "d")]).expect("the database");
        assert_eq!((database.database.as_deref(), &*database.name), (None, "d"));
        assert!(!opens_window(&database));
        assert_eq!(
            found(&[(ForeignWrapper, "w"), (ForeignServer, "s")]),
            Some(ObjectRef::new(ForeignServer, "w", "s"))
        );
        assert_eq!(found(&[(Role, "r")]), Some(ObjectRef::new(Role, "", "r")));
        let column = found(&[(Schema, "s"), (Table, "t"), (Column, "c")]);
        let table = Segment::new(Table, "t");
        assert_eq!(column, Some(ObjectRef::new(Column, "s", "c").under(table)));
    }
}
