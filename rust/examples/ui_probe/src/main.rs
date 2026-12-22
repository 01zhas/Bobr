//! BOBR-75: window, tree, SQL tabs and a virtual grid on GPUI Kit. A probe, not the client.

mod assets;
mod bench;
mod data;
mod grid;
#[cfg(test)]
mod ui_tests;

use std::rc::Rc;

use gpui_kit::component::button::Button;
use gpui_kit::component::dock::{
    BasePanel, DockArea, DockLayout, DockPlacement, DockSkin, Panel, PanelControl, PanelEvent,
    panel_handle,
};
use gpui_kit::component::highlighter::LanguageRegistry;
use gpui_kit::component::input::{
    CompletionProvider, Editor, EditorState, Input, InputState, Rope, RopeExt as _,
};
use gpui_kit::component::list::ListItem;
use gpui_kit::component::menu::AppMenuBar;
use gpui_kit::component::resizable::{resizable_panel, v_resizable};
use gpui_kit::component::status_bar::StatusBar;
use gpui_kit::component::tab::{Tab, TabBar, TabVariant};
use gpui_kit::component::table::{DataTable, TableState};
use gpui_kit::component::tree::{TreeEntry, TreeItem, TreeState, tree};
use gpui_kit::component::{
    ActiveTheme as _, GlobalState, Sizable as _, Size, Theme, ThemeRegistry, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use lsp_types::{
    CompletionContext, CompletionItem, CompletionItemKind, CompletionResponse, CompletionTextEdit,
    TextEdit,
};

use grid::Grid;

actions!(ui_probe, [CopyCell, ExecuteQuery, NewScript, Quit]);

/// Ctrl, or Cmd on macOS.
macro_rules! key {
    ($key:literal) => {
        if cfg!(target_os = "macos") {
            concat!("cmd-", $key)
        } else {
            concat!("ctrl-", $key)
        }
    };
}

/// Sizes of CE on Linux at 96 DPI.
const TREE_ROW: Pixels = px(23.);
const EDITOR_LINE: Pixels = px(17.);
const GRID_ROW: Pixels = px(19.);
const GRID_HEADER: Pixels = px(27.);

fn icon(name: &str) -> Img {
    img(format!("dbeaver/{name}")).size(px(16.)).flex_none()
}

/// Completes keywords and names of the synthetic schema.
struct SchemaCompletion;

const COMPLETIONS: [(&str, CompletionItemKind); 14] = [
    ("SELECT", CompletionItemKind::KEYWORD),
    ("FROM", CompletionItemKind::KEYWORD),
    ("WHERE", CompletionItemKind::KEYWORD),
    ("ORDER BY", CompletionItemKind::KEYWORD),
    ("GROUP BY", CompletionItemKind::KEYWORD),
    ("customers", CompletionItemKind::STRUCT),
    ("orders", CompletionItemKind::STRUCT),
    ("orders_by_city", CompletionItemKind::STRUCT),
    ("id", CompletionItemKind::FIELD),
    ("customer", CompletionItemKind::FIELD),
    ("city", CompletionItemKind::FIELD),
    ("amount", CompletionItemKind::FIELD),
    ("created", CompletionItemKind::FIELD),
    ("note", CompletionItemKind::FIELD),
];

/// The start of the word that ends at `offset`.
fn word_start(text: &str, offset: usize) -> usize {
    text[..offset]
        .char_indices()
        .rev()
        .take_while(|(_, c)| c.is_alphanumeric() || *c == '_')
        .last()
        .map_or(offset, |(index, _)| index)
}

impl CompletionProvider for SchemaCompletion {
    fn completions(
        &self,
        text: &Rope,
        offset: usize,
        _: CompletionContext,
        _: &mut Window,
        _: &mut App,
    ) -> Task<Result<CompletionResponse>> {
        let source = text.to_string();
        let start = word_start(&source, offset);
        let prefix = source[start..offset].to_lowercase();
        let range = lsp_types::Range::new(
            text.offset_to_position(start),
            text.offset_to_position(offset),
        );
        let items = COMPLETIONS
            .iter()
            .filter(|(label, _)| label.to_lowercase().starts_with(&prefix))
            .map(|(label, kind)| CompletionItem {
                label: label.to_string(),
                kind: Some(*kind),
                filter_text: Some(prefix.clone()),
                text_edit: Some(CompletionTextEdit::Edit(TextEdit::new(
                    range,
                    label.to_string(),
                ))),
                ..Default::default()
            })
            .collect();
        Task::ready(Ok(CompletionResponse::Array(items)))
    }

    fn is_completion_trigger(&self, _: usize, text: &str, _: &mut App) -> bool {
        text.chars().all(|c| c.is_alphanumeric() || c == '_') && !text.is_empty()
    }
}

struct Navigator {
    tree: Entity<TreeState>,
    filter: Entity<InputState>,
    focus: FocusHandle,
}

impl Navigator {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let columns = |table: &str, names: &[&str]| {
            names
                .iter()
                .map(|name| TreeItem::new(format!("column:{table}.{name}"), name.to_string()))
                .collect::<Vec<_>>()
        };
        let items = vec![
            TreeItem::new("database:probe", "probe")
                .expanded(true)
                .children([
                    TreeItem::new("folder_table:", "Tables")
                        .expanded(true)
                        .children([
                            TreeItem::new("table:customers", "customers")
                                .children(columns("customers", &["id", "name", "city"])),
                            TreeItem::new("table:orders", "orders")
                                .expanded(true)
                                .children(columns("orders", &data::COLUMNS)),
                        ]),
                    TreeItem::new("folder_view:", "Views")
                        .expanded(true)
                        .child(TreeItem::new("view:orders_by_city", "orders_by_city")),
                    TreeItem::new("folder:indexes", "Indexes").folder(true),
                    TreeItem::new("folder:sequences", "Sequences").folder(true),
                    TreeItem::new("folder:triggers", "Table Triggers").folder(true),
                    TreeItem::new("folder:types", "Data Types").folder(true),
                ]),
        ];
        Self {
            tree: cx.new(|cx| TreeState::new(cx).items(items)),
            filter: cx
                .new(|cx| InputState::new(window, cx).placeholder("Filter connections by name")),
            focus: cx.focus_handle(),
        }
    }
}

