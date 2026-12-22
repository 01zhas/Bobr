//! The result grid: a virtual table over a [`bobr_data::Table`] with a rectangular selection.
//!
//! Only the cells in the window are built. The grid sorts and filters the rows it has; it never
//! runs a query. When the user scrolls to the end of a result which has more rows, it says
//! [`GridEvent::NeedRows`].

mod model;

pub use model::{Columns, CopyFormat, CopyRefused, Grid, NULL_LABEL, Place, Selection, one_line};

use bobr_data::{SortKey, SortRule, Value};
use gpui_kit::component::{
    ActiveTheme as _,
    table::{Column, ColumnSort, DataTable, TableDelegate, TableEvent, TableState},
};
use gpui_kit::prelude::*;
use gpui_kit::{
    App, ClipboardItem, Context, Entity, EventEmitter, FocusHandle, Focusable, KeyBinding,
    MouseButton, MouseDownEvent, MouseMoveEvent, Pixels, Window, actions, div, px,
};

use crate::primary;

actions!(
    grid,
    [
        Up,
        Down,
        Left,
        Right,
        PageUp,
        PageDown,
        RowStart,
        RowEnd,
        ExtendUp,
        ExtendDown,
        ExtendLeft,
        ExtendRight,
        ExtendPageUp,
        ExtendPageDown,
        ExtendRowStart,
        ExtendRowEnd,
        SelectAll,
        Copy,
        CopyWithHeader
    ]
);

const CONTEXT: &str = "Grid";
/// Rows of one Page Up or Page Down.
const PAGE_ROWS: isize = 20;
const COLUMN_WIDTH: f32 = 120.;
const DIGIT_WIDTH: f32 = 8.;

