//! The Value panel, on the right like the one of the DBeaver result set. Whoever owns the selected
//! cell calls [`select`]; the panel shows that value with [`ValueViewer`].

use bobr_data::{LobPreview, Value};
use gpui_kit::component::dock::{BasePanel, Panel, PanelEvent, panel_handle, register_panel};
use gpui_kit::prelude::*;
use gpui_kit::{
    App, Context, Entity, EventEmitter, FocusHandle, Focusable, Global, Subscription, Window, div,
};

use crate::i18n::tr;
use crate::viewers::{Draft, Format, ValueViewer};

/// Written into the layout file.
pub const VALUE: &str = "value";

/// The value of the selected cell.
#[derive(Default)]
struct Selected(Option<Draft>);

impl Global for Selected {}

/// Shows the value of another cell, or nothing. A change which was not taken from the panel with
/// [`ValuePanel::viewer`] is dropped.
pub fn select(value: Option<Draft>, cx: &mut App) {
    cx.update_default_global::<Selected, _>(|selected, _| selected.0 = value);
}

/// The value the panel was told to show.
pub fn selected(cx: &App) -> Option<&Draft> {
    cx.try_global::<Selected>()?.0.as_ref()
}

/// Shows the cell under the cursor of the result grid.
pub(crate) fn select_cell(value: Option<&Value>, cx: &mut App) {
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
    select(draft, cx);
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
    _selection: Subscription,
}

impl ValuePanel {
    pub(super) fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let selection = cx.observe_global_in::<Selected>(window, Self::show);
        let mut panel = Self {
            focus: cx.focus_handle(),
            viewer: None,
            _selection: selection,
        };
        panel.show(window, cx);
        panel
    }

    pub fn viewer(&self) -> Option<&Entity<ValueViewer>> {
        self.viewer.as_ref()
    }

    fn show(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match (cx.global::<Selected>().0.clone(), &self.viewer) {
            (None, _) => self.viewer = None,
            (Some(value), Some(viewer)) => {
                viewer.update(cx, |viewer, cx| viewer.show(value, window, cx));
            }
            (Some(value), None) => {
                self.viewer = Some(cx.new(|cx| ValueViewer::new(value, window, cx)));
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
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let panel = div().track_focus(&self.focus).size_full();
        match &self.viewer {
            Some(viewer) => panel.child(viewer.clone()),
            None => panel.p_2().child(tr("viewer.nothing")),
        }
    }
}
