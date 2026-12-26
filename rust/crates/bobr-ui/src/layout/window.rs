use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::command::{Command, CommandItem, CommandState};
use gpui_kit::component::dock::{
    DockArea, DockEvent, DockLayout, DockPlacement, DockSkin, PanelStyle, panel_handle,
};
use gpui_kit::component::menu::AppMenuBar;
use gpui_kit::component::{ActiveTheme as _, ThemeMode, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    App, Bounds, Context, Entity, FocusHandle, Focusable, PathPromptOptions, Pixels, Subscription,
    Task, WeakEntity, Window, div, point, px, size,
};
use serde_json::{Value, json};

mod analyze;
mod console;
mod generate;
mod history;
mod monitor;
pub(crate) mod save;
mod settings;
mod sql_commands;
mod transfer;
mod virtual_table;

use super::commands::*;
use super::data::{Appearance, Data, LAYOUT_VERSION, Settings};
use super::panels::*;
use super::status::status_line;
use super::toolbar::{Session, toolbar};
use super::value::ValuePanel;
use crate::admin::{AdminPanel, PgAdmin};
use crate::dashboard::{
    Sets as Dashboards,
    view::{DashboardPanel, Place},
};
use crate::debug::{DebugPanel, PgDebug};
use crate::erd;
use crate::extensions::{self, ExtensionsView};
use crate::git::GitView;
use crate::i18n::{self, tr};
use crate::navigator;
use crate::objects::{self, ObjectPanel, ObjectRef};
use crate::results::panels::Area;
use crate::settings::model::{NAVIGATOR_REFRESH_EDITORS, Scope};
use crate::tasks::saved::{Action, Store, Task as SavedTask};
use crate::tasks::{DumpPanel, DumpView, Kind, PgPrograms};
use crate::tasks::{For, Saver, TasksPanel, TasksView};
use crate::theme;
use crate::transfer::export::ExportForm;
use crate::transfer::import::ImportForm;

/// The default size of the left column and of its lower part, as in the DBeaver perspective.
const LEFT_SHARE: f32 = 0.25;
const LOWER_SHARE: f32 = 0.3;

pub struct MainWindow {
    area: Entity<DockArea>,
    menu_bar: Entity<AppMenuBar>,
    focus: FocusHandle,
    settings: Settings,
    session: Session,
    console: console::Console,
    monitor: monitor::Monitor,
    _watch: Task<()>,
    save_layout: Option<Task<()>>,
    /// The tabs of database objects which were opened.
    objects: Vec<WeakEntity<ObjectPanel>>,
    diagrams: Vec<WeakEntity<erd::view::DiagramPanel>>,
    exporting: Option<WeakEntity<ExportForm>>,
    importing: Option<WeakEntity<ImportForm>>,
    admin: Vec<WeakEntity<AdminPanel>>,
    tasks: Option<WeakEntity<TasksPanel>>,
    /// The debuggers by connection and function.
    debuggers: Vec<((u64, ObjectRef), WeakEntity<DebugPanel>)>,
    dashboards: Vec<WeakEntity<DashboardPanel>>,
    /// The tabs of backups and restores, with the generation of their connection.
    tools: Vec<(u64, WeakEntity<DumpPanel>)>,
    /// Set while the scripts follow the connection chosen in the navigator.
    navigator_sync: Option<Subscription>,
    _subscriptions: Vec<Subscription>,
}

impl MainWindow {
    /// The window of the workspace in `data`, as it was left.
    pub fn new(data: Data, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let java = crate::connection::Java::from_environment(data.root());
        let data = Rc::new(data);
        let settings = data.settings();
        apply(&settings, window, cx);
        cx.set_global(Shared {
            data: data.clone(),
            editors: Vec::new(),
            active: None,
            log: Vec::new(),
        });
        let this = cx.weak_entity();
        cx.set_global(Requests(Rc::new(move |request, window, cx| {
            let this = this.clone();
            // Later, because the request comes from inside an update of the dock
            window.defer(cx, move |window, cx| {
                _ = this.update(cx, |this, cx| match request {
                    Request::Open(source) => this.open(source, window, cx),
                    Request::Close(editor) => this.close(editor, window, cx),
                    Request::Connect { project, id } => this.connect_to(&project, &id, window, cx),
                    Request::Disconnect { project, id } => {
                        this.disconnect_of(&project, &id, window, cx)
                    }
                    Request::Object(object) => this.show_object(object, window, cx),
                    Request::Sql(sql) => this.open_sql(sql, window, cx),
                    Request::Generate(what, objects) => {
                        this.generate_sql(what, objects, window, cx)
                    }
                    Request::Diagram {
                        database,
                        schema,
                        tables,
                    } => this.show_diagram(database, schema, tables, window, cx),
                    Request::Diagrams { database, chosen } => {
                        this.list_diagrams(database, chosen, window, cx)
                    }
                    Request::OwnDiagram {
                        database,
                        name,
                        file,
                    } => {
                        let Some(active) = crate::connection::active(cx) else {
                            return;
                        };
                        let target = erd::view::Target {
                            title: name,
                            connection: active.id.clone(),
                            database,
                            schema: String::new(),
                            tables: None,
                            file,
                        };
                        this.open_diagram(target, window, cx);
                    }
                    Request::Transfer { object, into } => {
                        this.transfer_table(object, into, window, cx)
                    }
                    Request::Tool {
                        project,
                        id,
                        database,
                        restore,
                        file,
                    } => {
                        let kind = if restore { Kind::Restore } else { Kind::Backup };
                        this.show_tool(&project, &id, database, kind, file, window, cx)
                    }
                    Request::Dashboard { project, id } => {
                        this.show_dashboard(&project, &id, None, window, cx)
                    }
                    Request::Tasks { project, id } => this.show_tasks(&project, &id, window, cx),
                    Request::Tools {
                        project,
                        id,
                        objects,
                    } => this.show_tools(&project, &id, objects, window, cx),
                    Request::Debug(object) => this.show_debugger(object, window, cx),
                    Request::Sessions { project, id } => {
                        this.show_sessions(&project, &id, window, cx)
                    }
                    // It reads DDL on the sessions of the connections, as the properties do
                    Request::Compare(targets) => {
                        if !this.busy(window, cx) {
                            let data = cx.global::<Shared>().data.root().to_owned();
                            objects::compare::show(targets, data, window, cx);
                        }
                    }
                });
            });
        })));
        set_menus(cx);
        let menu_bar = AppMenuBar::new(cx);

        let (area, skin) = DockSkin::dock_area("main", Some(LAYOUT_VERSION), window, cx);
        skin.set_panel_style(PanelStyle::TabBar, cx);
        area.update(cx, |area, cx| area.set_center_emptiable(true, window, cx));

        let subscriptions = vec![
            cx.subscribe_in(&area, window, |this, _, event, _, cx| {
                if matches!(event, DockEvent::LayoutChanged) {
                    this.layout_changed(cx);
                }
            }),
            cx.observe_global::<Area>(|this, cx| this.layout_changed(cx)),
            cx.observe_window_appearance(window, |this, window, cx| {
                if this.settings.appearance == Appearance::System {
                    apply(&this.settings, window, cx);
                }
            }),
        ];
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        let mut this = Self {
            area,
            menu_bar,
            focus,
            settings,
            session: Session::default(),
            console: console::Console::new(java),
            monitor: monitor::Monitor::default(),
            _watch: Self::watch(window, cx),
            save_layout: None,
            objects: Vec::new(),
            diagrams: Vec::new(),
            exporting: None,
            importing: None,
            admin: Vec::new(),
            debuggers: Vec::new(),
            tasks: None,
            dashboards: Vec::new(),
            tools: Vec::new(),
            navigator_sync: None,
            _subscriptions: subscriptions,
        };
        this.restore_layout(window, cx);

        let weak = cx.weak_entity();
        window.on_window_should_close(cx, move |window, cx| {
            weak.update(cx, |this, cx| this.may_close(window, cx))
                .unwrap_or(true)
        });
        this
    }

