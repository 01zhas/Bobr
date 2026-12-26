//! The result grid: a virtual table over a [`bobr_data::Table`] with a rectangular selection.
//!
//! Only the cells in the window are built. The grid sorts and filters the rows it has; it never
//! runs a query. When the user scrolls to the end of a result which has more rows, it says
//! [`GridEvent::NeedRows`].

mod arrange;
mod dialogs;
mod edit;
mod format;
mod model;
mod nested;
mod special;

pub use format::Formats;
use model::one_line_of;
pub use model::{Columns, CopyFormat, CopyRefused, Grid, NULL_LABEL, Place, Selection, one_line};
pub use special::{CopySettings, PasteSettings, parse_lines};

use std::cell::Cell;
use std::rc::Rc;

use bobr_data::{RowId, SortKey, SortRule, Value};
use bobr_workspace::virtual_model::Color;
use gpui_kit::component::{
    ActiveTheme as _,
    input::{Input, InputEvent, InputState},
    table::{Column, ColumnSort, DataTable, TableDelegate, TableEvent, TableState},
};
use gpui_kit::prelude::*;
use gpui_kit::{
    App, ClipboardItem, Context, Entity, EventEmitter, FocusHandle, Focusable, KeyBinding,
    MouseButton, MouseDownEvent, MouseMoveEvent, Pixels, Window, actions, canvas, div, px,
};

use crate::policy::Policy;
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
        CopyWithHeader,
        EditCell,
        CancelEdit,
        AddRow,
        DuplicateRow,
        DeleteRows,
        ResetCells,
        Undo,
        Revert,
        AddRowBefore,
        DuplicateRowBefore,
        CopyFromAbove,
        CopyFromBelow,
        Paste,
        SelectRows,
        SelectColumns,
        MoveColumnLeft,
        MoveColumnRight,
        HideColumns,
        ShowColumns,
        HideEmptyColumns,
        PinColumns,
        UnpinColumns,
        FitColumns,
        FitScreen,
        SetDefault,
        GenerateUuid,
        AdvancedCopy,
        AdvancedPaste,
        CopyColumnNames,
        CopyRowNumbers,
        ToggleNested,
        ZoomIn,
        ZoomOut
    ]
);

const CONTEXT: &str = "Grid";
/// Rows of one Page Up or Page Down.
const PAGE_ROWS: isize = 20;
const COLUMN_WIDTH: f32 = 120.;
const DIGIT_WIDTH: f32 = 8.;
/// Room left beside the columns when they are made to fit the grid.
const SCROLLBAR_WIDTH: f32 = 16.;
/// The text of a cell without zoom.
const FONT_SIZE: f32 = 14.;
/// One step of zooming, and how far it goes either way.
const ZOOM_STEP: f32 = 0.1;
const ZOOM_LIMITS: (f32, f32) = (0.7, 2.0);
/// Rows which are read to fit the width of a column, and the widest it becomes.
const FIT_ROWS: usize = 1000;
const FIT_WIDTH: f32 = 600.;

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
        KeyBinding::new(primary!("shift-c"), AdvancedCopy, context),
        KeyBinding::new(primary!("shift-v"), AdvancedPaste, context),
        KeyBinding::new("ctrl-backspace", SetDefault, context),
        // The keys of `plugin.xml` of the result viewer
        KeyBinding::new("enter", EditCell, context),
        KeyBinding::new("alt-insert", AddRow, context),
        KeyBinding::new(primary!("alt-insert"), DuplicateRow, context),
        KeyBinding::new("alt-delete", DeleteRows, context),
        KeyBinding::new("escape", ResetCells, context),
        KeyBinding::new(primary!("z"), Undo, context),
        KeyBinding::new(primary!("r"), Revert, context),
        KeyBinding::new("shift-alt-insert", AddRowBefore, context),
        KeyBinding::new(primary!("shift-alt-insert"), DuplicateRowBefore, context),
        KeyBinding::new(primary!("d"), CopyFromAbove, context),
        KeyBinding::new(primary!("alt-d"), CopyFromBelow, context),
        KeyBinding::new(primary!("v"), Paste, context),
        KeyBinding::new(primary!("alt-r"), SelectRows, context),
        KeyBinding::new(primary!("alt-c"), SelectColumns, context),
        KeyBinding::new("alt-shift-left", MoveColumnLeft, context),
        KeyBinding::new("alt-shift-right", MoveColumnRight, context),
        KeyBinding::new("alt-shift-h", HideColumns, context),
        KeyBinding::new("alt-shift-t", ShowColumns, context),
        KeyBinding::new("alt-shift-c", CopyColumnNames, context),
        KeyBinding::new("alt-0", ZoomIn, context),
        KeyBinding::new("alt-9", ZoomOut, context),
        KeyBinding::new("escape", CancelEdit, Some("Grid > DataTable > Input")),
    ]);
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GridEvent {
    /// The end of the loaded rows is shown and the result has more.
    NeedRows,
    /// Nothing was copied.
    CopyRefused(CopyRefused),
    /// The value of this cell is not edited as text; it needs a value editor.
    OpenValue { row: RowId, column: usize },
    /// The whole of a value of which only the beginning is here was asked for.
    LoadValue { row: RowId, column: usize },
    /// The typed text is no value of the column, or the row cannot be changed. The message is in
    /// English.
    EditRefused(String),
}

