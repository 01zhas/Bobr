//! What is under the SQL editor: the filter row, the result grid and its row of buttons, as in
//! the result viewer of DBeaver CE.
//!
//! The view changes only the loaded rows. Whatever needs the database is asked of the owner with
//! a [`ResultsEvent`].

use std::time::Duration;

use bobr_data::Filter;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Sizable as _,
    button::{Button, ButtonVariants as _},
    dock::{BasePanel, Panel, PanelEvent},
    h_flex,
    input::{Input, InputEvent, InputState},
    v_flex,
};
use gpui_kit::prelude::*;
use gpui_kit::{
    App, ClickEvent, Context, Entity, EventEmitter, FocusHandle, Focusable, Global, SharedString,
    Subscription, WeakEntity, Window, div, px,
};

use crate::grid::{Grid, GridEvent, GridView, Place};
use crate::i18n::tr;

/// The name of the panel in the layout file.
pub const PANEL: &str = "results";
const FETCH_SIZE: usize = 200;
const HISTORY: usize = 20;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResultsEvent {
    /// Run the query again with this SQL condition on its rows; empty for none.
    Filter(String),
    Refresh,
    /// Write the changes of the grid.
    Save,
    FetchMore,
    FetchAll,
    Export,
    Grid(GridEvent),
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
        let subscriptions = vec![
            cx.subscribe(&condition, |this, input, event: &InputEvent, cx| {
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
        let grid = cx.new(|cx| GridView::new(grid, window, cx));
        cx.subscribe(&grid, |_, _, event: &GridEvent, cx| {
            cx.emit(ResultsEvent::Grid(event.clone()));
        })
        .detach();
        // The Value panel follows the cursor; scrolling notifies too, so only a new value is sent
        let mut cell = None;
        cx.observe(&grid, move |_, grid, cx| {
            let grid = &grid.read(cx).state.read(cx).delegate().grid;
            let value = grid.selection.as_ref().and_then(|selection| {
                let (row, column) = grid.cell(selection.cursor)?;
                Some(grid.table.row(row)?.swap_remove(column))
            });
            if value != cell {
                cell = value;
                crate::layout::value::select_cell(cell.as_ref(), cx);
            }
            cx.notify();
        })
        .detach();
        crate::layout::value::select_cell(None, cx);
        self.grid = Some(grid.clone());
        self.elapsed = Some(elapsed);
        self.read_only = read_only;
        cx.notify();
        grid
    }

    pub fn grid(&self) -> Option<&Entity<GridView>> {
        self.grid.as_ref()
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
            (self.at + 1).min(self.history.len() - 1)
        } else {
            self.at.saturating_sub(1)
        };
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
        Button::new(key)
            .label(tr(key))
            .ghost()
            .xsmall()
            .disabled(!enabled)
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| click(this, window, cx)))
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
        format!("{}: {rows}{more} · {time:.3} s", tr("results.rows")).into()
    }
}

impl Render for ResultsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let state = self.grid.as_ref().map(|g| g.read(cx).state.read(cx));
        let shown = state.is_some();
        let dirty = state.is_some_and(|s| s.delegate().grid.table.is_dirty());
        let more = state.is_some_and(|s| s.delegate().more);
        let writable = shown && !self.read_only;
        let filters = h_flex()
            .gap_1()
            .p_1()
            .child(div().flex_1().child(Input::new(&self.condition).xsmall()))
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
            .child(self.ask("results.save", dirty, ResultsEvent::Save, cx))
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
            .child(self.ask("results.export", shown, ResultsEvent::Export, cx))
            .child(
                div()
                    .w(px(70.))
                    .child(Input::new(&self.fetch_size).xsmall()),
            )
            .child(div().ml_auto().text_sm().child(self.status(cx)));
        v_flex()
            .id(PANEL)
            .track_focus(&self.focus)
            .size_full()
            .child(filters)
            .child(match &self.grid {
                Some(grid) => div().flex_1().min_h_0().child(grid.clone()),
                None => div()
                    .flex_1()
                    .p_2()
                    .text_color(cx.theme().muted_foreground)
                    .child(tr("results.empty")),
            })
            .child(rows)
    }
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
