//! What is under the SQL editor: the filter row, the result grid and its row of buttons, as in
//! the result viewer of DBeaver CE.
//!
//! The view changes only the loaded rows. Whatever needs the database is asked of the owner with
//! a [`ResultsEvent`].

pub mod colors;
pub mod modes;
pub mod panels;
mod settings;
mod transform;

use std::collections::HashMap;
use std::time::Duration;

use bobr_data::{Filter, SortKey, SortRule, Value};
use gpui_kit::component::menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Sizable as _,
    button::{Button, ButtonVariants as _},
    checkbox::Checkbox,
    dock::{BasePanel, Panel, PanelEvent},
    h_flex,
    input::{Input, InputEvent, InputState},
    resizable::{ResizablePanelEvent, ResizableState, h_resizable, resizable_panel},
    v_flex,
};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyView, App, ClickEvent, Context, Entity, EventEmitter, FocusHandle, Focusable, Global,
    SharedString, Subscription, WeakEntity, Window, div, px,
};

use crate::components::icon;
use crate::generate::Generate;
use crate::grid::{Grid, GridEvent, GridView, Place};
use crate::i18n::tr;
use crate::layout::value::CellTarget;
use crate::transfer::export::repeatable;
use bobr_data::transform::Transform;
use bobr_workspace::virtual_model::{Color, ViewColumn};

use panels::{Area, Rows, SideQuery};
use settings::Settings;
pub use settings::{condition, hints, value_condition};

/// The name of the panel in the layout file.
pub const PANEL: &str = "results";
const FETCH_SIZE: usize = 200;
const HISTORY: usize = 20;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResultsEvent {
    /// Run the query again with this SQL condition on its rows; empty for none.
    Filter(String),
    Refresh,
    /// Write the changes of the grid; `commit` also ends a manual transaction.
    Save {
        commit: bool,
    },
    ToggleConfirmSave,
    FetchMore,
    FetchAll,
    Export,
    /// Export into a file of the format and open it.
    OpenWith(&'static str),
    /// "Generate SQL" for the selected rows.
    Generate(Generate),
    /// Change what the workspace says about the table of the result.
    Virtual(VirtualAction),
    /// A panel asks for rows; the owner answers with [`ResultsView::answer`].
    Side {
        panel: &'static str,
        sql: String,
    },
    Grid(GridEvent),
}

/// A change of the virtual model of the table of a result.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VirtualAction {
    /// These columns name a row; none takes the key away.
    Key(Vec<String>),
    /// Add a color rule.
    Color(Color),
    ClearColors(String),
    /// Open the dialog of the color rules.
    EditColors,
    /// Make these the rules of the table, in this order.
    Colors(Vec<Color>),
    /// Stripe the rows by groups of these columns; none takes the stripes away.
    Stripes(Vec<String>),
    /// Keep how the filter settings were left.
    View(Vec<ViewColumn>),
    /// Keep the transformer chosen for a column, or forget it.
    Transform(String, Option<Transform>),
}

/// The choices of the menu; what they do depends on the selected cells.
#[derive(Clone, Copy)]
enum VirtualChoice {
    Key,
    ForgetKey,
    Color((u8, u8, u8)),
    ColorColumn,
    Gradient,
    ClearColors,
    Stripes,
    NoStripes,
    Customize,
}

const COLUMN_COLOR: (u8, u8, u8) = (80, 140, 240);
const GRADIENT: ((u8, u8, u8), (u8, u8, u8)) = ((80, 200, 80), (255, 80, 80));

const COLORS: [(&str, (u8, u8, u8)); 3] = [
    ("results.color_red", (255, 80, 80)),
    ("results.color_green", (80, 200, 80)),
    ("results.color_yellow", (240, 200, 40)),
];

/// The statements which can be written for the selected rows, named as in DBeaver.
const GENERATORS: [(&str, Generate); 5] = [
    ("SELECT .. WHERE .. =", Generate::Select),
    ("SELECT .. WHERE .. IN", Generate::SelectIn),
    ("INSERT", Generate::Insert),
    ("UPDATE", Generate::Update),
    ("DELETE by Unique Key", Generate::Delete),
];

fn generate_menu(
    menu: PopupMenu,
    view: WeakEntity<ResultsView>,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let mut menu = menu;
    for (key, exclude) in [
        ("results.filter_value", false),
        ("results.exclude_value", true),
    ] {
        let view = view.clone();
        menu = menu.item(PopupMenuItem::new(tr(key)).on_click(move |_, window, cx| {
            _ = view.update(cx, |view, cx| view.filter_by(exclude, window, cx));
        }));
    }
    let choice = |key: &'static str, choice: VirtualChoice| {
        let view = view.clone();
        PopupMenuItem::new(tr(key)).on_click(move |_, _, cx| {
            _ = view.update(cx, |view, cx| view.change_virtual_model(choice, cx));
        })
    };
    menu = menu
        .item(choice("results.row_key", VirtualChoice::Key))
        .item(choice("results.forget_key", VirtualChoice::ForgetKey));
    for (key, color) in COLORS {
        menu = menu.item(choice(key, VirtualChoice::Color(color)));
    }
    menu = menu
        .item(choice("results.color_column", VirtualChoice::ColorColumn))
        .item(choice("results.gradient", VirtualChoice::Gradient))
        .item(choice("results.clear_colors", VirtualChoice::ClearColors))
        .item(choice("results.customize_colors", VirtualChoice::Customize))
        .item(choice("results.stripes", VirtualChoice::Stripes))
        .item(choice("results.no_stripes", VirtualChoice::NoStripes));
    menu.submenu(
        tr("navigator.generate_sql"),
        window,
        cx,
        move |mut menu, _, _| {
            for (label, what) in GENERATORS {
                let view = view.clone();
                menu = menu.item(PopupMenuItem::new(label).on_click(move |_, _, cx| {
                    _ = view.update(cx, |_, cx| cx.emit(ResultsEvent::Generate(what)));
                }));
            }
            menu
        },
    )
}