    fn data(cx: &App) -> Rc<Data> {
        cx.global::<Shared>().data.clone()
    }

    /// The editors in the dock, in the order they were created.
    pub fn editors(cx: &App) -> Vec<Entity<EditorPanel>> {
        cx.global::<Shared>()
            .editors
            .iter()
            .filter_map(WeakEntity::upgrade)
            .collect()
    }

    /// The editor which the commands act on.
    pub fn active_editor(cx: &App) -> Option<Entity<EditorPanel>> {
        cx.global::<Shared>().active.as_ref()?.upgrade()
    }

    pub fn dock(&self) -> &Entity<DockArea> {
        &self.area
    }

    fn restore_layout(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let data = Self::data(cx);
        let saved = data.layout();
        if let Some(layout) = &saved {
            cx.set_global(Area::from_json(&layout["resultPanels"]));
            cx.set_global(Dashboards::from_json(&layout["dashboard"]));
        }
        let loaded = saved
            .as_ref()
            .and_then(|layout| serde_json::from_value(layout["dock"].clone()).ok())
            .filter(|state: &gpui_kit::component::dock::DockAreaState| {
                state.version == Some(LAYOUT_VERSION)
            })
            .is_some_and(|state| {
                self.area
                    .update(cx, |area, cx| area.load(state, window, cx))
                    .is_ok()
            });
        if !loaded {
            if saved.is_some() {
                self.log(tr("layout.broken"), cx);
            }
            self.default_layout(window, cx);
            // The tabs which were open in the imported workspace
            for tab in data.store.tabs().unwrap_or_default() {
                let source = Source::Script {
                    project: tab.project,
                    path: tab.path,
                };
                self.open(source, window, cx);
            }
        }
        self.reopen_unsaved(window, cx);
    }

    /// Unsaved text which no restored tab holds, for example after a broken layout.
    fn reopen_unsaved(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let data = Self::data(cx);
        let Ok((buffers, broken)) = data.store.recovered() else {
            return;
        };
        for path in broken {
            self.log(format!("{}: {}", tr("error.recovery"), path.display()), cx);
        }
        let held: Vec<Value> = Self::editors(cx)
            .iter()
            .map(|editor| editor.read(cx).buffer.clone().into())
            .collect();
        for buffer in buffers {
            if held.iter().any(|id| id.as_str() == Some(&buffer.id)) {
                continue;
            }
            let info = if !buffer.project.is_empty() {
                json!({"source": "script", "project": buffer.project, "path": buffer.path})
            } else if !buffer.path.is_empty() {
                json!({"source": "file", "path": buffer.path})
            } else {
                json!({"source": "new", "number": self.next_number(cx)})
            };
            let mut info = info;
            info["buffer"] = buffer.id.into();
            let editor = cx.new(|cx| EditorPanel::restore(&info, window, cx));
            self.add(editor, window, cx);
        }
    }

    fn default_layout(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let viewport = window.viewport_size();
        let upper = DockLayout::tabs()
            .panel_view(navigator::panel(NAVIGATOR, window, cx), cx)
            .panel_view(navigator::panel(PROJECTS, window, cx), cx);
        let lower = DockLayout::tabs().panel_view(navigator::panel(SCRIPTS, window, cx), cx);
        let left = DockLayout::v_split()
            .child(upper, None)
            .child(lower, Some(viewport.height * LOWER_SHARE));
        // Editors which are open stay open
        let editors = Self::editors(cx);
        let mut center = DockLayout::tabs();
        for editor in editors {
            center = center.panel_view(panel_handle(editor), cx);
        }
        self.area.update(cx, |area, cx| {
            area.set_center(center, window, cx);
            area.set_dock(DockPlacement::Left, left, window, cx);
            area.remove_dock(DockPlacement::Bottom, window, cx);
            area.remove_dock(DockPlacement::Right, window, cx);
            area.set_dock_size(DockPlacement::Left, viewport.width * LEFT_SHARE, window, cx);
            if !area.is_dock_open(DockPlacement::Left) {
                area.toggle_dock(DockPlacement::Left, window, cx);
            }
        });
    }