fn tree_row(index: usize, entry: &TreeEntry, selected: bool) -> ListItem {
    let item = entry.item();
    let kind = item.id.split(':').next().unwrap_or_default();
    let arrow = match (entry.is_folder(), entry.is_expanded()) {
        (false, _) => "",
        (true, true) => "⌄",
        (true, false) => "›",
    };
    ListItem::new(index)
        .selected(selected)
        .h(TREE_ROW)
        .py_0()
        .pr_0()
        .pl(px(4. + 16. * entry.depth() as f32))
        .rounded_none()
        .child(
            h_flex()
                .gap_1()
                .child(div().w(px(12.)).flex_none().child(arrow))
                .child(icon(kind))
                .child(item.label.clone()),
        )
}

impl EventEmitter<PanelEvent> for Navigator {}

impl Focusable for Navigator {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl BasePanel for Navigator {
    fn panel_name(&self) -> &'static str {
        "Navigator"
    }

    fn closable(&self, _: &App) -> bool {
        false
    }
}

impl Panel for Navigator {
    fn title(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        h_flex()
            .gap_1()
            .child(icon("database"))
            .child("Connections")
    }

    fn zoom_control(&self, _: &App) -> Option<PanelControl> {
        None
    }

    fn inner_padding(&self, _: &App) -> bool {
        false
    }
}

impl Render for Navigator {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .size_full()
            .track_focus(&self.focus)
            .bg(cx.theme().background)
            .child(div().p_1().child(Input::new(&self.filter).xsmall()))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .child(tree(&self.tree, |index, entry, selected, _, _| {
                        tree_row(index, entry, selected)
                    })),
            )
    }
}

struct Script {
    name: SharedString,
    editor: Entity<EditorState>,
    table: Entity<TableState<Grid>>,
    executed: bool,
    focus: FocusHandle,
}

impl Script {
    fn new(
        name: impl Into<SharedString>,
        text: &str,
        executed: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let editor = cx.new(|cx| {
            let mut editor = EditorState::new(window, cx)
                .language("sql")
                .line_number(false)
                .soft_wrap(false)
                .default_value(text.to_string());
            editor.lsp_mut().completion_provider = Some(Rc::new(SchemaCompletion));
            editor
        });
        Self {
            name: name.into(),
            focus: editor.focus_handle(cx),
            editor,
            table: cx.new(|cx| {
                let grid = Grid::new(cx);
                TableState::new(grid, window, cx)
                    .cell_selectable(true)
                    .row_header(false)
                    .sortable(false)
            }),
            executed,
        }
    }

    fn copy_cell(&mut self, _: &CopyCell, _: &mut Window, cx: &mut Context<Self>) {
        let table = self.table.read(cx);
        let text = table
            .selected_cell()
            .and_then(|(row, column)| table.delegate().text(row, column));
        if let Some(text) = text {
            cx.write_to_clipboard(ClipboardItem::new_string(text.to_string()));
        }
    }