/// The newest view, for whoever has a result to show.
struct Current(WeakEntity<ResultsView>);

impl Global for Current {}

pub fn current(cx: &App) -> Option<Entity<ResultsView>> {
    cx.try_global::<Current>()?.0.upgrade()
}

pub struct ResultsView {
    /// 0 for the tab which is always there, else the number of the tab.
    pub number: usize,
    grid: Option<Entity<GridView>>,
    /// The condition which the database applies.
    condition: Entity<InputState>,
    /// The filter of the loaded rows.
    local: Entity<InputState>,
    fetch_size: Entity<InputState>,
    /// Applied conditions, oldest first, and the one in use.
    history: Vec<String>,
    at: usize,
    elapsed: Option<Duration>,
    /// Rows cannot be changed, for example without a key.
    read_only: bool,
    settings: Option<Settings>,
    /// The query the result came from and the type of each column, as the owner told.
    source: Option<String>,
    types: Vec<String>,
    /// The columns the database orders the result by.
    order: Vec<(usize, bool)>,
    /// The order of the grid as last seen, to tell a click of a header.
    sorted: Option<(usize, bool)>,
    /// Grows with each result shown, so that panels do not mix two of them.
    serial: u64,
    /// The panels made so far, by id.
    panels: HashMap<&'static str, AnyView>,
    side: HashMap<&'static str, SideQuery>,
    split: Entity<ResizableState>,
    modes: modes::Modes,
    focus: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<ResultsEvent> for ResultsView {}
impl EventEmitter<PanelEvent> for ResultsView {}

impl ResultsView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let field = |key: &str, window: &mut Window, cx: &mut Context<Self>| {
            let hint = tr(key);
            cx.new(|cx| InputState::new(window, cx).placeholder(hint))
        };
        let condition = field("results.condition", window, cx);
        let local = field("results.local", window, cx);
        let fetch_size =
            cx.new(|cx| InputState::new(window, cx).default_value(FETCH_SIZE.to_string()));
        let split = cx.new(|_| ResizableState::default());
        let subscriptions = vec![
            cx.observe_global::<Area>(|_, cx| cx.notify()),
            cx.subscribe(&split, |_, split, _: &ResizablePanelEvent, cx| {
                if let Some(width) = split.read(cx).sizes().last() {
                    let width = f32::from(*width);
                    cx.default_global::<Area>().width = width;
                }
            }),
            cx.subscribe(&condition, |this, input, event: &InputEvent, cx| {
                // the hints follow what is typed
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
                if matches!(event, InputEvent::PressEnter { .. }) {
                    let text = input.read(cx).value().to_string();
                    this.apply(text, cx);
                }
            }),
            cx.subscribe(&local, |this, input, event: &InputEvent, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    let text = input.read(cx).value().to_string();
                    this.filter_loaded(&text, cx);
                }
            }),
        ];
        let this = cx.weak_entity();
        cx.set_global(Current(this));
        Self {
            number: 0,
            grid: None,
            condition,
            local,
            fetch_size,
            history: vec![String::new()],
            at: 0,
            elapsed: None,
            read_only: false,
            settings: None,
            source: None,
            types: Vec::new(),
            order: Vec::new(),
            sorted: None,
            serial: 0,
            panels: HashMap::new(),
            side: HashMap::new(),
            split,
            modes: Default::default(),
            focus: cx.focus_handle(),
            _subscriptions: subscriptions,
        }
    }

    /// Shows a new result.
    pub fn show(
        &mut self,
        grid: Grid,
        elapsed: Duration,
        read_only: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<GridView> {
        let mut grid = grid;
        let names = grid.columns.names.clone();
        // A rerun of the same query keeps the chosen transformers
        grid.zone = crate::layout::status::time_zone();
        if self.settings.as_ref().is_some_and(|s| s.is_for(&names)) {
            grid.transforms = self.grid.as_ref().map_or_else(Default::default, |shown| {
                let shown = shown.read(cx).state.read(cx).delegate();
                shown.grid.transforms.clone()
            });
        }
        if !self.settings.as_ref().is_some_and(|s| s.is_for(&names)) {
            self.settings = Some(Settings::new(&names, window, cx));
        }
        let grid = cx.new(|cx| GridView::new(grid, window, cx));
        cx.subscribe(&grid, |_, _, event: &GridEvent, cx| {
            cx.emit(ResultsEvent::Grid(event.clone()));
        })
        .detach();
        // The Value panel follows the cursor; scrolling notifies too, so only a new value is sent
        let mut cell = None;
        cx.observe(&grid, move |this, view, cx| {
            let sorted = view.read(cx).state.read(cx).delegate().sorted;
            if sorted != this.sorted {
                this.sorted = sorted;
                if this.order_on_server(sorted.into_iter().collect(), cx) {
                    cx.emit(ResultsEvent::Filter(this.history[this.at].clone()));
                }
            }
            let grid = &view.read(cx).state.read(cx).delegate().grid;
            let at = grid.selection.as_ref().and_then(|selection| {
                let (row, column) = grid.cell(selection.cursor)?;
                Some((row, column, grid.row(row)?.swap_remove(column)))
            });
            if at != cell {
                cell = at;
                let writable = !this.read_only;
                let value = cell
                    .as_ref()
                    .map(|(_, column, value)| grid.readable(*column, value.clone()));
                let value = value.as_ref();
                let target = cell
                    .as_ref()
                    .filter(|(row, ..)| !grid.table.is_removed(*row))
                    .map(|&(row, column, _)| CellTarget {
                        grid: view.downgrade(),
                        row,
                        column,
                        writable,
                    });
                crate::layout::value::select_cell(value, target, cx);
            }
            cx.notify();
        })
        .detach();
        crate::layout::value::select_cell(None, None, cx);
        self.grid = Some(grid.clone());
        self.sorted = None;
        self.source = None;
        self.types.clear();
        self.serial += 1;
        self.side.clear();
        self.elapsed = Some(elapsed);
        self.read_only = read_only || crate::policy::Policy::of(cx).edit;
        self.arrange(cx);
        cx.notify();
        grid
    }

    /// Tells where the shown result came from, for the panels.
    pub fn set_source(&mut self, sql: String, types: Vec<String>, cx: &mut Context<Self>) {
        let geometry: Vec<usize> = types
            .iter()
            .enumerate()
            .filter(|(_, t)| t.ends_with("geometry") || t.ends_with("geography"))
            .map(|(at, _)| at)
            .collect();
        if let Some(grid) = &self.grid {
            let types = types.clone();
            grid.update(cx, |view, cx| {
                view.update(cx, |delegate| {
                    delegate.grid.geometry = geometry;
                    delegate.grid.types = types;
                })
            });
        }
        // the header shows the order the database applied
        if let (Some(key), Some(grid)) = (self.order.first().copied(), &self.grid) {
            self.sorted = Some(key);
            let sorted = self.sorted;
            grid.update(cx, |view, cx| view.update(cx, |d| d.sorted = sorted));
        }
        self.source = Some(sql);
        self.types = types;
        // the rows may be others now
        self.forget_side("count");
        cx.notify();
    }

    /// Whether the rows cannot be written back.
    pub fn read_only(&self) -> bool {
        self.read_only
    }

    pub fn source(&self) -> Option<&str> {
        self.source.as_deref()
    }

    /// Adds the columns of the fields of composite columns, each given by name and type.
    pub fn expand(&mut self, nested: &[(usize, Vec<(String, String)>)], cx: &mut Context<Self>) {
        let Some(grid) = &self.grid else {
            return;
        };
        grid.update(cx, |grid, cx| {
            grid.update(cx, |delegate| {
                for (parent, fields) in nested {
                    delegate.grid.expand(*parent, fields);
                }
            })
        });
        let kinds = nested.iter().flat_map(|(_, fields)| fields);
        self.types.extend(kinds.map(|(_, kind)| kind.clone()));
    }

    pub fn types(&self) -> &[String] {
        &self.types
    }

    pub fn serial(&self) -> u64 {
        self.serial
    }

    /// The answer to the query of a panel, which is asked of the owner when it is new.
    pub fn side(
        &mut self,
        panel: &'static str,
        sql: String,
        cx: &mut Context<Self>,
    ) -> Option<Result<Rows, String>> {
        match self.side.get(panel) {
            Some(query) if query.sql == sql => query.answer.clone(),
            _ => {
                self.side.insert(
                    panel,
                    SideQuery {
                        sql: sql.clone(),
                        answer: None,
                    },
                );
                cx.emit(ResultsEvent::Side { panel, sql });
                None
            }
        }
    }

    /// The next [`Self::side`] of the panel asks the database again.
    pub fn forget_side(&mut self, panel: &'static str) {
        self.side.remove(panel);
    }

    pub fn answer(
        &mut self,
        panel: &'static str,
        sql: &str,
        answer: Result<Rows, String>,
        cx: &mut Context<Self>,
    ) {
        if let Some(query) = self.side.get_mut(panel).filter(|query| query.sql == sql) {
            query.answer = Some(answer);
            cx.notify();
        }
    }

    /// Keeps the order for the next run when the database has to apply it: rows are still to
    /// come, or they were ordered by it before. `true` when the query has to run again.
    fn order_on_server(&mut self, keys: Vec<(usize, bool)>, cx: &App) -> bool {
        let more = self
            .grid
            .as_ref()
            .is_some_and(|g| g.read(cx).state.read(cx).delegate().more);
        if !self.source.as_deref().is_some_and(repeatable) || !more && self.order.is_empty() {
            return false;
        }
        let changed = keys != self.order;
        self.order = keys;
        changed
    }

    /// Drops the conditions and the order, which belonged to the statement shown before.
    pub fn new_statement(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.history = vec![String::new()];
        self.at = 0;
        self.order.clear();
        self.condition
            .update(cx, |input, cx| input.set_value("", window, cx));
    }

    /// The condition in use, empty for none.
    pub fn condition(&self) -> &str {
        &self.history[self.at]
    }

    /// The `ORDER BY` of the query which asks for the result again, by the places of the columns.
    pub fn order_by(&self) -> String {
        let parts: Vec<String> = self
            .order
            .iter()
            .map(|&(column, descending)| {
                let direction = if descending { " DESC" } else { "" };
                format!("{}{direction}", column + 1)
            })
            .collect();
        if parts.is_empty() {
            String::new()
        } else {
            format!("\nORDER BY {}", parts.join(", "))
        }
    }

    /// Adds a condition on the value under the cursor, or one which leaves it out.
    pub fn filter_by(&mut self, exclude: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(grid) = &self.grid else {
            return;
        };
        let grid = &grid.read(cx).state.read(cx).delegate().grid;
        let Some((column, value)) = grid.selection.as_ref().and_then(|selection| {
            let (row, column) = grid.cell(selection.cursor)?;
            let value = grid.row(row)?.swap_remove(column);
            Some((column, grid.readable(column, value)))
        }) else {
            return;
        };
        let name = &grid.columns.names[column];
        let Some(added) = value_condition(name, &value, exclude) else {
            return;
        };
        let current = self.history[self.at].trim();
        let condition = if current.is_empty() {
            added
        } else {
            format!("({current}\n) AND {added}")
        };
        self.condition.update(cx, |input, cx| {
            input.set_value(condition.clone(), window, cx)
        });
        self.apply(condition, cx);
    }

    fn change_virtual_model(&mut self, choice: VirtualChoice, cx: &mut Context<Self>) {
        let Some(grid) = &self.grid else {
            return;
        };
        let grid = &grid.read(cx).state.read(cx).delegate().grid;
        let names = &grid.columns.names;
        let cursor = grid.selection.as_ref().and_then(|selection| {
            let (row, column) = grid.cell(selection.cursor)?;
            Some((column, grid.row(row)?.swap_remove(column)))
        });
        let selected = || {
            let columns = grid.selected_columns();
            columns
                .iter()
                .map(|&at| names[at].clone())
                .collect::<Vec<_>>()
        };
        let rule = |column: usize, operator: &str, values: Vec<String>| Color {
            column: names[column].clone(),
            operator: operator.to_owned(),
            values,
            single_column: false,
            background: None,
            foreground: None,
            range: false,
            background2: None,
            foreground2: None,
        };
        let action = match (choice, cursor) {
            (VirtualChoice::ForgetKey, _) => VirtualAction::Key(Vec::new()),
            (VirtualChoice::Customize, _) => VirtualAction::EditColors,
            (VirtualChoice::NoStripes, _) => VirtualAction::Stripes(Vec::new()),
            (VirtualChoice::Key | VirtualChoice::Stripes, _) => {
                let columns = selected();
                if columns.is_empty() {
                    return;
                }
                match choice {
                    VirtualChoice::Key => VirtualAction::Key(columns),
                    _ => VirtualAction::Stripes(columns),
                }
            }
            (VirtualChoice::Color(background), Some((column, value))) => {
                let text = value.text().map(|text| text.to_string());
                let operator = if text.is_some() { "EQUALS" } else { "IS_NULL" };
                VirtualAction::Color(Color {
                    background: Some(background),
                    ..rule(column, operator, text.into_iter().collect())
                })
            }
            // the whole column, whatever it holds
            (VirtualChoice::ColorColumn, Some((column, _))) => VirtualAction::Color(Color {
                single_column: true,
                background: Some(COLUMN_COLOR),
                ..rule(column, "IS_NOT_NULL", Vec::new())
            }),
            // from the least to the greatest of the loaded numbers
            (VirtualChoice::Gradient, Some((column, _))) => {
                let numbers = grid.table.order().iter().filter_map(|&row| {
                    let value = grid.row(row)?.swap_remove(column);
                    value.text()?.parse::<f64>().ok()
                });
                let ends = numbers.fold(None, |ends: Option<(f64, f64)>, number| {
                    let (low, high) = ends.unwrap_or((number, number));
                    Some((low.min(number), high.max(number)))
                });
                let Some((low, high)) = ends else {
                    return;
                };
                VirtualAction::Color(Color {
                    single_column: true,
                    background: Some(GRADIENT.0),
                    background2: Some(GRADIENT.1),
                    range: true,
                    ..rule(column, "BETWEEN", vec![low.to_string(), high.to_string()])
                })
            }
            (VirtualChoice::ClearColors, Some((column, _))) => {
                VirtualAction::ClearColors(names[column].clone())
            }
            _ => return,
        };
        cx.emit(ResultsEvent::Virtual(action));
    }

    /// Paints the rows which the condition typed for a column is true of.
    pub fn color_by(&mut self, column: usize, cx: &mut Context<Self>) {
        let Some(column) = self.settings.as_ref().and_then(|s| s.columns.get(column)) else {
            return;
        };
        let text = column.condition.read(cx).value().to_string();
        let Some((operator, values)) = settings::rule(&text) else {
            return;
        };
        cx.emit(ResultsEvent::Virtual(VirtualAction::Color(Color {
            column: column.name.clone(),
            operator: operator.to_owned(),
            values,
            single_column: false,
            background: Some(COLORS[2].1),
            foreground: None,
            range: false,
            background2: None,
            foreground2: None,
        })));
    }

    /// `SQLQueryTransformerCount`: the statement is run again, so only one which reads.
    fn count_query(&self) -> Option<String> {
        let sql = self.source.as_deref().filter(|sql| repeatable(sql))?;
        let sql = sql.trim_end_matches(|c: char| c == ';' || c.is_whitespace());
        Some(format!("SELECT COUNT(*) FROM (\n{sql}\n) dbvrcnt"))
    }

    /// Asks the database how many rows the result has in all; [`Self::status`] tells.
    pub fn count_rows(&mut self, cx: &mut Context<Self>) {
        if let Some(sql) = self.count_query() {
            self.forget_side("count");
            self.side("count", sql, cx);
        }
    }

    /// Opens or closes the filter settings.
    pub fn toggle_settings(&mut self, cx: &mut Context<Self>) {
        if let Some(settings) = &mut self.settings {
            settings.open = !settings.open;
            cx.notify();
        }
    }

    /// Changes the settings of one column; they take effect with [`Self::apply_settings`].
    pub fn set_column(
        &mut self,
        column: usize,
        shown: bool,
        order: Option<bool>,
        condition: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(column) = self
            .settings
            .as_mut()
            .and_then(|settings| settings.columns.get_mut(column))
        else {
            return;
        };
        column.shown = shown;
        column.order = order;
        column.condition.update(cx, |input, cx| {
            input.set_value(condition.to_owned(), window, cx)
        });
        cx.notify();
    }

    /// Hides and orders the loaded rows, and asks for the result under the conditions of the
    /// columns when they differ from those in use.
    pub fn apply_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(settings) = &self.settings {
            let columns = settings.columns.iter().map(|column| ViewColumn {
                name: column.name.clone(),
                hidden: !column.shown,
                order: column.order,
                condition: column.condition.read(cx).value().to_string(),
            });
            let kept = VirtualAction::View(columns.collect());
            cx.emit(ResultsEvent::Virtual(kept));
        }
        self.use_settings(window, cx);
    }

    fn use_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.arrange(cx);
        let keys: Vec<(usize, bool)> = self
            .settings
            .iter()
            .flat_map(|settings| settings.columns.iter().enumerate())
            .filter_map(|(at, column)| column.order.map(|descending| (at, descending)))
            .collect();
        let reorder = self.order_on_server(keys, cx);
        let Some(settings) = &self.settings else {
            return;
        };
        let texts: Vec<String> = settings
            .columns
            .iter()
            .map(|column| column.condition.read(cx).value().to_string())
            .collect();
        let columns: Vec<(&str, &str)> = settings
            .columns
            .iter()
            .zip(&texts)
            .map(|(column, text)| (column.name.as_str(), text.as_str()))
            .collect();
        let built = condition(&columns);
        // without a condition of a column the one typed by hand stays
        if !built.is_empty() && built != self.history[self.at] {
            self.condition
                .update(cx, |input, cx| input.set_value(built.clone(), window, cx));
            self.apply(built, cx);
        } else if reorder {
            cx.emit(ResultsEvent::Filter(self.history[self.at].clone()));
        }
    }

    /// Sets the filter settings as they were kept for the table, and applies them.
    pub fn restore(&mut self, kept: &[ViewColumn], window: &mut Window, cx: &mut Context<Self>) {
        let Some(settings) = &self.settings else {
            return;
        };
        let names: Vec<String> = settings.columns.iter().map(|c| c.name.clone()).collect();
        let mut changed = false;
        for (at, name) in names.iter().enumerate() {
            let Some(column) = kept.iter().find(|column| column.name == *name) else {
                continue;
            };
            changed |= column.hidden || column.order.is_some() || !column.condition.is_empty();
            let shown = !column.hidden;
            self.set_column(at, shown, column.order, &column.condition, window, cx);
        }
        if changed {
            self.use_settings(window, cx);
        }
    }

    /// The columns shown and the order of the loaded rows, as set.
    fn arrange(&mut self, cx: &mut Context<Self>) {
        let (Some(settings), Some(grid)) = (&self.settings, &self.grid) else {
            return;
        };
        let columns = &settings.columns;
        // a result without a column to show is of no use
        let any = columns.iter().any(|column| column.shown);
        let hidden: Vec<usize> = (0..columns.len())
            .filter(|&at| any && !columns[at].shown)
            .collect();
        let keys: Vec<SortKey> = columns
            .iter()
            .enumerate()
            .filter_map(|(column, settings)| {
                settings
                    .order
                    .map(|descending| SortKey { column, descending })
            })
            .collect();
        grid.update(cx, |view, cx| {
            view.change(cx, |grid| {
                grid.columns.show_all();
                for column in hidden {
                    grid.columns.hide(column);
                }
                grid.selection = None;
                // the columns exist, which is all that can be refused
                _ = grid.sort(&keys, SortRule::Default);
            });
        });
    }

    fn settings_view(&self, cx: &mut Context<Self>) -> Option<gpui_kit::AnyElement> {
        let settings = self.settings.as_ref().filter(|settings| settings.open)?;
        let rows = settings.columns.iter().enumerate().map(|(at, column)| {
            let order = match column.order {
                None => "results.settings.unordered",
                Some(false) => "results.settings.ascending",
                Some(true) => "results.settings.descending",
            };
            h_flex()
                .gap_2()
                .child(
                    Checkbox::new(("shown", at))
                        .checked(column.shown)
                        .label(column.name.clone())
                        .w(px(200.))
                        .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                            if let Some(settings) = &mut this.settings {
                                settings.columns[at].shown = *checked;
                                cx.notify();
                            }
                        })),
                )
                .child(
                    Button::new(("color", at))
                        .ghost()
                        .xsmall()
                        .label(tr("results.settings.color"))
                        .on_click(cx.listener(move |this, _, _, cx| this.color_by(at, cx))),
                )
                .child(
                    Button::new(("order", at))
                        .ghost()
                        .xsmall()
                        .w(px(110.))
                        .label(tr(order))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(settings) = &mut this.settings {
                                let order = &mut settings.columns[at].order;
                                *order = match *order {
                                    None => Some(false),
                                    Some(false) => Some(true),
                                    Some(true) => None,
                                };
                                cx.notify();
                            }
                        })),
                )
                .child(
                    div()
                        .w(px(260.))
                        .child(Input::new(&column.condition).xsmall()),
                )
        });
        let apply = Button::new("settings-apply")
            .primary()
            .xsmall()
            .label(tr("results.settings.apply"))
            .on_click(cx.listener(|this, _, window, cx| this.apply_settings(window, cx)));
        Some(
            v_flex()
                .id("filter-settings")
                .max_h(px(220.))
                .overflow_y_scroll()
                .p_1()
                .gap_1()
                .border_b_1()
                .border_color(cx.theme().border)
                .children(rows)
                .child(h_flex().child(apply))
                .into_any_element(),
        )
    }

    fn hints_view(&self, cx: &mut Context<Self>) -> Option<gpui_kit::AnyElement> {
        let names: Vec<String> = self
            .settings
            .iter()
            .flat_map(|settings| &settings.columns)
            .map(|column| column.name.clone())
            .collect();
        let found = hints(&self.condition.read(cx).value(), &names);
        if found.is_empty() {
            return None;
        }
        let buttons = found.into_iter().enumerate().map(|(at, (word, whole))| {
            Button::new(("hint", at))
                .ghost()
                .xsmall()
                .label(word)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.condition.update(cx, |input, cx| {
                        input.set_value(whole.clone(), window, cx);
                        input.focus(window, cx);
                    });
                    cx.notify();
                }))
        });
        Some(h_flex().px_1().gap_1().children(buttons).into_any_element())
    }

    pub fn grid(&self) -> Option<&Entity<GridView>> {
        self.grid.as_ref()
    }

    pub fn set_fetch_size(&mut self, size: String, window: &mut Window, cx: &mut Context<Self>) {
        self.fetch_size
            .update(cx, |input, cx| input.set_value(size, window, cx));
    }

    /// Rows of one page, as typed; the default when that is no positive number.
    pub fn fetch_size(&self, cx: &App) -> usize {
        let typed = self.fetch_size.read(cx).value().trim().parse().ok();
        typed.filter(|size| *size > 0).unwrap_or(FETCH_SIZE)
    }

    /// Asks for the result under a new condition and remembers it.
    pub fn apply(&mut self, condition: String, cx: &mut Context<Self>) {
        if self.history[self.at] != condition {
            // A new condition forgets those which were gone back from
            self.history.truncate(self.at + 1);
            self.history.push(condition.clone());
            if self.history.len() > HISTORY {
                self.history.remove(0);
            }
            self.at = self.history.len() - 1;
        }
        cx.emit(ResultsEvent::Filter(condition));
        cx.notify();
    }

    /// Goes back or forward among the applied conditions.
    pub fn travel(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let to = if forward {
            self.at + 1
        } else {
            self.at.saturating_sub(1)
        };
        self.go_back_to(to, window, cx);
    }

    /// Applies a condition of the history again.
    pub fn go_back_to(&mut self, to: usize, window: &mut Window, cx: &mut Context<Self>) {
        let to = to.min(self.history.len() - 1);
        if to != self.at {
            self.at = to;
            let condition = self.history[to].clone();
            self.condition.update(cx, |input, cx| {
                input.set_value(condition.clone(), window, cx)
            });
            cx.emit(ResultsEvent::Filter(condition));
            cx.notify();
        }
    }

    /// Shows only the loaded rows which hold the text, without asking the database.
    pub fn filter_loaded(&mut self, text: &str, cx: &mut Context<Self>) {
        // Only an expression can be refused, and this is plain text
        let filter = (!text.is_empty())
            .then(|| Filter::new(text, false, false, false).ok())
            .flatten();
        self.change(cx, |grid| drop(grid.filter(filter)));
    }

    fn change(&mut self, cx: &mut Context<Self>, change: impl FnOnce(&mut Grid)) {
        if let Some(grid) = &self.grid {
            grid.update(cx, |view, cx| view.change(cx, change));
            cx.notify();
        }
    }

    /// The first, previous, next or last row.
    fn go(&mut self, to: impl FnOnce(usize, usize) -> usize, cx: &mut Context<Self>) {
        if let Some(grid) = &self.grid {
            grid.update(cx, |view, cx| {
                let grid = &view.state.read(cx).delegate().grid;
                let cursor = grid.selection.as_ref().map(|s| s.cursor);
                let cursor = cursor.unwrap_or(Place { row: 0, column: 0 });
                let row = to(cursor.row, grid.rows().saturating_sub(1));
                view.go_to(Place { row, ..cursor }, cx);
            });
        }
    }

    fn button(
        &self,
        key: &'static str,
        enabled: bool,
        cx: &mut Context<Self>,
        click: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> Button {
        let button = match image(key) {
            // the three which change the database keep their names, as in DBeaver
            Some(name) if matches!(key, "results.save" | "results.cancel") => {
                Button::new(key).child(icon(name)).child(tr(key))
            }
            Some(name) => Button::new(key).child(icon(name)).tooltip(tr(key)),
            None => Button::new(key).label(tr(key)),
        };
        button
            .ghost()
            .xsmall()
            .disabled(!enabled)
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| click(this, window, cx)))
    }

    /// The conditions which were applied, the newest first.
    fn history_menu(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let view = cx.weak_entity();
        let history: Vec<(usize, SharedString)> = self
            .history
            .iter()
            .enumerate()
            .rev()
            .filter(|(_, condition)| !condition.is_empty())
            .map(|(at, condition)| (at, condition.trim().to_owned().into()))
            .collect();
        let at = self.at;
        Button::new("results.history")
            .label("▾")
            .tooltip(tr("results.history"))
            .ghost()
            .xsmall()
            .disabled(history.is_empty())
            .dropdown_menu(move |mut menu, _, _| {
                for (to, condition) in history.clone() {
                    let view = view.clone();
                    let entry = PopupMenuItem::new(condition).checked(to == at);
                    menu = menu.item(entry.on_click(move |_, window, cx| {
                        _ = view.update(cx, |view, cx| view.go_back_to(to, window, cx));
                    }));
                }
                menu
            })
    }

    /// The list beside "Save".
    fn save_menu(&self, dirty: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let view = cx.weak_entity();
        Button::new("results.save_menu")
            .label("▾")
            .tooltip(tr("results.save_menu"))
            .ghost()
            .xsmall()
            .dropdown_menu(move |menu, _, _| {
                let entry = |key, event: ResultsEvent| {
                    let view = view.clone();
                    PopupMenuItem::new(tr(key)).on_click(move |_, _, cx| {
                        _ = view.update(cx, |_, cx| cx.emit(event.clone()));
                    })
                };
                let commit = ResultsEvent::Save { commit: true };
                menu.item(entry("results.save_commit", commit).disabled(!dirty))
                    .item(entry(
                        "results.confirm_save",
                        ResultsEvent::ToggleConfirmSave,
                    ))
            })
    }

    fn ask(
        &self,
        key: &'static str,
        enabled: bool,
        event: ResultsEvent,
        cx: &mut Context<Self>,
    ) -> Button {
        self.button(key, enabled, cx, move |_, _, cx| cx.emit(event.clone()))
    }

    /// The count of rows and the time of the query.
    pub fn status(&self, cx: &App) -> SharedString {
        let Some(grid) = &self.grid else {
            return SharedString::default();
        };
        let delegate = grid.read(cx).state.read(cx).delegate();
        let rows = delegate.grid.rows();
        let more = if delegate.more { "+" } else { "" };
        let time = self.elapsed.unwrap_or_default().as_secs_f64();
        let total = match self
            .side
            .get("count")
            .and_then(|query| query.answer.as_ref())
        {
            Some(Ok(answer)) => match answer.rows.first().and_then(|row| row.first()) {
                Some(Value::Int(total)) => format!(" · {} {total}", tr("results.total")),
                _ => String::new(),
            },
            Some(Err(error)) => format!(" · {error}"),
            None => String::new(),
        };
        format!("{}: {rows}{more}{total} · {time:.3} s", tr("results.rows")).into()
    }
}