    fn layout_changed(&mut self, cx: &mut Context<Self>) {
        self.save_layout = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(1)).await;
            _ = this.update(cx, |this, cx| this.write_layout(None, cx));
        }));
        cx.notify();
    }

    fn write_layout(&mut self, window: Option<Bounds<Pixels>>, cx: &mut Context<Self>) {
        let data = Self::data(cx);
        let dock = serde_json::to_value(self.area.read(cx).dump(cx)).unwrap_or_default();
        let mut layout = data.layout().filter(Value::is_object).unwrap_or(json!({}));
        layout["dock"] = dock;
        layout["resultPanels"] = Area::get(cx).to_json();
        layout["dashboard"] = Dashboards::get(cx).to_json();
        if let Some(bounds) = window {
            layout["window"] = json!([
                f32::from(bounds.origin.x),
                f32::from(bounds.origin.y),
                f32::from(bounds.size.width),
                f32::from(bounds.size.height),
            ]);
        }
        if let Err(error) = data.save_layout(&layout) {
            self.log(error.to_string(), cx);
        }
    }

    /// Keeps unsaved text and the layout for the next start.
    pub fn persist(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for editor in Self::editors(cx) {
            editor.update(cx, |editor, cx| editor.flush(cx));
        }
        self.write_layout(Some(window.bounds()), cx);
    }

    /// Where the window was, if it is still on a screen. A window saved on a monitor which was
    /// disconnected opens in the middle of the first one.
    pub fn saved_bounds(data: &Data, cx: &App) -> Bounds<Pixels> {
        let saved = data.layout().and_then(|layout| {
            let values: Vec<f32> = serde_json::from_value(layout["window"].clone()).ok()?;
            let [x, y, width, height] = values.try_into().ok()?;
            (width >= 200. && height >= 150.).then(|| Bounds {
                origin: point(px(x), px(y)),
                size: size(px(width), px(height)),
            })
        });
        match saved {
            Some(bounds) if cx.displays().iter().any(|d| d.bounds().intersects(&bounds)) => bounds,
            Some(bounds) => Bounds::centered(None, bounds.size, cx),
            None => Bounds::centered(None, size(px(1200.), px(800.)), cx),
        }
    }

    fn unsaved(cx: &App) -> usize {
        Self::editors(cx)
            .iter()
            .filter(|e| e.read(cx).dirty)
            .count()
    }

    /// Whether the window may close now. With unsaved text it asks first.
    fn may_close(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        self.persist(window, cx);
        // An open transaction would be rolled back with the worker
        let pending = self.console.pending() > 0;
        let rows = self.console.unsaved(cx);
        if Self::unsaved(cx) == 0 && !pending && !rows {
            return true;
        }
        if !window.has_active_dialog(cx) {
            let text = if rows {
                "console.quit_rows"
            } else if pending {
                "console.quit_transaction"
            } else {
                "quit.text"
            };
            window.open_alert_dialog(cx, move |alert, _, _| {
                alert
                    .title(tr("quit.title"))
                    .description(tr(text))
                    .ok_text(tr("command.quit"))
                    .show_cancel(true)
                    .on_ok(|_, _, cx| {
                        cx.quit();
                        true
                    })
            });
        }
        false
    }

    fn log(&mut self, message: String, cx: &mut Context<Self>) {
        cx.global_mut::<Shared>().log.push(message);
        cx.notify();
    }

    fn report(&mut self, message: String, window: &mut Window, cx: &mut Context<Self>) {
        window.push_notification(message.clone(), cx);
        self.log(message, cx);
    }

    fn add(&mut self, editor: Entity<EditorPanel>, window: &mut Window, cx: &mut Context<Self>) {
        let view = panel_handle(editor.clone());
        let id = view.panel_id(cx);
        self.area.update(cx, |area, cx| {
            area.add_panel_view(view, DockPlacement::Center, None, window, cx);
            area.select_panel(id, window, cx);
        });
        let weak = editor.downgrade();
        cx.global_mut::<Shared>().active = Some(weak);
        editor.focus_handle(cx).focus(window, cx);
        cx.observe(&editor, |_, _, cx| cx.notify()).detach();
    }

    /// Shows the editor of `source`, opening one if there is none.
    pub fn open(&mut self, source: Source, window: &mut Window, cx: &mut Context<Self>) {
        // a saved set of dashboards is a file of the project which is no text to edit
        if let Source::Script { project, path } = &source
            && Path::new(path)
                .extension()
                .is_some_and(|e| e == crate::dashboard::EXTENSION)
        {
            let file = Self::data(cx)
                .root()
                .join("workspace/projects")
                .join(project)
                .join(path);
            return match crate::dashboard::view::read_file(&file) {
                Ok((id, _)) => self.show_dashboard(project, &id, Some(file), window, cx),
                Err(error) => self.report(format!("{path}: {error}"), window, cx),
            };
        }
        let open = Self::editors(cx)
            .into_iter()
            .find(|editor| editor.read(cx).source == source);
        if let Some(editor) = open {
            cx.global_mut::<Shared>().active = Some(editor.downgrade());
            let view = panel_handle(editor.clone());
            let id = view.panel_id(cx);
            self.area
                .update(cx, |area, cx| area.select_panel(id, window, cx));
            editor.focus_handle(cx).focus(window, cx);
            editor.update(cx, |editor, cx| editor.follow(cx));
            return;
        }
        let editor = cx.new(|cx| EditorPanel::new(source, window, cx));
        self.add(editor, window, cx);
    }

    /// One tab of sessions and locks for each open connection.
    fn show_dashboard(
        &mut self,
        project: &str,
        id: &str,
        file: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(active) = Self::open_postgresql(project, id, cx) else {
            // a saved set names its connection, which the user has not opened
            if file.is_some() {
                self.report(tr("objects.disconnected"), window, cx);
            }
            return;
        };
        let generation = active.generation;
        let place = match file {
            Some(file) => Place::File(file),
            None => Place::Connection(format!("{project}/{id}")),
        };
        let folder = Self::data(cx)
            .root()
            .join("workspace/projects")
            .join(project)
            .join("Dashboards");
        let id = id.to_owned();
        self.dashboards.retain(|panel| panel.upgrade().is_some());
        let open = self
            .dashboards
            .iter()
            .filter_map(WeakEntity::upgrade)
            .find(|panel| {
                let panel = panel.read(cx);
                panel.generation() == Some(generation) && *panel.place() == place
            });
        if let Some(panel) = open {
            self.select_panel(panel_handle(panel), window, cx);
            return;
        }
        let from = active.clone();
        let session = cx.background_spawn(async move { from.monitor_session() });
        cx.spawn_in(window, async move |this, cx| {
            let session = session.await;
            _ = this.update_in(cx, |this, window, cx| match session {
                Ok(session) => {
                    let source = objects::pg::PgSource::new(
                        active.worker.clone(),
                        session,
                        Duration::from_secs(60),
                    );
                    let load: erd::view::Load = Arc::new(move |sql| {
                        source
                            .rows(sql.to_owned())
                            .map_err(|error| error.to_string())
                    });
                    let panel = cx.new(|cx| {
                        let mut panel = DashboardPanel::new(load, generation, place, cx);
                        panel.saves_to(folder, id);
                        panel
                    });
                    this.dashboards.push(panel.downgrade());
                    let view = panel_handle(panel);
                    this.area.update(cx, |area, cx| {
                        area.add_panel_view(view.clone(), DockPlacement::Center, None, window, cx);
                    });
                    this.select_panel(view, window, cx);
                }
                Err(message) => this.report(message, window, cx),
            });
        })
        .detach();
    }

    /// One tab for each function, so that opening it again does not lose where it stands.
    fn show_debugger(&mut self, object: ObjectRef, window: &mut Window, cx: &mut Context<Self>) {
        let Some(active) = crate::connection::active(cx) else {
            return;
        };
        self.debuggers
            .retain(|(_, panel)| panel.upgrade().is_some());
        let key = (active.generation, object);
        let open = self.debuggers.iter().find(|(open, _)| *open == key);
        let panel = match open.and_then(|(_, panel)| panel.upgrade()) {
            Some(panel) => panel,
            None => {
                let object = &key.1;
                let source = Arc::new(PgDebug::new(
                    active.clone(),
                    object.database.clone(),
                    object.schema.clone(),
                    object.name.clone(),
                ));
                let panel =
                    cx.new(|cx| DebugPanel::new(source, &object.schema, &object.name, window, cx));
                let view = panel_handle(panel.clone());
                self.area.update(cx, |area, cx| {
                    area.add_panel_view(view, DockPlacement::Center, None, window, cx);
                });
                self.debuggers.push((key, panel.downgrade()));
                panel
            }
        };
        self.select_panel(panel_handle(panel), window, cx);
    }

    fn show_sessions(
        &mut self,
        project: &str,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(active) = Self::open_postgresql(project, id, cx) else {
            return;
        };
        let generation = active.generation;
        self.admin.retain(|panel| panel.upgrade().is_some());
        let open = self
            .admin
            .iter()
            .filter_map(WeakEntity::upgrade)
            .find(|panel| {
                let view = panel.read(cx).view();
                view.is_some_and(|view| view.read(cx).generation() == Some(generation))
            });
        if let Some(panel) = open {
            self.select_panel(panel_handle(panel), window, cx);
            return;
        }
        let from = active.clone();
        let session = cx.background_spawn(async move { from.monitor_session() });
        cx.spawn_in(window, async move |this, cx| {
            let session = session.await;
            _ = this.update_in(cx, |this, window, cx| match session {
                Ok(session) => {
                    let source = Arc::new(PgAdmin::new(active.worker.clone(), session));
                    let panel = cx.new(|cx| AdminPanel::new(source, Some(generation), window, cx));
                    this.admin.push(panel.downgrade());
                    let view = panel_handle(panel);
                    this.area.update(cx, |area, cx| {
                        area.add_panel_view(view.clone(), DockPlacement::Center, None, window, cx);
                    });
                    this.select_panel(view, window, cx);
                }
                Err(message) => this.report(message, window, cx),
            });
        })
        .detach();
    }

    /// One tab for each database and kind of job, so that opening it again starts nothing.
    #[allow(clippy::too_many_arguments)]
    fn show_tool(
        &mut self,
        project: &str,
        id: &str,
        database: Option<String>,
        kind: Kind,
        file: Option<std::path::PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(active) = Self::open_postgresql(project, id, cx) else {
            return;
        };
        let generation = active.generation;
        let database = database.unwrap_or_else(|| active.database());
        self.tools.retain(|(_, panel)| panel.upgrade().is_some());
        let open = self
            .tools
            .iter()
            .filter(|(of, _)| *of == generation)
            .filter_map(|(_, panel)| panel.upgrade())
            .find(|panel| {
                let view = panel.read(cx).view().cloned();
                view.is_some_and(|view| {
                    let view = view.read(cx);
                    view.kind() == kind && view.database() == database
                })
            });
        if let Some(panel) = open {
            let view = panel.read(cx).view().cloned();
            if let (Some(file), Some(view)) = (&file, view) {
                view.update(cx, |view, cx| {
                    view.set_file(&file.display().to_string(), window, cx)
                });
            }
            self.select_panel(panel_handle(panel), window, cx);
            return;
        }
        let server = match active.server() {
            Ok(server) => server,
            Err(message) => return self.report(message, window, cx),
        };
        let from = active.clone();
        let session = cx.background_spawn(async move { from.monitor_session() });
        cx.spawn_in(window, async move |this, cx| {
            let session = session.await;
            _ = this.update_in(cx, |this, window, cx| match session {
                Ok(session) => {
                    let name = server.name();
                    let programs = PgPrograms::new(active.worker.clone(), session, server);
                    let saver = task_saver(&active, &database, cx);
                    let view = cx.new(|cx| {
                        DumpView::new(kind, database, name, Arc::new(programs), window, cx)
                    });
                    view.update(cx, |view, cx| view.set_saver(saver, cx));
                    if let Some(file) = &file {
                        view.update(cx, |view, cx| {
                            view.set_file(&file.display().to_string(), window, cx)
                        });
                    }
                    let panel = cx.new(|cx| DumpPanel::new(view, cx));
                    this.tools.push((generation, panel.downgrade()));
                    let view = panel_handle(panel);
                    this.area.update(cx, |area, cx| {
                        area.add_panel_view(view.clone(), DockPlacement::Center, None, window, cx);
                    });
                    this.select_panel(view, window, cx);
                }
                Err(message) => this.report(message, window, cx),
            });
        })
        .detach();
    }

    /// One tab of saved tasks; a new task of a script is made for the connection it was opened on.
    fn show_tools(
        &mut self,
        project: &str,
        id: &str,
        objects: Vec<ObjectRef>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(active) = Self::open_postgresql(project, id, cx) else {
            return;
        };
        // a task is one script on one session
        let database = |object: &ObjectRef| match object.kind {
            bobr_catalog::ObjectKind::Database => Some(object.name.clone()),
            _ => object.database.clone(),
        };
        let first = objects.first().map(&database);
        let one = objects.iter().all(|object| Some(database(object)) == first);
        let keep = one.then(|| statement_saver(&active, first.flatten().as_deref(), cx));
        objects::tools::show(active, objects, keep, window, cx);
    }

    fn show_tasks(&mut self, project: &str, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(active) = Self::open_postgresql(project, id, cx) else {
            return;
        };
        let chosen = For {
            project: active.project.clone(),
            id: active.id.clone(),
            name: active.name.clone(),
        };
        let open = self.tasks.as_ref().and_then(WeakEntity::upgrade);
        let panel = match open.filter(|panel| panel.read(cx).view().is_some()) {
            Some(panel) => {
                if let Some(view) = panel.read(cx).view().cloned() {
                    view.update(cx, |view, cx| view.choose(chosen, cx));
                }
                panel
            }
            None => {
                let store = Store::new(cx.global::<Shared>().data.root());
                let view = cx.new(|cx| TasksView::new(store, chosen, window, cx));
                let panel = cx.new(|cx| TasksPanel::new(view, cx));
                self.tasks = Some(panel.downgrade());
                let view = panel_handle(panel.clone());
                self.area.update(cx, |area, cx| {
                    area.add_panel_view(view, DockPlacement::Center, None, window, cx);
                });
                panel
            }
        };
        self.select_panel(panel_handle(panel), window, cx);
    }

    fn open_postgresql(
        project: &str,
        id: &str,
        cx: &mut Context<Self>,
    ) -> Option<Arc<crate::connection::Active>> {
        let connections = crate::connection::global(cx);
        connections
            .read(cx)
            .all()
            .iter()
            .find(|open| open.project == project && open.id == id)
            .filter(|open| open.driver.provider == bobr_providers::pg::ID)
            .cloned()
    }

    fn select_panel(
        &mut self,
        view: Arc<dyn gpui_kit::component::dock::BasePanelView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let id = view.panel_id(cx);
        self.area
            .update(cx, |area, cx| area.select_panel(id, window, cx));
    }

    /// The properties of an object of the active connection. It reads DDL on the same session,
    /// which changes the search path for a moment, so a statement must not be running.
    fn show_object(&mut self, object: ObjectRef, window: &mut Window, cx: &mut Context<Self>) {
        let Some(active) = crate::connection::active(cx) else {
            return;
        };
        if self.busy(window, cx) {
            return;
        }
        // another database has a session of its own, which may still have to be opened
        let database = object.database.clone();
        let from = active.clone();
        let session = cx.background_spawn(async move { from.session_of(database.as_deref()) });
        cx.spawn_in(window, async move |this, cx| {
            let session = session.await;
            _ = this.update_in(cx, |this, window, cx| match session {
                Ok(session) => {
                    let source = Arc::new(objects::pg::PgSource::new(
                        active.worker.clone(),
                        session,
                        Duration::from_secs(60),
                    ));
                    let keep = statement_saver(&active, object.database.as_deref(), cx);
                    let panel = this.open_object(object, source, window, cx);
                    if let Some(view) = panel.read(cx).view().cloned() {
                        view.update(cx, |view, _| view.set_keep(keep));
                    }
                }
                Err(message) => this.report(message, window, cx),
            });
        })
        .detach();
    }

    /// The ER diagram of a schema or of selected tables of the active connection.
    fn show_diagram(
        &mut self,
        database: Option<String>,
        schema: String,
        tables: Option<Vec<String>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(active) = crate::connection::active(cx) else {
            return;
        };
        let root = Self::data(cx).root().to_owned();
        let target = erd::view::Target {
            title: match &tables {
                Some(names) => format!("{schema}: {}", names.join(", ")),
                None => schema.clone(),
            },
            connection: active.id.clone(),
            file: erd::model::file(&root, &active.id, database.as_deref(), &schema),
            database,
            schema,
            tables,
        };
        self.open_diagram(target, window, cx);
    }

    /// Opens a diagram, or shows the tab which already has it. Like the properties it reads
    /// on the main session of its database.
    fn open_diagram(
        &mut self,
        target: erd::view::Target,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(active) = crate::connection::active(cx) else {
            return;
        };
        if self.busy(window, cx) {
            return;
        }
        self.diagrams.retain(|panel| panel.upgrade().is_some());
        let open = self
            .diagrams
            .iter()
            .filter_map(WeakEntity::upgrade)
            .find(|panel| panel.read(cx).target() == Some(&target));
        if let Some(panel) = open {
            let view = panel_handle(panel).panel_id(cx);
            self.area
                .update(cx, |area, cx| area.select_panel(view, window, cx));
            return;
        }
        let from = active.clone();
        let database = target.database.clone();
        let session = cx.background_spawn(async move { from.session_of(database.as_deref()) });
        cx.spawn_in(window, async move |this, cx| {
            let session = session.await;
            _ = this.update_in(cx, |this, window, cx| match session {
                Ok(session) => {
                    let source = objects::pg::PgSource::new(
                        active.worker.clone(),
                        session,
                        Duration::from_secs(60),
                    );
                    let load: erd::view::Load = Arc::new(move |sql| {
                        source
                            .rows(sql.to_owned())
                            .map_err(|error| error.to_string())
                    });
                    let panel = cx.new(|cx| erd::view::DiagramPanel::new(target, load, cx));
                    this.diagrams.push(panel.downgrade());
                    let view = panel_handle(panel);
                    let id = view.panel_id(cx);
                    this.area.update(cx, |area, cx| {
                        area.add_panel_view(view, DockPlacement::Center, None, window, cx);
                        area.select_panel(id, window, cx);
                    });
                }
                Err(message) => this.report(message, window, cx),
            });
        })
        .detach();
    }

    /// A `.erd` file of DBeaver: it becomes a diagram of the user's own of the active
    /// connection, which is then opened. The file stays as it is.
    fn open_erd(&mut self, path: &std::path::Path, window: &mut Window, cx: &mut Context<Self>) {
        let Some(active) = crate::connection::active(cx) else {
            return self.report(tr("objects.disconnected"), window, cx);
        };
        let root = Self::data(cx).root().to_owned();
        let name = path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        let file = erd::doc::own_file(&root, &active.id, &name);
        // opening it again shows the diagram with what was changed since
        if !file.exists() {
            let stored = std::fs::read_to_string(path)
                .map_err(|error| error.to_string())
                .and_then(|text| erd::export::read_erd(&text))
                .and_then(|mut state| {
                    state.name = Some(name.clone());
                    state.store(&file)
                });
            if let Err(error) = stored {
                return self.report(format!("{}: {error}", path.display()), window, cx);
            }
        }
        let target = erd::view::Target {
            title: name,
            connection: active.id.clone(),
            database: None,
            schema: String::new(),
            tables: None,
            file,
        };
        self.open_diagram(target, window, cx);
    }

    /// The list of the diagrams of the user's own of the active connection.
    fn list_diagrams(
        &mut self,
        database: Option<String>,
        chosen: Vec<(String, String)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(active) = crate::connection::active(cx) else {
            return;
        };
        let root = Self::data(cx).root().to_owned();
        let list = cx
            .new(|cx| erd::list::DiagramList::new(&root, &active.id, database, chosen, window, cx));
        let title = tr("navigator.diagrams");
        window.open_dialog(cx, move |dialog, _, _| {
            dialog.title(title.clone()).child(list.clone())
        });
    }

    /// The database objects whose properties windows are open.
    pub fn shown_objects(&self, cx: &App) -> Vec<ObjectRef> {
        let panels = self.objects.iter().filter_map(WeakEntity::upgrade);
        panels
            .filter_map(|panel| Some(panel.read(cx).view()?.read(cx).object().clone()))
            .collect()
    }

    /// Shows the properties window of a database object, opening one if there is none.
    pub fn open_object(
        &mut self,
        object: ObjectRef,
        source: Arc<dyn objects::Source>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<ObjectPanel> {
        self.objects.retain(|panel| panel.upgrade().is_some());
        let data = Self::data(cx);
        let open = self
            .objects
            .iter()
            .filter_map(WeakEntity::upgrade)
            .find(|panel| {
                let view = panel.read(cx).view();
                view.is_some_and(|view| *view.read(cx).object() == object)
            });
        let refresh = data
            .values()
            .effective(&Scope::Global, NAVIGATOR_REFRESH_EDITORS)
            == true;
        let panel = match open {
            Some(panel) => {
                if refresh && let Some(view) = panel.read(cx).view().cloned() {
                    view.update(cx, |view, cx| view.refresh(window, cx));
                }
                panel
            }
            None => {
                let panel = cx.new(|cx| ObjectPanel::new(object, source, window, cx));
                self.objects.push(panel.downgrade());
                let view = panel_handle(panel.clone());
                self.area.update(cx, |area, cx| {
                    area.add_panel_view(view, DockPlacement::Center, None, window, cx);
                });
                panel
            }
        };
        let id = panel_handle(panel.clone()).panel_id(cx);
        self.area
            .update(cx, |area, cx| area.select_panel(id, window, cx));
        panel.focus_handle(cx).focus(window, cx);
        panel
    }

    /// Opens a file given by its path.
    pub fn open_file(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let path = std::path::absolute(&path).unwrap_or(path);
        if path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("erd"))
        {
            return self.open_erd(&path, window, cx);
        }
        match std::fs::read(&path).map(String::from_utf8) {
            Ok(Ok(_)) => self.open(Source::File(path), window, cx),
            Ok(Err(_)) => self.report(
                format!("{}: {}", tr("error.not_utf8"), path.display()),
                window,
                cx,
            ),
            Err(error) => self.report(format!("{}: {error}", path.display()), window, cx),
        }
    }

    fn next_number(&self, cx: &App) -> usize {
        Self::editors(cx)
            .iter()
            .filter_map(|editor| match editor.read(cx).source {
                Source::New(n) => Some(n),
                _ => None,
            })
            .max()
            .unwrap_or(0)
            + 1
    }

    fn new_script(&mut self, _: &NewScript, window: &mut Window, cx: &mut Context<Self>) {
        let number = self.next_number(cx);
        self.open(Source::New(number), window, cx);
    }

    fn choose_file(&mut self, _: &OpenFile, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: None,
        });
        cx.spawn_in(window, async move |this, cx| {
            let chosen = paths.await;
            _ = this.update_in(cx, |this, window, cx| match chosen {
                Ok(Ok(Some(paths))) => {
                    for path in paths {
                        this.open_file(path, window, cx);
                    }
                }
                Ok(Err(error)) => this.report(error.to_string(), window, cx),
                _ => {}
            });
        })
        .detach();
    }

    fn save(
        &mut self,
        editor: Entity<EditorPanel>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        match editor.update(cx, |editor, cx| editor.save(false, cx)) {
            Ok(()) => true,
            Err(SaveError::Failed(message)) => {
                self.report(message, window, cx);
                false
            }
            Err(SaveError::Changed) => {
                window.open_alert_dialog(cx, move |alert, _, _| {
                    let editor = editor.clone();
                    alert
                        .title(tr("changed.title"))
                        .description(tr("changed.text"))
                        .ok_text(tr("changed.overwrite"))
                        .show_cancel(true)
                        .on_ok(move |_, window, cx| {
                            if let Err(SaveError::Failed(message)) =
                                editor.update(cx, |editor, cx| editor.save(true, cx))
                            {
                                window.push_notification(message, cx);
                            }
                            true
                        })
                });
                false
            }
        }
    }

    fn save_active(&mut self, _: &Save, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(editor) = Self::active_editor(cx) {
            self.save(editor, window, cx);
        }
    }

    fn remove(&mut self, editor: Entity<EditorPanel>, window: &mut Window, cx: &mut Context<Self>) {
        editor.update(cx, |editor, cx| editor.discard(cx));
        self.area
            .update(cx, |area, cx| area.remove_panel(editor, window, cx));
        // The dock moves the focus within a group, not to another one when a group disappears
        if Self::active_editor(cx).is_none() {
            match Self::editors(cx).pop() {
                Some(next) => self.open(next.read(cx).source.clone(), window, cx),
                None => self.focus.focus(window, cx),
            }
        }
        cx.notify();
    }

    /// Closes a tab. With unsaved text the user chooses to save it, give it up or keep the tab.
    pub fn close(
        &mut self,
        editor: WeakEntity<EditorPanel>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(editor) = editor.upgrade() else {
            return;
        };
        // Changes of a result would be lost with its tab
        if editor.read(cx).unsaved_results(cx) {
            self.report(tr("console.unsaved_rows"), window, cx);
            return;
        }
        if !editor.read(cx).dirty {
            self.remove(editor, window, cx);
            return;
        }
        let this = cx.weak_entity();
        let name = editor.read(cx).source.location();
        window.open_dialog(cx, move |dialog, _, _| {
            let button = |id: &'static str, key: &str| Button::new(id).label(tr(key));
            let (save_this, save_editor) = (this.clone(), editor.clone());
            let (drop_this, drop_editor) = (this.clone(), editor.clone());
            dialog
                .title(tr("close.title"))
                .child(v_flex().gap_2().child(name.clone()).child(tr("close.text")))
                .footer(
                    h_flex()
                        .gap_2()
                        .justify_end()
                        .child(button("save", "command.save").primary().on_click(
                            move |_, window, cx| {
                                window.close_dialog(cx);
                                _ = save_this.update(cx, |this, cx| {
                                    if this.save(save_editor.clone(), window, cx) {
                                        this.remove(save_editor.clone(), window, cx);
                                    }
                                });
                            },
                        ))
                        .child(
                            button("discard", "close.discard").on_click(move |_, window, cx| {
                                window.close_dialog(cx);
                                _ = drop_this.update(cx, |this, cx| {
                                    this.remove(drop_editor.clone(), window, cx)
                                });
                            }),
                        )
                        .child(
                            button("cancel", "button.cancel")
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        ),
                )
        });
    }

    fn close_tab(&mut self, _: &CloseTab, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(editor) = Self::active_editor(cx) {
            self.close(editor.downgrade(), window, cx);
        }
    }

    /// Closes every tab which is not pinned, has nothing unsaved and is not `keep`. Tabs with
    /// unsaved text stay open.
    fn close_many(
        &mut self,
        keep: Option<Entity<EditorPanel>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        for editor in Self::editors(cx) {
            let state = editor.read(cx);
            if Some(&editor) != keep.as_ref()
                && !state.pinned
                && !state.dirty
                && !state.unsaved_results(cx)
            {
                self.remove(editor, window, cx);
            }
        }
        if Self::unsaved(cx) > 0 {
            self.report(tr("close.kept"), window, cx);
        }
    }

    fn close_others(&mut self, _: &CloseOthers, window: &mut Window, cx: &mut Context<Self>) {
        let keep = Self::active_editor(cx);
        self.close_many(keep, window, cx);
    }

    fn close_all(&mut self, _: &CloseAll, window: &mut Window, cx: &mut Context<Self>) {
        self.close_many(None, window, cx);
    }

    fn pin_tab(&mut self, _: &PinTab, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(editor) = Self::active_editor(cx) {
            editor.update(cx, |editor, cx| {
                editor.pinned = !editor.pinned;
                cx.notify();
            });
            self.layout_changed(cx);
        }
    }

    fn toggle_navigator(
        &mut self,
        _: &ToggleNavigator,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.area.update(cx, |area, cx| {
            area.toggle_dock(DockPlacement::Left, window, cx)
        });
        self.layout_changed(cx);
    }

    /// The area under the editors, for the log; results are under their scripts.
    fn lower(_: &mut Window, cx: &mut Context<Self>) -> DockLayout {
        let log = panel_handle(cx.new(|cx| ToolPanel::new(LOG, cx)));
        DockLayout::tabs().panel_view(log, cx)
    }

    /// Hides or shows the lower area.
    fn toggle_log(&mut self, _: &ToggleLog, window: &mut Window, cx: &mut Context<Self>) {
        if self.area.read(cx).has_dock(DockPlacement::Bottom) {
            self.area.update(cx, |area, cx| {
                area.toggle_dock(DockPlacement::Bottom, window, cx)
            });
        } else {
            self.open_lower(window, cx);
        }
    }

    fn open_lower(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let height = window.viewport_size().height * LOWER_SHARE;
        let layout = Self::lower(window, cx);
        self.area.update(cx, |area, cx| {
            area.set_dock(DockPlacement::Bottom, layout, window, cx);
            area.set_dock_size(DockPlacement::Bottom, height, window, cx);
        });
    }

    /// The Value panel takes the right side.
    fn toggle_value(&mut self, _: &ToggleValue, window: &mut Window, cx: &mut Context<Self>) {
        let width = window.viewport_size().width * LEFT_SHARE;
        self.area.update(cx, |area, cx| {
            if area.has_dock(DockPlacement::Right) {
                area.remove_dock(DockPlacement::Right, window, cx);
            } else {
                let value = panel_handle(cx.new(|cx| ValuePanel::new(window, cx)));
                let layout = DockLayout::tabs().panel_view(value, cx);
                area.set_dock(DockPlacement::Right, layout, window, cx);
                area.set_dock_size(DockPlacement::Right, width, window, cx);
            }
        });
        self.layout_changed(cx);
    }

    fn reset_layout(&mut self, _: &ResetLayout, window: &mut Window, cx: &mut Context<Self>) {
        self.default_layout(window, cx);
    }

    fn command_palette(&mut self, _: &CommandPalette, window: &mut Window, cx: &mut Context<Self>) {
        let state = cx.new(|cx| CommandState::new(window, cx));
        // The commands run on what had the focus, not on the palette
        let context = window.focused(cx).unwrap_or_else(|| self.focus.clone());
        let palette = state.clone();
        let added = extensions::commands(Self::data(cx).root());
        let this = cx.weak_entity();
        window.open_dialog(cx, move |dialog, _, _| {
            let context = context.clone();
            let (added, this) = (added.clone(), this.clone());
            let items = super::commands::all()
                .into_iter()
                .map(|(title, _)| title)
                .chain(added.iter().map(|(_, _, title)| title.clone()))
                .map(|title| CommandItem::new().label(title));
            dialog.close_button(false).child(
                Command::new(&state)
                    .placeholder(tr("command.palette"))
                    .items(items)
                    .on_confirm(move |index, window, cx| {
                        window.close_dialog(cx);
                        context.focus(window, cx);
                        let mut built_in = super::commands::all();
                        if index.row < built_in.len() {
                            window.dispatch_action(built_in.swap_remove(index.row).1, cx);
                        } else if let Some((id, command, _)) = added.get(index.row - built_in.len())
                        {
                            _ = this.update(cx, |this, cx| {
                                let view = this.show_extensions(window, cx);
                                view.update(cx, |view, cx| view.run(id, command, cx));
                            });
                        }
                    }),
            )
        });
        palette.update(cx, |state, cx| state.focus(window, cx));
    }

    fn change_settings(&mut self, settings: Settings, window: &mut Window, cx: &mut Context<Self>) {
        apply(&settings, window, cx);
        set_menus(cx);
        self.menu_bar.update(cx, |menu_bar, cx| menu_bar.reload(cx));
        if let Err(error) = Self::data(cx).save_settings(&settings) {
            self.report(error.to_string(), window, cx);
        }
        self.settings = settings;
        window.refresh();
    }

    /// The project of the current script, or the first one.
    fn current_project(cx: &App) -> String {
        match Self::active_editor(cx).map(|editor| editor.read(cx).source.clone()) {
            Some(Source::Script { project, .. }) => project,
            _ => Self::data(cx)
                .default_project()
                .unwrap_or_else(|| super::data::DEFAULT_PROJECT.to_owned()),
        }
    }

    fn new_connection(&mut self, _: &NewConnection, window: &mut Window, cx: &mut Context<Self>) {
        let project = Self::current_project(cx);
        let data = Self::data(cx);
        crate::connection::view::show(data.root(), &project, None, window, cx);
    }

    fn new_connection_from_url(
        &mut self,
        _: &NewConnectionFromUrl,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let project = Self::current_project(cx);
        let data = Self::data(cx);
        crate::connection::url_view::show(data.root(), &project, window, cx);
    }

    /// The Git dialog, at the project of the current script.
    fn git(&mut self, _: &Git, window: &mut Window, cx: &mut Context<Self>) {
        let project = Self::current_project(cx);
        let script = match Self::active_editor(cx).map(|editor| editor.read(cx).source.clone()) {
            Some(Source::Script { project, path }) => Some((project, path)),
            _ => None,
        };
        let data = Self::data(cx);
        let root = data.root().join("workspace/projects");
        let mut projects = data.projects();
        if !projects.contains(&project) {
            projects.push(project.clone());
        }
        let view = cx.new(|cx| GitView::new(root, projects, project, window, cx));
        if let Some((project, path)) = script {
            view.update(cx, |view, _| view.set_script(project, path));
        }
        window.open_dialog(cx, move |dialog, _, _| {
            dialog
                .title(tr("command.git"))
                .w(gpui_kit::px(760.))
                .child(view.clone())
        });
    }

    fn extensions(&mut self, _: &Extensions, window: &mut Window, cx: &mut Context<Self>) {
        self.show_extensions(window, cx);
    }

    fn show_extensions(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<ExtensionsView> {
        let root = Self::data(cx).root().to_owned();
        // What a command is told is read when it starts
        let view = cx.new(|_| {
            ExtensionsView::new(root, |cx| extensions::Snapshot {
                connection: crate::connection::active(cx).map(|active| {
                    bobr_extensions::ConnectionInfo {
                        name: active.name.clone(),
                        driver: active.driver.provider.clone(),
                    }
                }),
                script: Self::active_editor(cx).map(|editor| editor.read(cx).text(cx)),
            })
        });
        let shown = view.clone();
        window.open_dialog(cx, move |dialog, _, _| {
            dialog
                .title(tr("command.extensions"))
                .w(gpui_kit::px(640.))
                .child(shown.clone())
        });
        view
    }

    fn import_workspace(
        &mut self,
        _: &ImportWorkspace,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let root = Self::data(cx).root().to_path_buf();
        crate::connection::import_view::show(root, window, cx);
    }

    fn export_data(&mut self, _: &ExportData, window: &mut Window, cx: &mut Context<Self>) {
        let root = Self::data(cx).root().to_path_buf();
        crate::connection::exchange_view::show(root, false, window, cx);
    }

    fn import_data(&mut self, _: &ImportData, window: &mut Window, cx: &mut Context<Self>) {
        let root = Self::data(cx).root().to_path_buf();
        crate::connection::exchange_view::show(root, true, window, cx);
    }

    fn quit(&mut self, _: &Quit, window: &mut Window, cx: &mut Context<Self>) {
        if self.may_close(window, cx) {
            cx.quit();
        }
    }

    pub fn session(&self) -> &Session {
        &self.session
    }

    /// The state which the toolbar shows.
    pub fn set_session(&mut self, session: Session, cx: &mut Context<Self>) {
        if let Some(name) = &session.connection
            && self.session_shown(cx).connection.as_ref() != Some(name)
        {
            Self::keep(name, cx);
            if let Some(editor) = Self::active_editor(cx) {
                editor.update(cx, |editor, cx| editor.follow(cx));
            }
        }
        self.session = session;
        cx.notify();
    }

    /// The profiles of the project of the active script, or of the first project.
    fn connections(cx: &App) -> Vec<String> {
        let data = Self::data(cx);
        let project = match Self::active_editor(cx).map(|editor| editor.read(cx).source.clone()) {
            Some(Source::Script { project, .. }) => Some(project),
            _ => data.default_project(),
        };
        project.map_or_else(Vec::new, |project| data.connections(&project))
    }

    /// Project and path of the active script and its connection.
    pub fn status(&self, cx: &App) -> String {
        let Some(editor) = Self::active_editor(cx) else {
            return String::new();
        };
        let editor = editor.read(cx);
        let data = Self::data(cx);
        let connection = match &editor.source {
            Source::Script { project, path } => data.connection_of(project, path),
            _ => None,
        };
        let session = self.session_shown(cx);
        let off = tr("status.not_connected");
        format!(
            "{}  ·  {}",
            editor.source.location(),
            match session.connection.or(connection) {
                Some(name) if session.connected => name,
                Some(name) => format!("{name} ({off})"),
                None => off,
            },
        )
    }
}

