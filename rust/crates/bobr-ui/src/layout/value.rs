//! The Value panel, on the right like the one of the DBeaver result set. Whoever owns the selected
//! cell calls [`select`]; the panel shows that value with [`ValueViewer`].

use bobr_data::{LobPreview, RowId, Value};
use gpui_kit::component::button::Button;
use gpui_kit::component::date_picker::{DatePicker, DatePickerEvent, DatePickerState};
use gpui_kit::component::dock::{BasePanel, Panel, PanelEvent, panel_handle, register_panel};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Sizable as _, h_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Context, Entity, EventEmitter, FocusHandle, Focusable, Global, Subscription,
    WeakEntity, Window, div,
};
use jiff::civil;

use crate::grid::{Grid, GridEvent, GridView};
use crate::i18n::tr;
use crate::viewers::{Draft, Format, ValueViewer};

/// Written into the layout file.
pub const VALUE: &str = "value";

/// The cell of a grid the value was taken from, when a change may go back to it.
pub(crate) struct CellTarget {
    pub grid: WeakEntity<GridView>,
    pub row: RowId,
    pub column: usize,
    /// The result can be written back to its table.
    pub writable: bool,
}

/// The value of the selected cell.
#[derive(Default)]
struct Selected(Option<Draft>, Option<CellTarget>);

impl Global for Selected {}

/// Shows the value of another cell, or nothing. A change which was not taken from the panel with
/// [`ValuePanel::viewer`] is dropped.
pub fn select(value: Option<Draft>, cx: &mut App) {
    cx.update_default_global::<Selected, _>(|selected, _| *selected = Selected(value, None));
}

/// The value the panel was told to show.
pub fn selected(cx: &App) -> Option<&Draft> {
    cx.try_global::<Selected>()?.0.as_ref()
}

/// Shows the cell under the cursor of the result grid.
pub(crate) fn select_cell(value: Option<&Value>, target: Option<CellTarget>, cx: &mut App) {
    let draft = value.map(|value| match value {
        Value::Lob(lob) => {
            let (bytes, binary) = match &lob.preview {
                LobPreview::Bytes(bytes) => (bytes.clone(), true),
                LobPreview::Text(text) => (text.clone().into_bytes(), false),
            };
            let mut draft = Draft::new(Some(bytes), Format::Plain, binary);
            // only the beginning is here until the rest is read from the worker
            draft.truncated = true;
            draft
        }
        value => {
            let mut draft = Draft::of(value, Format::Plain).unwrap_or_else(|| {
                let text = value.text().map(String::into_bytes);
                Draft::new(text, Format::Plain, false)
            });
            draft.format = Format::guess(draft.bytes());
            draft
        }
    });
    cx.update_default_global::<Selected, _>(|selected, _| *selected = Selected(draft, target));
}

pub(super) fn register(cx: &mut App) {
    cx.default_global::<Selected>();
    register_panel(cx, VALUE, |_, window, cx| {
        panel_handle(cx.new(|cx| ValuePanel::new(window, cx)))
    });
}

pub struct ValuePanel {
    focus: FocusHandle,
    viewer: Option<Entity<ValueViewer>>,
    /// Why the last change was not taken.
    problem: Option<String>,
    /// The calendar of a date or a time stamp.
    calendar: Option<(Entity<DatePickerState>, Subscription)>,
    /// Redraws the button when the value in the viewer changes.
    _viewer: Option<Subscription>,
    _selection: Subscription,
}

