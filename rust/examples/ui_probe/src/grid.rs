//! Result grid. The table asks only for the cells on screen, pages load in the background.

use std::ops::Range;
use std::time::Duration;

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::table::{Column, TableDelegate, TableState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::data::{self, Pages};

/// Stands for the driver and the network.
const LATENCY: Duration = Duration::from_millis(30);
/// Rows loaded before they are scrolled to.
const BUFFER: usize = 100;
/// The first table column shows row numbers.
pub const DATA_COLUMN: usize = 1;

const WIDTHS: [f32; data::COLUMNS.len()] = [92., 126., 92., 116., 150., 160.];

/// The default vertical paddings of a cell do not fit CE's 19 px rows.
fn cell_paddings() -> Edges<Pixels> {
    Edges {
        left: px(5.),
        right: px(5.),
        ..Default::default()
    }
}

pub struct Grid {
    pages: Pages,
    first_visible: usize,
    /// Cells built since the start. Shows that hidden rows cost nothing.
    pub rendered_cells: usize,
}

impl Grid {
    pub fn new(cx: &mut Context<TableState<Self>>) -> Self {
        let mut grid = Self {
            pages: Pages::default(),
            first_visible: 0,
            rendered_cells: 0,
        };
        grid.load(0..BUFFER, cx);
        grid
    }

    pub fn loaded_pages(&self) -> usize {
        self.pages.len()
    }

    /// The value for the clipboard. `None` when the page is not loaded.
    pub fn text(&self, row: usize, column: usize) -> Option<&str> {
        let value = self.pages.get(row)?.get(column.checked_sub(DATA_COLUMN)?)?;
        Some(value.as_deref().unwrap_or_default())
    }

    fn load(&mut self, rows: Range<usize>, cx: &mut Context<TableState<Self>>) {
        for number in self.pages.request(rows) {
            cx.spawn(async move |table, cx| {
                let executor = cx.background_executor().clone();
                executor.timer(LATENCY).await;
                let rows = executor.spawn(async move { data::page(number) }).await;
                _ = table.update(cx, |table, cx| {
                    let grid = table.delegate_mut();
                    let visible = grid.first_visible;
                    grid.pages.store(number, rows, visible);
                    cx.notify();
                });
            })
            .detach();
        }
    }
}

impl TableDelegate for Grid {
    fn columns_count(&self, _: &App) -> usize {
        DATA_COLUMN + data::COLUMNS.len()
    }

    fn rows_count(&self, _: &App) -> usize {
        data::ROWS
    }

    fn column(&self, column: usize, _: &App) -> Column {
        let Some(index) = column.checked_sub(DATA_COLUMN) else {
            return Column::new("#", "")
                .width(px(40.))
                .paddings(cell_paddings())
                .fixed_left()
                .resizable(false)
                .movable(false)
                .selectable(false)
                .text_right();
        };
        let name = data::COLUMNS[index];
        let column = Column::new(name, name)
            .width(px(WIDTHS[index]))
            .paddings(cell_paddings());
        if matches!(name, "id" | "amount") {
            column.text_right()
        } else {
            column
        }
    }

    fn visible_rows_changed(
        &mut self,
        visible: Range<usize>,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) {
        self.first_visible = visible.start;
        let rows = visible.start.saturating_sub(BUFFER)..data::ROWS.min(visible.end + BUFFER);
        self.load(rows, cx);
    }

    fn cell_label(&self, row: usize, column: usize, _: &App) -> Option<SharedString> {
        self.text(row, column).map(|text| text.to_string().into())
    }

    /// CE colors rows 1, 3, 5, the built-in stripe colors 2, 4, 6.
    fn render_tr(
        &mut self,
        row: usize,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> Stateful<Div> {
        div()
            .id(("row", row))
            .when(row.is_multiple_of(2), |tr| tr.bg(cx.theme().table_even))
    }

    fn render_td(
        &mut self,
        row: usize,
        column: usize,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        self.rendered_cells += 1;
        let muted = cx.theme().muted_foreground;
        let cell = div().w_full().truncate().line_height(relative(1.3));
        let Some(index) = column.checked_sub(DATA_COLUMN) else {
            return cell.text_color(muted).child((row + 1).to_string());
        };
        match self.pages.get(row).map(|row| &row[index]) {
            Some(Some(text)) => cell.child(text.clone()),
            Some(None) => cell.text_color(muted).child("[NULL]"),
            None => cell.when(index == 0, |cell| cell.text_color(muted).child("…")),
        }
    }
}