/// Light or dark, language and scale.
fn apply(settings: &Settings, window: &mut Window, cx: &mut App) {
    let mode = match settings.appearance {
        Appearance::System => ThemeMode::from(window.appearance()),
        Appearance::Light => ThemeMode::Light,
        Appearance::Dark => ThemeMode::Dark,
    };
    theme::apply(mode, settings.scale, cx);
    i18n::set_locale(
        settings
            .locale
            .as_deref()
            .unwrap_or_else(|| i18n::system_locale()),
    );
}

impl Render for MainWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let close = cx.listener(|this, _, window, cx| this.quit(&Quit, window, cx));
        v_flex()
            .id("main-window")
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            // for the idle disconnect
            .capture_any_mouse_down(cx.listener(|this, _, _, cx| this.touched(cx)))
            .capture_key_down(cx.listener(|this, _, _, cx| this.touched(cx)))
            .on_scroll(cx.listener(|this, _, _, cx| this.touched(cx)))
            .on_action(cx.listener(Self::new_script))
            .on_action(cx.listener(Self::choose_file))
            .on_action(cx.listener(Self::close_all))
            // Without an editor these have no handler, so the menu shows them disabled
            .when(Self::active_editor(cx).is_some(), |this| {
                this.on_action(cx.listener(Self::save_active))
                    .on_action(cx.listener(Self::close_tab))
                    .on_action(cx.listener(Self::close_others))
                    .on_action(cx.listener(Self::pin_tab))
            })
            .on_action(cx.listener(Self::recent_script))
            .on_action(cx.listener(Self::show_scripts))
            .when(Self::active_editor(cx).is_some(), |this| {
                Self::sql_commands(this, cx)
            })
            .on_action(cx.listener(Self::toggle_navigator))
            .on_action(cx.listener(Self::toggle_log))
            .on_action(cx.listener(Self::toggle_value))
            .on_action(cx.listener(Self::reset_layout))
            .on_action(cx.listener(Self::command_palette))
            .on_action(cx.listener(Self::preferences))
            .on_action(cx.listener(Self::driver_manager))
            .on_action(cx.listener(Self::about))
            .on_action(cx.listener(Self::export_diagnostics))
            .on_action(cx.listener(Self::developer_info))
            .on_action(cx.listener(Self::quit))
            .on_action(cx.listener(Self::connect))
            .on_action(cx.listener(Self::reconnect))
            .on_action(cx.listener(Self::disconnect))
            .on_action(cx.listener(Self::execute_statement))
            .on_action(cx.listener(Self::execute_script))
            .on_action(cx.listener(Self::cancel_query))
            .on_action(cx.listener(Self::execute_new_tab))
            .on_action(cx.listener(Self::sql_terminal))
            .on_action(cx.listener(Self::toggle_results))
            .on_action(cx.listener(Self::switch_panel))
            .on_action(cx.listener(Self::turn_results))
            .on_action(cx.listener(Self::explain_plan))
            .on_action(cx.listener(Self::export_from_query))
            .on_action(cx.listener(Self::explain_analyze))
            .on_action(cx.listener(Self::query_history))
            .on_action(cx.listener(Self::commit))
            .on_action(cx.listener(Self::rollback))
            .on_action(cx.listener(Self::auto_commit))
            .on_action(cx.listener(Self::manual_commit))
            .on_action(
                cx.listener(|this, _: &ReadCommitted, window, cx| {
                    this.set_isolation(2, window, cx)
                }),
            )
            .on_action(
                cx.listener(|this, _: &RepeatableRead, window, cx| {
                    this.set_isolation(4, window, cx)
                }),
            )
            .on_action(
                cx.listener(|this, _: &Serializable, window, cx| this.set_isolation(8, window, cx)),
            )
            .on_action(cx.listener(Self::new_connection))
            .on_action(cx.listener(Self::new_connection_from_url))
            .on_action(cx.listener(Self::import_workspace))
            .on_action(cx.listener(Self::export_data))
            .on_action(cx.listener(Self::import_data))
            .on_action(cx.listener(Self::git))
            .on_action(cx.listener(Self::extensions))
            .children(super::titlebar::client(window, close))
            .when(!cfg!(target_os = "macos"), |this| {
                this.child(div().h_7().w_full().child(self.menu_bar.clone()))
            })
            .child(toolbar(
                &self.session_shown(cx),
                Self::connections(cx),
                Self::active_editor(cx).is_some(),
                cx,
            ))
            .child(div().flex_1().min_h_0().child(self.area.clone()))
            .child(status_line(self.status(cx), Self::active_editor(cx), cx))
    }
}