type Rgb = (u8, u8, u8);

/// The columns which make the groups of the stripes, and the colors of the two kinds of group.
pub type Striping = (Vec<usize>, [Option<Rgb>; 2]);

/// The background and the text color of the cell of `column` in this row: each from the last
/// rule which has one.
fn row_color(
    colors: &[(usize, Color)],
    row: &[Value],
    column: usize,
) -> (Option<Rgb>, Option<Rgb>) {
    let (mut background, mut ink) = (None, None);
    for (at, rule) in colors.iter().rev() {
        if rule.single_column && *at != column {
            continue;
        }
        let Some(text) = row.get(*at).map(|value| value.text()) else {
            continue;
        };
        if !rule.matches(text.as_deref()) {
            continue;
        }
        background = background.or_else(|| rule.background_of(text.as_deref()));
        ink = ink.or_else(|| rule.foreground_of(text.as_deref()));
    }
    (background, ink)
}

/// For each row, whether it takes the first color: rows with the same values in `columns`
/// as the row before stay with it, others change over.
fn groups(rows: impl Iterator<Item = Vec<String>>) -> Vec<bool> {
    let mut first = true;
    let mut before: Option<Vec<String>> = None;
    rows.map(|row| {
        if before.as_ref().is_some_and(|before| *before != row) {
            first = !first;
        }
        before = Some(row);
        first
    })
    .collect()
}

pub struct GridDelegate {
    pub grid: Grid,
    /// The result has rows which are not loaded yet.
    pub more: bool,
    /// One comparison rule for each column of the table; missing ones are the default.
    pub rules: Vec<SortRule>,
    pub widths: Vec<Pixels>,
    /// The column the rows are sorted by, and whether descending.
    pub sorted: Option<(usize, bool)>,
    /// The color rules of the table, each with the column it reads.
    pub colors: Vec<(usize, Color)>,
    stripes: Option<Striping>,
    /// Which shown rows take the first stripe color, and the revision they were found at.
    striped: (u64, Vec<bool>),
    /// Grows with each change of rows or columns.
    pub revision: u64,
    /// How much larger or smaller than usual the cells are.
    pub zoom: f32,
    /// Cells built so far, to check that only those in the window are.
    pub built: usize,
    need_rows: bool,
    /// The cell under edit, named by row id so that it follows its row.
    editor: Option<(RowId, usize, Entity<InputState>)>,
}

impl GridDelegate {
    pub fn paint(&mut self, colors: Vec<(usize, Color)>, stripes: Option<Striping>) {
        self.colors = colors;
        self.stripes = stripes;
        self.striped = (0, Vec::new());
    }

    fn stripe(&mut self, row_ix: usize) -> Option<Rgb> {
        let (columns, colors) = self.stripes.as_ref()?;
        let table = &self.grid.table;
        if self.striped.0 != self.revision || self.striped.1.len() != table.order().len() {
            let keys = table.order().iter().map(|&id| {
                let row = self.grid.row(id).unwrap_or_default();
                let key = columns.iter().map(|&at| format!("{:?}", row.get(at)));
                key.collect()
            });
            self.striped = (self.revision, groups(keys));
        }
        let first = *self.striped.1.get(row_ix)?;
        colors[usize::from(!first)]
    }