impl ValuePanel {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.default_global::<Selected>();
        let selection = cx.observe_global_in::<Selected>(window, Self::show);
        let mut panel = Self {
            focus: cx.focus_handle(),
            viewer: None,
            problem: None,
            calendar: None,
            _viewer: None,
            _selection: selection,
        };
        panel.show(window, cx);
        panel
    }

    pub fn viewer(&self) -> Option<&Entity<ValueViewer>> {
        self.viewer.as_ref()
    }

    /// Puts the changed value into the cell it came from. The row is written to the database
    /// with the other changes of the grid.
    pub fn apply(&mut self, cx: &mut Context<Self>) {
        let Some(viewer) = &self.viewer else {
            return;
        };
        let draft = &viewer.read(cx).draft;
        let change = match draft.change() {
            Ok(Some(change)) if !draft.truncated => change,
            Ok(_) => return,
            Err(problem) => {
                self.problem = Some(problem.message);
                cx.notify();
                return;
            }
        };
        let Some(target) = cx.global::<Selected>().1.as_ref().filter(|t| t.writable) else {
            return;
        };
        let (Some(grid), row, column) = (target.grid.upgrade(), target.row, target.column) else {
            return;
        };
        self.problem = grid.update(cx, |view, cx| {
            view.update(cx, |delegate| match change {
                // text takes the type the column had
                Value::Text(text) => delegate.grid.set_text(row, column, text),
                value => delegate.grid.set_value(row, column, value),
            })
            .err()
            .map(|error| error.to_string())
        });
        cx.notify();
    }

    /// Asks the owner of the result for the rest of the value.
    fn load(&mut self, cx: &mut Context<Self>) {
        let Some(target) = &cx.global::<Selected>().1 else {
            return;
        };
        let (Some(grid), row, column) = (target.grid.upgrade(), target.row, target.column) else {
            return;
        };
        grid.update(cx, |_, cx| cx.emit(GridEvent::LoadValue { row, column }));
    }

    /// The type of the column the value came from, when the value may be written back.
    fn kind(cx: &App) -> Option<String> {
        let target = cx.global::<Selected>().1.as_ref().filter(|t| t.writable)?;
        let grid = target.grid.upgrade()?;
        let types = &grid.read(cx).state.read(cx).delegate().grid.types;
        types.get(target.column).cloned()
    }

    /// Writes a value chosen here into its cell at once.
    fn choose(&mut self, change: impl FnOnce(&mut Grid, RowId, usize), cx: &mut Context<Self>) {
        let Some(target) = cx.global::<Selected>().1.as_ref() else {
            return;
        };
        let (Some(grid), row, column) = (target.grid.upgrade(), target.row, target.column) else {
            return;
        };
        grid.update(cx, |view, cx| {
            view.update(cx, |delegate| change(&mut delegate.grid, row, column));
        });
        cx.notify();
    }

    /// Puts the chosen day into the cell; the time of a time stamp stays.
    pub fn choose_date(&mut self, date: civil::Date, cx: &mut Context<Self>) {
        let mut problem = None;
        self.choose(
            |grid, row, column| {
                let text = grid.editable(row, column).unwrap_or_default();
                let time = text.get(10..).filter(|_| text.len() > 10).unwrap_or("");
                problem = grid
                    .set_text(row, column, format!("{date}{time}"))
                    .err()
                    .map(|error| error.to_string());
            },
            cx,
        );
        self.problem = problem;
    }

    fn new_calendar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.calendar = None;
        if !Self::kind(cx).is_some_and(|k| k == "date" || k.starts_with("timestamp")) {
            return;
        }
        let day = selected(cx)
            .and_then(Draft::text)
            .and_then(|text| text.get(..10)?.parse::<civil::Date>().ok());
        let state = cx.new(|cx| {
            let mut state = DatePickerState::new(window, cx);
            if let Some(day) = day {
                state.set_date(day, window, cx);
            }
            state
        });
        let chosen = cx.subscribe(&state, |this, _, event: &DatePickerEvent, cx| {
            let DatePickerEvent::Change(value) = event;
            if let Some(value) = value.start() {
                this.choose_date(value.date(), cx);
            }
        });
        self.calendar = Some((state, chosen));
    }

    /// The buttons of a boolean or the calendar of a date.
    fn chooser(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if let Some((state, _)) = &self.calendar {
            return Some(DatePicker::new(state).small().into_any_element());
        }
        if Self::kind(cx)? != "bool" {
            return None;
        }
        let choice = |label: &'static str, value: Value, cx: &mut Context<Self>| {
            Button::new(label)
                .small()
                .label(label)
                .on_click(cx.listener(move |this, _, _, cx| {
                    let value = value.clone();
                    this.choose(
                        |grid, row, column| _ = grid.set_value(row, column, value),
                        cx,
                    );
                }))
        };
        Some(
            h_flex()
                .gap_1()
                .child(choice("true", Value::Bool(true), cx))
                .child(choice("false", Value::Bool(false), cx))
                .child(choice("NULL", Value::Null, cx))
                .into_any_element(),
        )
    }

    fn show(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.problem = None;
        self.new_calendar(window, cx);
        match (cx.global::<Selected>().0.clone(), &self.viewer) {
            (None, _) => self.viewer = None,
            (Some(value), Some(viewer)) => {
                viewer.update(cx, |viewer, cx| viewer.show(value, window, cx));
            }
            (Some(value), None) => {
                let viewer = cx.new(|cx| ValueViewer::new(value, window, cx));
                self._viewer = Some(cx.observe(&viewer, |_, _, cx| cx.notify()));
                self.viewer = Some(viewer);
            }
        }
        cx.notify();
    }
}

impl BasePanel for ValuePanel {
    fn panel_name(&self) -> &'static str {
        VALUE
    }

    fn closable(&self, _: &App) -> bool {
        false
    }
}

impl Panel for ValuePanel {
    fn title(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        tr("panel.value")
    }
}

impl EventEmitter<PanelEvent> for ValuePanel {}

impl Focusable for ValuePanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for ValuePanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let panel = div().track_focus(&self.focus).size_full();
        match &self.viewer {
            Some(viewer) => {
                let target = cx.global::<Selected>().1.as_ref();
                let writable = target.is_some_and(|target| target.writable);
                let partial = target.is_some() && viewer.read(cx).draft.truncated;
                let load = Button::new("value-load")
                    .small()
                    .label(tr("viewer.load"))
                    .on_click(cx.listener(|this, _, _, cx| this.load(cx)));
                let apply = Button::new("value-apply")
                    .small()
                    .label(tr("viewer.apply"))
                    .disabled(!viewer.read(cx).draft.is_changed())
                    .on_click(cx.listener(|this, _, _, cx| this.apply(cx)));
                let chooser = self.chooser(cx);
                panel
                    .flex()
                    .flex_col()
                    .when_some(chooser, |panel, chooser| {
                        panel.child(div().p_1().child(chooser))
                    })
                    .child(div().flex_1().min_h_0().child(viewer.clone()))
                    .when_some(self.problem.clone(), |panel, problem| {
                        panel.child(div().p_1().text_color(cx.theme().danger).child(problem))
                    })
                    .when(writable, |panel| panel.child(div().p_1().child(apply)))
                    .when(partial, |panel| panel.child(div().p_1().child(load)))
            }
            None => panel.p_2().child(tr("viewer.nothing")),
        }
    }
}