    fn render_results(&self, cx: &App) -> impl IntoElement {
        let table = self.table.read(cx);
        let position = match table.selected_cell() {
            Some((row, _)) => format!("Row {} of {}", row + 1, data::ROWS),
            None => format!("{} rows", data::ROWS),
        };
        v_flex()
            .size_full()
            .key_context("Results")
            .child(
                TabBar::new("results")
                    .small()
                    .child(Tab::new().label("orders 1").prefix(icon("grid")))
                    .selected_index(0),
            )
            .child(
                div().flex_1().min_h_0().child(
                    DataTable::new(&self.table)
                        .with_size(Size::Size(GRID_ROW))
                        .header_row_height(GRID_HEADER)
                        .bordered(false)
                        .accessibility_label("orders"),
                ),
            )
            .child(StatusBar::new().left(position).right(format!(
                "{} pages in memory",
                table.delegate().loaded_pages()
            )))
    }
}

impl EventEmitter<PanelEvent> for Script {}

impl Focusable for Script {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl BasePanel for Script {
    fn panel_name(&self) -> &'static str {
        "Script"
    }
}

impl Panel for Script {
    fn title(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        h_flex()
            .gap_1()
            .child(icon("script"))
            .child(self.name.clone())
    }

    fn zoom_control(&self, _: &App) -> Option<PanelControl> {
        None
    }

    fn inner_padding(&self, _: &App) -> bool {
        false
    }
}

impl Render for Script {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let run = cx.listener(|this, _: &ClickEvent, _, cx| {
            this.executed = true;
            cx.notify();
        });
        let tools = v_flex()
            .w(px(28.))
            .h_full()
            .py_1()
            .gap_1()
            .items_center()
            .border_r_1()
            .border_color(cx.theme().border)
            .bg(cx.theme().secondary)
            .child(
                Button::new("execute")
                    .xsmall()
                    .child(icon("sql_exec"))
                    .tooltip("Execute SQL query (Ctrl+Enter)")
                    .on_click(run),
            )
            .children(["sql_exec_new", "sql_script_exec", "sql_plan"].map(icon));
        let editor = Editor::new(&self.editor)
            .bordered(false)
            .aria_label("SQL")
            .line_height(EDITOR_LINE)
            .h_full();
        h_flex()
            .size_full()
            .items_start()
            .on_action(cx.listener(|this, _: &ExecuteQuery, _, cx| {
                this.executed = true;
                cx.notify();
            }))
            .on_action(cx.listener(Self::copy_cell))
            .child(tools)
            .child(
                div().flex_1().min_w_0().h_full().child(
                    v_resizable("script")
                        .child(resizable_panel().child(editor))
                        .when(self.executed, |split| {
                            split.child(resizable_panel().child(self.render_results(cx)))
                        }),
                ),
            )
    }
}

pub struct Shell {
    menu: Entity<AppMenuBar>,
    dock: Entity<DockArea>,
    scripts: Vec<Entity<Script>>,
    _skin: Rc<DockSkin>,
}

impl Shell {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let navigator = cx.new(|cx| Navigator::new(window, cx));
        let first = cx.new(|cx| {
            let text = "SELECT id, customer, city, amount, created, note\nFROM orders\nORDER BY id;\n\n\
                        -- Кириллица, 東京 и 😀 в комментарии\nSELECT count(*) FROM customers WHERE city = 'Алматы';\n";
            Script::new("<probe> orders.sql", text, true, window, cx)
        });
        let second = cx.new(|cx| {
            let text = "SELECT city, cnt FROM orders_by_city;\n";
            Script::new("<probe> cities.sql", text, false, window, cx)
        });
        let (dock, skin) = DockSkin::dock_area("workbench", Some(1), window, cx);
        skin.set_tab_variant(TabVariant::Tab, cx);
        skin.set_toggle_button_visible(false, cx);
        skin.set_close_button_visible(true, cx);
        dock.update(cx, |dock, cx| {
            let scripts = DockLayout::tabs()
                .panel_view(panel_handle(first.clone()), cx)
                .panel_view(panel_handle(second.clone()), cx);
            dock.set_center(scripts, window, cx);
            let left = DockLayout::tabs().panel_view(panel_handle(navigator), cx);
            dock.set_dock(DockPlacement::Left, left, window, cx);
            dock.set_dock_size(DockPlacement::Left, px(319.), window, cx);
        });
        window.focus(&first.focus_handle(cx), cx);
        Self {
            menu: AppMenuBar::new(cx),
            dock,
            scripts: vec![first, second],
            _skin: skin,
        }
    }

    fn new_script(&mut self, _: &NewScript, window: &mut Window, cx: &mut Context<Self>) {
        let name = format!("<probe> Script-{}.sql", self.scripts.len() + 1);
        let script = cx.new(|cx| Script::new(name, "", false, window, cx));
        self.dock.update(cx, |dock, cx| {
            let panel = panel_handle(script.clone());
            dock.add_panel_view(panel, DockPlacement::Center, None, window, cx);
        });
        self.scripts.push(script);
    }
}