    /// The table column of a column on screen; the first one holds the row numbers.
    fn column_at(&self, col_ix: usize) -> Option<usize> {
        self.grid
            .columns
            .visible()
            .get(col_ix.checked_sub(1)?)
            .copied()
    }

    fn click(&mut self, place: Place, shift: bool, secondary: bool) {
        if secondary {
            self.grid.add_selection(place);
        } else if shift {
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
        let width = width * self.zoom;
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
            .and_then(|id| self.grid.row(id))
            .map(|mut row| self.grid.readable(column, row.swap_remove(column)));
        let place = Place {
            row: row_ix,
            column: col_ix - 1,
        };
        let (painted, ink) = id
            .filter(|_| !self.colors.is_empty())
            .and_then(|id| self.grid.row(id))
            .map_or((None, None), |row| row_color(&self.colors, &row, column));
        let painted = painted.or_else(|| self.stripe(row_ix));
        let formats = &self.grid.formats;
        let number = matches!(
            value,
            Some(Value::Int(_) | Value::Decimal(_) | Value::Float(_) | Value::Double(_))
        );
        let date = matches!(
            value,
            Some(
                Value::Date(_)
                    | Value::Time(_)
                    | Value::TimeTz(..)
                    | Value::Timestamp(_)
                    | Value::TimestampTz { .. }
            )
        );
        let right = number && formats.right_numbers || date && formats.right_dates;
        let shown = value
            .as_ref()
            .and_then(|value| self.grid.transformed(column, value));
        // a transformed number is read as what it became
        let right = right && shown.is_none();
        if let (Some(id), Some((row, edited, input))) = (id, &self.editor)
            && (*row, *edited) == (id, column)
        {
            return cell.child(Input::new(input));
        }
        let removed = id.is_some_and(|id| self.grid.table.is_removed(id));
        let added = id.is_some_and(|id| self.grid.table.is_added(id));
        let edited = id.is_some_and(|id| self.grid.table.is_edited(id, column));
        // the description of a foreign key, once the dictionary has read it
        let label = self.grid.labels.get(&column).and_then(|labels| {
            let key = value.as_ref()?.text()?;
            labels.get(&key).cloned()
        });
        cell.px_2()
            .text_size(px(FONT_SIZE * self.zoom))
            .flex()
            .gap_2()
            .items_center()
            .overflow_hidden()
            .whitespace_nowrap()
            .when(right, |cell| cell.justify_end())
            .when(value.as_ref().is_some_and(Value::is_null), |cell| {
                cell.text_color(cx.theme().muted_foreground)
            })
            .when_some(painted, |cell, (r, g, b)| {
                // see-through, so that the text reads in a dark theme too
                let color = u32::from_be_bytes([r, g, b, 0x55]);
                cell.bg(gpui_kit::rgba(color))
            })
            .when_some(ink, |cell, (r, g, b)| {
                cell.text_color(gpui_kit::rgb(u32::from_be_bytes([0, r, g, b])))
            })
            .when(edited, |cell| cell.bg(cx.theme().warning.opacity(0.35)))
            .when(added, |cell| cell.bg(cx.theme().success.opacity(0.25)))
            .when(removed, |cell| {
                cell.bg(cx.theme().danger.opacity(0.25)).line_through()
            })
            .when(self.grid.is_selected(row_ix, place.column), |cell| {
                cell.border_1()
                    .border_color(cx.theme().primary)
                    .when(!edited && !added && !removed, |cell| {
                        cell.bg(cx.theme().table_active)
                    })
            })
            .child(match shown {
                Some(shown) => one_line_of(Some(shown)),
                None => value.map_or_else(
                    || "…".to_owned(),
                    |value| one_line_of(self.grid.formats.text(&value)),
                ),
            })
            .children(label.map(|label| {
                div()
                    .text_color(cx.theme().muted_foreground)
                    .child(one_line_of(Some(label)))
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |table, event: &MouseDownEvent, window, cx| {
                    let keys = event.modifiers;
                    table
                        .delegate_mut()
                        .click(place, keys.shift, keys.secondary(cx));
                    if event.click_count == 2 {
                        window.dispatch_action(Box::new(EditCell), cx);
                    }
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
    /// The width of the grid as it was drawn last.
    width: Rc<Cell<Pixels>>,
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
            colors: Vec::new(),
            stripes: None,
            striped: (0, Vec::new()),
            zoom: 1.,
            built: 0,
            revision: 0,
            need_rows: false,
            editor: None,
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
                            delegate.widths[column] = *width / delegate.zoom;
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
        let width = Rc::default();
        Self { state, width }
    }

    /// Changes rows or columns and draws them anew. Use it for appended rows too.
    pub fn update<R>(
        &mut self,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut GridDelegate) -> R,
    ) -> R {
        self.state.update(cx, |state, cx| {
            state.delegate_mut().need_rows = false;
            state.delegate_mut().revision += 1;
            let result = change(state.delegate_mut());
            state.refresh(cx);
            cx.notify();
            result
        })
    }

    /// Selects a cell and scrolls to it.
    pub(crate) fn go_to(&mut self, place: Place, cx: &mut Context<Self>) {
        self.state.update(cx, |state, cx| {
            state.delegate_mut().grid.select(place);
            state.scroll_to_row(place.row, cx);
            cx.notify();
        });
    }

    pub(crate) fn step(
        &mut self,
        rows: isize,
        columns: isize,
        extend: bool,
        cx: &mut Context<Self>,
    ) {
        self.state.update(cx, |state, cx| {
            let grid = &mut state.delegate_mut().grid;
            let place = grid.neighbor(rows, columns);
            if extend {
                // as in DBeaver a result starts on its first cell, which a range begins at
                if grid.selection.is_none() {
                    grid.select(Place { row: 0, column: 0 });
                }
                grid.extend(place);
            } else {
                grid.select(place);
            }
            state.scroll_to_row(place.row, cx);
            state.scroll_to_col(place.column + 1, cx);
            cx.notify();
        });
    }

    pub(crate) fn change(&mut self, cx: &mut Context<Self>, change: impl FnOnce(&mut Grid)) {
        if Policy::of(cx).edit {
            return;
        }
        self.update(cx, |delegate| {
            delegate.editor = None;
            change(&mut delegate.grid);
        });
    }

    pub(crate) fn edit_cell(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // The field passes Enter on: it ends the edit
        if self.state.read(cx).delegate().editor.is_some() {
            self.finish_edit(true, cx);
            self.state.focus_handle(cx).focus(window, cx);
            return;
        }
        if Policy::of(cx).edit {
            return;
        }
        let grid = &self.state.read(cx).delegate().grid;
        let Some((row, column)) = grid.selection.as_ref().and_then(|s| grid.cell(s.cursor)) else {
            return;
        };
        let Some(text) = grid.editable(row, column) else {
            cx.emit(GridEvent::OpenValue { row, column });
            return;
        };
        let input = cx.new(|cx| InputState::new(window, cx).default_value(text));
        cx.subscribe(&input, |this, input, event: &InputEvent, cx| {
            let delegate = this.state.read(cx).delegate();
            let current = delegate.editor.as_ref().is_some_and(|e| e.2 == input);
            if current && matches!(event, InputEvent::Blur) {
                this.finish_edit(true, cx);
            }
        })
        .detach();
        // Typing replaces the value
        input.update(cx, |input, cx| input.select_all(window, cx));
        input.focus_handle(cx).focus(window, cx);
        self.update(cx, |delegate| delegate.editor = Some((row, column, input)));
    }

    /// Closes the editor of a cell, taking its text or not.
    pub fn finish_edit(&mut self, keep: bool, cx: &mut Context<Self>) {
        let editor = self.update(cx, |delegate| delegate.editor.take());
        let Some((row, column, input)) = editor.filter(|_| keep) else {
            return;
        };
        let text = input.read(cx).value().to_string();
        let set = self.update(cx, |delegate| delegate.grid.set_text(row, column, text));
        if let Err(error) = set {
            cx.emit(GridEvent::EditRefused(error.to_string()));
        }
    }

    /// Changes what is shown: columns and selection, not values.
    pub fn arrange(&mut self, cx: &mut Context<Self>, change: impl FnOnce(&mut Grid)) {
        self.update(cx, |delegate| {
            delegate.editor = None;
            change(&mut delegate.grid);
        });
    }

    pub fn fit_columns(&mut self, cx: &mut Context<Self>) {
        self.update(cx, |delegate| {
            let grid = &delegate.grid;
            delegate
                .widths
                .resize(grid.columns.names.len(), px(COLUMN_WIDTH));
            for column in grid.columns.visible() {
                let chars = grid.text_width(column, FIT_ROWS) as f32;
                delegate.widths[column] = px((chars * DIGIT_WIDTH + 24.).min(FIT_WIDTH));
            }
        });
    }

    /// Makes the columns together as wide as the grid is, keeping their proportions.
    pub fn fit_screen(&mut self, cx: &mut Context<Self>) {
        let width = self.width.get();
        self.update(cx, |delegate| {
            let columns = delegate.grid.columns.visible();
            delegate
                .widths
                .resize(delegate.grid.columns.names.len(), px(COLUMN_WIDTH));
            let digits = delegate.grid.rows().max(1).to_string().len() as f32;
            let free = width - px(DIGIT_WIDTH * digits + 24. + SCROLLBAR_WIDTH);
            let free = free / delegate.zoom;
            let used = columns
                .iter()
                .fold(px(0.), |sum, &column| sum + delegate.widths[column]);
            if free <= px(0.) || used <= px(0.) {
                return;
            }
            let ratio = free / used;
            for column in columns {
                delegate.widths[column] *= ratio;
            }
        });
    }

    fn zoom(&mut self, by: f32, cx: &mut Context<Self>) {
        self.update(cx, |delegate| {
            delegate.zoom = (delegate.zoom + by).clamp(ZOOM_LIMITS.0, ZOOM_LIMITS.1);
        });
    }

    fn paste(&mut self, cx: &mut Context<Self>) {
        let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) else {
            return;
        };
        let mut refused = None;
        self.change(cx, |grid| refused = grid.paste(&text).err());
        if let Some(error) = refused {
            cx.emit(GridEvent::EditRefused(error.to_string()));
        }
    }

    fn copy_with(&mut self, settings: &CopySettings, cx: &mut Context<Self>) {
        if Policy::of(cx).copy {
            return;
        }
        let copied = self.state.read(cx).delegate().grid.copy_special(settings);
        match copied {
            Ok(text) if !text.is_empty() => cx.write_to_clipboard(ClipboardItem::new_string(text)),
            Ok(_) => {}
            Err(refused) => cx.emit(GridEvent::CopyRefused(refused)),
        }
    }

    fn paste_with(&mut self, settings: &PasteSettings, cx: &mut Context<Self>) {
        let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) else {
            return;
        };
        let mut refused = None;
        self.change(cx, |grid| {
            refused = grid.paste_special(&text, settings).err();
        });
        if let Some(error) = refused {
            cx.emit(GridEvent::EditRefused(error.to_string()));
        }
    }

    /// Puts text which names what is selected on the clipboard.
    fn copy_names(&mut self, text: impl FnOnce(&Grid) -> String, cx: &mut Context<Self>) {
        if Policy::of(cx).copy {
            return;
        }
        let text = text(&self.state.read(cx).delegate().grid);
        if !text.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    fn copy(&mut self, header: bool, cx: &mut Context<Self>) {
        if Policy::of(cx).copy {
            return;
        }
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
        let odd_rows = self.state.read(cx).delegate().grid.formats.odd_rows;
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
        .on_action(cx.listener(|this, _: &EditCell, window, cx| this.edit_cell(window, cx)))
        .on_action(cx.listener(|this, _: &CancelEdit, window, cx| {
            this.finish_edit(false, cx);
            this.state.focus_handle(cx).focus(window, cx);
        }))
        .on_action(cx.listener(|this, _: &AddRow, _, cx| {
            // A place under the cursor and a value for each column are always right
            this.change(cx, |grid| drop(grid.add_row(false)));
        }))
        .on_action(cx.listener(|this, _: &DuplicateRow, _, cx| {
            this.change(cx, |grid| drop(grid.add_row(true)));
        }))
        .on_action(cx.listener(|this, _: &DeleteRows, _, cx| this.change(cx, Grid::delete_rows)))
        .on_action(cx.listener(|this, _: &ResetCells, _, cx| {
            this.change(cx, Grid::reset_selected);
        }))
        .on_action(cx.listener(|this, _: &Undo, _, cx| this.change(cx, Grid::undo)))
        .on_action(cx.listener(|this, _: &Revert, _, cx| this.change(cx, Grid::revert)))
        .on_action(cx.listener(|this, _: &AddRowBefore, _, cx| {
            this.change(cx, |grid| drop(grid.add_row_before(false)));
        }))
        .on_action(cx.listener(|this, _: &DuplicateRowBefore, _, cx| {
            this.change(cx, |grid| drop(grid.add_row_before(true)));
        }))
        .on_action(cx.listener(|this, _: &CopyFromAbove, _, cx| {
            this.change(cx, |grid| grid.copy_from_neighbor(false));
        }))
        .on_action(cx.listener(|this, _: &CopyFromBelow, _, cx| {
            this.change(cx, |grid| grid.copy_from_neighbor(true));
        }))
        .on_action(cx.listener(|this, _: &Paste, _, cx| this.paste(cx)))
        .on_action(cx.listener(|this, _: &SelectRows, _, cx| this.arrange(cx, Grid::select_rows)))
        .on_action(cx.listener(|this, _: &SelectColumns, _, cx| {
            this.arrange(cx, Grid::select_columns);
        }))
        .on_action(cx.listener(|this, _: &MoveColumnLeft, _, cx| {
            this.arrange(cx, |grid| grid.move_column(false));
        }))
        .on_action(cx.listener(|this, _: &MoveColumnRight, _, cx| {
            this.arrange(cx, |grid| grid.move_column(true));
        }))
        .on_action(cx.listener(|this, _: &HideColumns, _, cx| {
            this.arrange(cx, Grid::hide_columns);
        }))
        .on_action(cx.listener(|this, _: &ToggleNested, _, cx| {
            this.arrange(cx, Grid::toggle_nested);
        }))
        .on_action(cx.listener(|this, _: &ShowColumns, _, cx| {
            this.arrange(cx, |grid| grid.columns.show_all());
        }))
        .on_action(cx.listener(|this, _: &HideEmptyColumns, _, cx| {
            this.arrange(cx, Grid::hide_empty);
        }))
        .on_action(cx.listener(|this, _: &PinColumns, _, cx| {
            this.arrange(cx, |grid| grid.pin_columns(true));
        }))
        .on_action(cx.listener(|this, _: &UnpinColumns, _, cx| {
            this.arrange(cx, |grid| grid.pin_columns(false));
        }))
        .on_action(cx.listener(|this, _: &FitColumns, _, cx| this.fit_columns(cx)))
        .on_action(cx.listener(|this, _: &FitScreen, _, cx| this.fit_screen(cx)))
        .on_action(cx.listener(|this, _: &SetDefault, _, cx| this.change(cx, Grid::set_default)))
        .on_action(
            cx.listener(|this, _: &GenerateUuid, _, cx| this.change(cx, Grid::generate_uuid)),
        )
        .on_action(cx.listener(|this, _: &AdvancedCopy, window, cx| this.advanced_copy(window, cx)))
        .on_action(
            cx.listener(|this, _: &AdvancedPaste, window, cx| this.advanced_paste(window, cx)),
        )
        .on_action(cx.listener(|this, _: &CopyColumnNames, _, cx| {
            this.copy_names(Grid::column_names, cx);
        }))
        .on_action(cx.listener(|this, _: &CopyRowNumbers, _, cx| {
            this.copy_names(Grid::row_numbers, cx);
        }))
        .on_action(cx.listener(|this, _: &ZoomIn, _, cx| this.zoom(ZOOM_STEP, cx)))
        .on_action(cx.listener(|this, _: &ZoomOut, _, cx| this.zoom(-ZOOM_STEP, cx)))
        .child({
            let width = self.width.clone();
            canvas(
                move |bounds, _, _| width.set(bounds.size.width),
                |_, _, _, _| {},
            )
            .absolute()
            .size_full()
        })
        .child(DataTable::new(&self.state).stripe(odd_rows))
    }
}
