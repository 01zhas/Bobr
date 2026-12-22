//! The window of an object as a tab between the editors.

use std::sync::Arc;

use gpui_kit::component::dock::{BasePanel, Panel, PanelEvent, panel_handle, register_panel};
use gpui_kit::prelude::*;
use gpui_kit::{App, Context, Entity, EventEmitter, FocusHandle, Focusable, Window, div};

use super::{ObjectRef, ObjectView, Source};
use crate::i18n::tr;

/// Written into the layout file. A restored tab is empty: there is no connection yet.
pub const PANEL: &str = "object";

pub(crate) fn register(cx: &mut App) {
    register_panel(cx, PANEL, |_, _, cx| {
        panel_handle(cx.new(|cx| ObjectPanel {
            view: None,
            focus: cx.focus_handle(),
        }))
    });
}

pub struct ObjectPanel {
    view: Option<Entity<ObjectView>>,
    focus: FocusHandle,
}

impl ObjectPanel {
    pub fn new(
        object: ObjectRef,
        source: Arc<dyn Source>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            view: Some(cx.new(|cx| ObjectView::new(object, source, window, cx))),
            focus: cx.focus_handle(),
        }
    }

    pub fn view(&self) -> Option<&Entity<ObjectView>> {
        self.view.as_ref()
    }
}

impl BasePanel for ObjectPanel {
    fn panel_name(&self) -> &'static str {
        PANEL
    }
}

impl Panel for ObjectPanel {
    fn title(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        match &self.view {
            Some(view) => view.read(cx).object().name.clone(),
            None => tr("objects.title"),
        }
    }
}

impl EventEmitter<PanelEvent> for ObjectPanel {}

impl Focusable for ObjectPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for ObjectPanel {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let panel = div().track_focus(&self.focus).size_full();
        match &self.view {
            Some(view) => panel.child(view.clone()),
            None => panel.p_2().child(tr("objects.disconnected")),
        }
    }
}