/// Binds the keys of the grid. They go before those of the table of GPUI Kit, which would
/// select whole rows.
pub fn init(cx: &mut App) {
    // The table has the focus, so the bindings name it below the grid
    let context = Some("Grid > DataTable");
    cx.bind_keys([
        KeyBinding::new("up", Up, context),
        KeyBinding::new("down", Down, context),
        KeyBinding::new("left", Left, context),
        KeyBinding::new("right", Right, context),
        KeyBinding::new("pageup", PageUp, context),
        KeyBinding::new("pagedown", PageDown, context),
        KeyBinding::new("home", RowStart, context),
        KeyBinding::new("end", RowEnd, context),
        KeyBinding::new("shift-up", ExtendUp, context),
        KeyBinding::new("shift-down", ExtendDown, context),
        KeyBinding::new("shift-left", ExtendLeft, context),
        KeyBinding::new("shift-right", ExtendRight, context),
        KeyBinding::new("shift-pageup", ExtendPageUp, context),
        KeyBinding::new("shift-pagedown", ExtendPageDown, context),
        KeyBinding::new("shift-home", ExtendRowStart, context),
        KeyBinding::new("shift-end", ExtendRowEnd, context),
        KeyBinding::new(primary!("a"), SelectAll, context),
        KeyBinding::new(primary!("c"), Copy, context),
        KeyBinding::new(primary!("shift-c"), CopyWithHeader, context),
    ]);
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GridEvent {
    /// The end of the loaded rows is shown and the result has more.
    NeedRows,
    /// Nothing was copied.
    CopyRefused(CopyRefused),
}

pub struct GridDelegate {
    pub grid: Grid,
    /// The result has rows which are not loaded yet.
    pub more: bool,
    /// One comparison rule for each column of the table; missing ones are the default.
    pub rules: Vec<SortRule>,
    widths: Vec<Pixels>,
    /// The column the rows are sorted by, and whether descending.
    sorted: Option<(usize, bool)>,
    /// Cells built so far, to check that only those in the window are.
    pub built: usize,
    need_rows: bool,
}

impl GridDelegate {
    /// The table column of a column on screen; the first one holds the row numbers.
    fn column_at(&self, col_ix: usize) -> Option<usize> {
        self.grid
            .columns
            .visible()
            .get(col_ix.checked_sub(1)?)
            .copied()
    }

    fn click(&mut self, place: Place, shift: bool) {
        if shift {
            self.grid.extend(place);
        } else {
            self.grid.select(place);
        }
    }
}

impl TableDelegate for GridDelegate {
    fn columns_count(&self, _: &App) -> usize {
        self.grid.columns.visible().len() + 1
    }

    fn rows_count(&self, _: &App) -> usize {
        self.grid.rows()
    }

    fn column(&self, col_ix: usize, _: &App) -> Column {
        let Some(column) = self.column_at(col_ix) else {
            let digits = self.grid.rows().max(1).to_string().len() as f32;
            return Column::new("#", "#")
                .width(px(DIGIT_WIDTH * digits + 24.))
                .fixed_left()
                .movable(false)
                .resizable(false);
        };
        let name = self.grid.columns.names[column].clone();
        let width = self.widths.get(column).copied().unwrap_or(px(COLUMN_WIDTH));
        let sort = match self.sorted {
            Some((by, false)) if by == column => ColumnSort::Ascending,
            Some((by, true)) if by == column => ColumnSort::Descending,
            _ => ColumnSort::Default,
        };
        let shown = Column::new(column.to_string(), name)
            .width(width)
            .p_0()
            .sort(sort);
        if col_ix <= self.grid.columns.pinned() {
            shown.fixed_left()
        } else {
            shown
        }
    }

    fn render_td(
        &mut self,
        row_ix: usize,
        col_ix: usize,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        self.built += 1;
        let cell = div().id(("cell", row_ix << 16 | col_ix)).size_full();
        let Some(column) = self.column_at(col_ix) else {
            return cell
                .text_color(cx.theme().muted_foreground)
                .child((row_ix + 1).to_string());
        };
        let id = self.grid.table.order().get(row_ix).copied();
        // `None`: the page of the row is not in memory
        let value = id
            .and_then(|id| self.grid.table.row(id))
            .map(|mut row| row.swap_remove(column));
        let place = Place {
            row: row_ix,
            column: col_ix - 1,
        };
        let number = matches!(
            value,
            Some(Value::Int(_) | Value::Decimal(_) | Value::Float(_) | Value::Double(_))
        );
        cell.px_2()
            .flex()
            .items_center()
            .overflow_hidden()
            .whitespace_nowrap()
            .when(number, |cell| cell.justify_end())
            .when(value.as_ref().is_some_and(Value::is_null), |cell| {
                cell.text_color(cx.theme().muted_foreground)
            })
            .when(self.grid.is_selected(row_ix, place.column), |cell| {
                cell.bg(cx.theme().table_active)
            })
            .child(value.map_or_else(|| "…".to_owned(), |value| one_line(&value)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |table, event: &MouseDownEvent, _, cx| {
                    table.delegate_mut().click(place, event.modifiers.shift);
                    cx.notify();
                }),
            )
            .on_mouse_move(cx.listener(move |table, event: &MouseMoveEvent, _, cx| {
                if event.pressed_button == Some(MouseButton::Left) {
                    table.delegate_mut().grid.extend(place);
                    cx.notify();
                }
            }))
    }

    fn perform_sort(
        &mut self,
        col_ix: usize,
        sort: ColumnSort,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) {
        let Some(column) = self.column_at(col_ix) else {
            return;
        };
        let keys = match sort {
            ColumnSort::Default => Vec::new(),
            ColumnSort::Ascending | ColumnSort::Descending => vec![SortKey {
                column,
                descending: sort == ColumnSort::Descending,
            }],
        };
        let rule = self.rules.get(column).copied().unwrap_or(SortRule::Default);
        // The column exists, which is all that can be refused
        if self.grid.sort(&keys, rule).is_ok() {
            self.sorted = keys.first().map(|key| (key.column, key.descending));
        }
        cx.notify();
    }

    fn move_column(
        &mut self,
        col_ix: usize,
        to_ix: usize,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) {
        if let (Some(from), Some(to)) = (col_ix.checked_sub(1), to_ix.checked_sub(1)) {
            self.grid.columns.move_visible(from, to);
            // Columns are chosen by place when the selection is made
            self.grid.selection = None;
            cx.notify();
        }
    }

    fn has_more(&self, _: &App) -> bool {
        self.more && !self.need_rows
    }

    fn load_more(&mut self, _: &mut Window, cx: &mut Context<TableState<Self>>) {
        self.need_rows = true;
        cx.notify();
    }
}

pub struct GridView {
    pub state: Entity<TableState<GridDelegate>>,
}

impl EventEmitter<GridEvent> for GridView {}

impl GridView {
    pub fn new(grid: Grid, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let delegate = GridDelegate {
            grid,
            more: false,
            rules: Vec::new(),
            widths: Vec::new(),
            sorted: None,
            built: 0,
            need_rows: false,
        };
        let state = cx.new(|cx| {
            TableState::new(delegate, window, cx)
                .row_selectable(false)
                .col_selectable(false)
        });
        cx.subscribe(&state, |_, state, event, cx| {
            if let TableEvent::ColumnWidthsChanged(widths) = event {
                state.update(cx, |state, _| {
                    let delegate = state.delegate_mut();
                    let columns = delegate.grid.columns.names.len();
                    delegate.widths.resize(columns, px(COLUMN_WIDTH));
                    for (col_ix, width) in widths.iter().enumerate() {
                        if let Some(column) = delegate.column_at(col_ix) {
                            delegate.widths[column] = *width;
                        }
                    }
                });
            }
        })
        .detach();
        cx.observe(&state, |_, state, cx| {
            // Asked while drawing, told to the owner afterwards
            if state.read(cx).delegate().need_rows {
                cx.emit(GridEvent::NeedRows);
            }
            cx.notify();
        })
        .detach();
        Self { state }
    }

    /// Changes rows or columns and draws them anew. Use it for appended rows too.
    pub fn update<R>(
        &mut self,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut GridDelegate) -> R,
    ) -> R {
        self.state.update(cx, |state, cx| {
            state.delegate_mut().need_rows = false;
            let result = change(state.delegate_mut());
            state.refresh(cx);
            cx.notify();
            result
        })
    }

    fn step(&mut self, rows: isize, columns: isize, extend: bool, cx: &mut Context<Self>) {
        self.state.update(cx, |state, cx| {
            let grid = &mut state.delegate_mut().grid;
            let place = grid.neighbor(rows, columns);
            if extend {
                grid.extend(place);
            } else {
                grid.select(place);
            }
            state.scroll_to_row(place.row, cx);
            state.scroll_to_col(place.column + 1, cx);
            cx.notify();
        });
    }

    fn copy(&mut self, header: bool, cx: &mut Context<Self>) {
        let copied = self
            .state
            .read(cx)
            .delegate()
            .grid
            .copy(CopyFormat::Tabs, header);
        match copied {
            Ok(text) if !text.is_empty() => cx.write_to_clipboard(ClipboardItem::new_string(text)),
            Ok(_) => {}
            Err(refused) => cx.emit(GridEvent::CopyRefused(refused)),
        }
    }
}