/// The CE icon of a button.
fn image(key: &str) -> Option<&'static str> {
    Some(match key {
        "results.back" => "back",
        "results.forward" => "forward",
        "results.clear" => "filter_reset",
        "results.apply" => "filter_apply",
        "results.settings" => "filter_config",
        "results.refresh" => "resultset_refresh",
        "results.save" => "save_to_database",
        "results.cancel" => "revert",
        "results.edit" => "row_edit",
        "results.add" => "row_add",
        "results.duplicate" => "row_copy",
        "results.delete" => "row_delete",
        "results.first" => "resultset_first",
        "results.previous" => "resultset_previous",
        "results.next" => "resultset_next",
        "results.last" => "resultset_last",
        "results.fetch" => "resultset_fetch_page",
        "results.fetch_all" => "resultset_fetch_all",
        "results.export" => "table_export",
        _ => return None,
    })
}

impl Render for ResultsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let state = self.grid.as_ref().map(|g| g.read(cx).state.read(cx));
        let shown = state.is_some();
        let dirty = state.is_some_and(|s| s.delegate().grid.table.is_dirty());
        let more = state.is_some_and(|s| s.delegate().more);
        let writable = shown && !self.read_only;
        let count = self.count_query().filter(|_| more);
        let filters = h_flex()
            .gap_1()
            .p_1()
            .child(div().flex_1().child(Input::new(&self.condition).xsmall()))
            .child(self.button("results.apply", shown, cx, |this, _, cx| {
                let text = this.condition.read(cx).value().to_string();
                this.apply(text, cx);
            }))
            .child(self.button("results.settings", shown, cx, |this, _, cx| {
                this.toggle_settings(cx)
            }))
            .child(
                self.button("results.back", self.at > 0, cx, |this, window, cx| {
                    this.travel(false, window, cx)
                }),
            )
            .child(self.button(
                "results.forward",
                self.at + 1 < self.history.len(),
                cx,
                |this, window, cx| this.travel(true, window, cx),
            ))
            .child(self.history_menu(cx))
            .child(self.button("results.clear", shown, cx, |this, window, cx| {
                this.condition
                    .update(cx, |input, cx| input.set_value("", window, cx));
                this.local
                    .update(cx, |input, cx| input.set_value("", window, cx));
                this.filter_loaded("", cx);
                this.apply(String::new(), cx);
            }))
            .child(div().w(px(220.)).child(Input::new(&self.local).xsmall()));
        let rows = h_flex()
            .flex_wrap()
            .items_center()
            .gap_1()
            .p_1()
            .child(self.ask("results.refresh", shown, ResultsEvent::Refresh, cx))
            .child(self.ask(
                "results.save",
                dirty,
                ResultsEvent::Save { commit: false },
                cx,
            ))
            .child(self.save_menu(dirty, cx))
            .child(self.button("results.cancel", dirty, cx, |this, _, cx| {
                this.change(cx, Grid::revert)
            }))
            .child(
                self.button("results.edit", writable, cx, |this, window, cx| {
                    if let Some(grid) = &this.grid {
                        grid.update(cx, |view, cx| view.edit_cell(window, cx));
                    }
                }),
            )
            .child(self.button("results.add", writable, cx, |this, _, cx| {
                this.change(cx, |grid| drop(grid.add_row(false)))
            }))
            .child(
                self.button("results.duplicate", writable, cx, |this, _, cx| {
                    this.change(cx, |grid| drop(grid.add_row(true)))
                }),
            )
            .child(self.button("results.delete", writable, cx, |this, _, cx| {
                this.change(cx, Grid::delete_rows)
            }))
            .child(self.button("results.first", shown, cx, |this, _, cx| {
                this.go(|_, _| 0, cx)
            }))
            .child(self.button("results.previous", shown, cx, |this, _, cx| {
                this.go(|row, _| row.saturating_sub(1), cx)
            }))
            .child(self.button("results.next", shown, cx, |this, _, cx| {
                this.go(|row, last| (row + 1).min(last), cx)
            }))
            .child(self.button("results.last", shown, cx, |this, _, cx| {
                this.go(|_, last| last, cx)
            }))
            .child(self.ask("results.fetch", more, ResultsEvent::FetchMore, cx))
            .child(self.ask("results.fetch_all", more, ResultsEvent::FetchAll, cx))
            .child(
                self.button("results.count", count.is_some(), cx, |this, _, cx| {
                    this.count_rows(cx)
                }),
            )
            .child(self.ask("results.export", shown, ResultsEvent::Export, cx))
            .child(
                div()
                    .w(px(70.))
                    .child(Input::new(&self.fetch_size).xsmall()),
            )
            .child(div().ml_auto().text_sm().child(self.status(cx)));
        let table = v_flex()
            .size_full()
            .child(filters)
            .children(self.hints_view(cx))
            .children(self.settings_view(cx))
            .children(self.bar_view(cx))
            .child(match &self.grid {
                _ if self.modes.presentation != modes::Presentation::Grid => self
                    .mode_view(cx)
                    .unwrap_or_else(|| div().into_any_element()),
                Some(grid) => {
                    let view = cx.weak_entity();
                    div()
                        .id("result-rows")
                        .flex_1()
                        .min_h_0()
                        .child(grid.clone())
                        .context_menu(move |menu, window, cx| {
                            let menu = generate_menu(menu, view.clone(), window, cx);
                            let menu = transform::menu(menu, view.clone(), window, cx);
                            let menu = modes::menu(menu, view.clone(), window, cx);
                            open_with_menu(menu, view.clone(), window, cx)
                        })
                        .into_any_element()
                }
                None => div()
                    .flex_1()
                    .p_2()
                    .text_color(cx.theme().muted_foreground)
                    .child(tr("results.empty"))
                    .into_any_element(),
            })
            .child(rows);
        let body = match panels::area(self, window, cx) {
            Some(area) => h_resizable(("panels", cx.entity_id()))
                .with_state(&self.split)
                .child(resizable_panel().child(table))
                .child(resizable_panel().size(px(Area::get(cx).width)).child(area))
                .into_any_element(),
            None => table.into_any_element(),
        };
        Self::mode_actions(h_flex(), cx)
            .id(PANEL)
            .when(
                self.modes.presentation == modes::Presentation::Grid,
                |panel| panel.track_focus(&self.focus),
            )
            .size_full()
            .items_stretch()
            .child(div().flex_1().min_w_0().child(body))
            .child(panels::strip(cx))
    }
}