impl Render for Shell {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .on_action(cx.listener(Self::new_script))
            .child(
                div()
                    .h(px(26.))
                    .flex_none()
                    .bg(cx.theme().secondary)
                    .child(self.menu.clone()),
            )
            .child(toolbar(cx))
            .child(div().flex_1().min_h_0().child(self.dock.clone()))
            .child(
                StatusBar::new()
                    .left("probe: synthetic data, no JVM")
                    .right("en"),
            )
    }
}

/// The main toolbar. Only the look, the buttons do nothing.
fn toolbar(cx: &App) -> impl IntoElement {
    let label = |text: &'static str| div().px_1().child(text);
    h_flex()
        .h(px(36.))
        .flex_none()
        .px_2()
        .gap_2()
        .bg(cx.theme().secondary)
        .border_b_1()
        .border_color(cx.theme().border)
        .child(icon("connect"))
        .child(icon("reconnect"))
        .child(icon("disconnect"))
        .child(icon("script"))
        .child(label("SQL").text_color(cx.theme().foreground))
        .text_color(cx.theme().muted_foreground)
        .child(icon("commit"))
        .child(label("Commit"))
        .child(icon("rollback"))
        .child(label("Rollback"))
        .child(
            div()
                .px_6()
                .py_1()
                .border_1()
                .border_color(cx.theme().foreground)
                .text_color(cx.theme().foreground)
                .child("Auto"),
        )
        .child(icon("database"))
        .child(label("probe").text_color(cx.theme().foreground))
}

fn menus() -> Vec<Menu> {
    let titles = [
        "Edit",
        "Navigate",
        "Search",
        "SQL Editor",
        "Database",
        "Window",
        "Help",
    ];
    let mut menus = vec![Menu::new("File").items([
        MenuItem::action("New SQL script", NewScript),
        MenuItem::separator(),
        MenuItem::action("Exit", Quit),
    ])];
    menus.extend(titles.map(|title| {
        Menu::new(title).items([MenuItem::action("Execute SQL query", ExecuteQuery)])
    }));
    menus
}

/// Colors and fonts taken from the CE light theme on Linux.
fn apply_theme(cx: &mut App) {
    let registry = ThemeRegistry::global_mut(cx);
    registry
        .load_themes_from_str(include_str!("theme.json"))
        .expect("theme.json is valid");
    let config = registry.themes()["DBeaver CE Light"].clone();
    Theme::update(cx, |theme| theme.apply_config(&config));
}

/// The SQL grammar marks columns as `field`, a name that themes have no color for.
fn color_columns() {
    let registry = LanguageRegistry::singleton();
    if let Some(mut sql) = registry.language("sql") {
        sql.highlights = sql.highlights.replace("@field", "@property").into();
        registry.register("sql", &sql);
    }
}

pub fn init(cx: &mut App) {
    gpui_kit::init(cx);
    apply_theme(cx);
    color_columns();
    cx.bind_keys([
        KeyBinding::new(key!("enter"), ExecuteQuery, None),
        KeyBinding::new(key!("c"), CopyCell, Some("Results")),
        KeyBinding::new(key!("]"), NewScript, None),
        KeyBinding::new(key!("q"), Quit, None),
    ]);
    cx.on_action(|_: &Quit, cx| cx.quit());
    cx.set_menus(menus());
    let owned = menus().into_iter().map(Menu::owned).collect();
    GlobalState::global_mut(cx).set_app_menus(owned);
}

fn main() {
    let started = std::time::Instant::now();
    gpui_kit::application()
        .with_assets(assets::Assets)
        .run(move |cx| {
            init(cx);
            let bounds = Bounds::centered(None, size(px(1280.), px(800.)), cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("Bobr UI probe".into()),
                    ..Default::default()
                }),
                ..Default::default()
            };
            cx.on_window_closed(|cx, _| cx.quit()).detach();
            gpui_kit::open_window(options, cx, move |window, cx| {
                let shell = cx.new(|cx| Shell::new(window, cx));
                bench::start(started, &shell, window, cx);
                shell
            })
            .detach_and_log_err(cx);
        });
}