impl Focusable for GridView {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.state.focus_handle(cx)
    }
}

impl Render for GridView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        macro_rules! moves {
            ($element:expr, $($action:ident => $rows:expr, $columns:expr, $extend:expr;)*) => {
                $element$(.on_action(cx.listener(|this, _: &$action, _, cx| {
                    this.step($rows, $columns, $extend, cx)
                })))*
            };
        }
        let element = div().size_full().key_context(CONTEXT);
        moves!(element,
            Up => -1, 0, false;
            Down => 1, 0, false;
            Left => 0, -1, false;
            Right => 0, 1, false;
            PageUp => -PAGE_ROWS, 0, false;
            PageDown => PAGE_ROWS, 0, false;
            RowStart => 0, isize::MIN, false;
            RowEnd => 0, isize::MAX, false;
            ExtendUp => -1, 0, true;
            ExtendDown => 1, 0, true;
            ExtendLeft => 0, -1, true;
            ExtendRight => 0, 1, true;
            ExtendPageUp => -PAGE_ROWS, 0, true;
            ExtendPageDown => PAGE_ROWS, 0, true;
            ExtendRowStart => 0, isize::MIN, true;
            ExtendRowEnd => 0, isize::MAX, true;
        )
        .on_action(cx.listener(|this, _: &SelectAll, _, cx| {
            this.state.update(cx, |state, cx| {
                state.delegate_mut().grid.select_all();
                cx.notify();
            });
        }))
        .on_action(cx.listener(|this, _: &Copy, _, cx| this.copy(false, cx)))
        .on_action(cx.listener(|this, _: &CopyWithHeader, _, cx| this.copy(true, cx)))
        .child(DataTable::new(&self.state).stripe(true))
    }
}