/// Keeps the jobs of a tool tab as tasks of its connection and database.
fn task_saver(active: &crate::connection::Active, database: &str, cx: &App) -> Saver {
    let store = Store::new(cx.global::<Shared>().data.root());
    let (project, connection) = (active.project.clone(), active.id.clone());
    let database = database.to_owned();
    Arc::new(move |name, job, programs| {
        store.save(SavedTask {
            name: name.to_owned(),
            project: project.clone(),
            connection: connection.clone(),
            database: database.clone(),
            programs: programs.to_owned(),
            folder: String::new(),
            action: Action::of(job),
        })
    })
}

/// Keeps the statements of maintenance tools as tasks of the connection.
fn statement_saver(
    active: &crate::connection::Active,
    database: Option<&str>,
    cx: &App,
) -> objects::KeepTask {
    let store = Store::new(cx.global::<Shared>().data.root());
    let (project, connection) = (active.project.clone(), active.id.clone());
    let database = database.unwrap_or_default().to_owned();
    Arc::new(move |name, sql| {
        store.save(SavedTask {
            name: name.to_owned(),
            project: project.clone(),
            connection: connection.clone(),
            database: database.clone(),
            programs: String::new(),
            folder: String::new(),
            action: Action::Sql {
                sql: sql.to_owned(),
            },
        })
    })
}