/// "Open with" of the context menu of the result: one entry for each format of the export.
fn open_with_menu(
    menu: PopupMenu,
    view: WeakEntity<ResultsView>,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    const FORMATS: [&str; 11] = [
        "CSV", "TSV", "XLSX", "HTML", "JSON", "XML", "SQL", "Markdown", "TXT", "DbUnit", "PHP",
    ];
    menu.submenu(
        tr("results.open_with"),
        window,
        cx,
        move |mut menu, _, _| {
            for format in FORMATS {
                let view = view.clone();
                menu = menu.item(PopupMenuItem::new(format).on_click(move |_, _, cx| {
                    let _ = view.update(cx, |_, cx| cx.emit(ResultsEvent::OpenWith(format)));
                }));
            }
            menu
        },
    )
}

impl Focusable for ResultsView {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        match &self.grid {
            Some(grid) => grid.focus_handle(cx),
            None => self.focus.clone(),
        }
    }
}

impl BasePanel for ResultsView {
    fn panel_name(&self) -> &'static str {
        PANEL
    }

    /// A tab of its own closes, unless it has changes which would be lost with it.
    fn closable(&self, cx: &App) -> bool {
        let dirty = self.grid.as_ref().is_some_and(|grid| {
            let delegate = grid.read(cx).state.read(cx).delegate();
            delegate.grid.table.is_dirty()
        });
        self.number > 0 && !dirty
    }
}

impl Panel for ResultsView {
    fn title(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        match self.number {
            0 => tr("results.title"),
            n => format!("{} {}", tr("results.title"), n + 1),
        }
    }
}
