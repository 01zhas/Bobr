//! The search for database objects: by name over what the trees have read, with a jump to the
//! exact object.

use bobr_catalog::search::Target;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{ActiveTheme as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{App, Context, Entity, Focusable as _, Subscription, Window, div, px};

use super::model::View;
use super::view::{TreePanel, hub};
use crate::i18n::tr;

const LIMIT: usize = 50;

pub(crate) struct Search {
    input: Entity<InputState>,
    _subscription: Subscription,
}

impl Search {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(tr("navigator.search")));
        let subscription = cx.subscribe_in(&input, window, |this, _, event, window, cx| {
            match event {
                InputEvent::Change => cx.notify(),
                // Enter takes the best hit
                InputEvent::PressEnter { .. } => {
                    let query = this.input.read(cx).value().to_string();
                    let first = hub(cx).read(cx).catalogs.index.search(&query, &[], 1);
                    if let Some(hit) = first.hits.into_iter().next() {
                        jump(&hit.target, window, cx);
                    }
                }
                _ => {}
            }
        });
        Self {
            input,
            _subscription: subscription,
        }
    }
}

/// Opens the navigator down to the object of a hit.
pub(crate) fn jump(target: &Target, window: &mut Window, cx: &mut App) {
    let node = hub(cx)
        .read(cx)
        .catalogs
        .node_of(target.connection, &target.path);
    if let (Some(node), Some(panel)) = (node, TreePanel::of(View::Connections, cx)) {
        window.close_dialog(cx);
        panel.update(cx, |panel, cx| panel.reveal(node, cx));
    }
}

impl Render for Search {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let query = self.input.read(cx).value().to_string();
        let hub = hub(cx);
        let catalogs = &hub.read(cx).catalogs;
        let found = catalogs.index.search(&query, &[], LIMIT);
        let unread = catalogs.index.gaps().len();
        let hover = cx.theme().list_hover;
        let muted = cx.theme().muted_foreground;
        let rows = found.hits.into_iter().enumerate().map(|(at, hit)| {
            let path: Vec<&str> = hit.target.path.iter().map(|s| &*s.name).collect();
            h_flex()
                .id(at)
                .px_1()
                .hover(move |row| row.bg(hover))
                .child(path.join("."))
                .on_click(move |_, window, cx| jump(&hit.target, window, cx))
        });
        v_flex()
            .gap_2()
            .child(Input::new(&self.input))
            .child(
                v_flex()
                    .id("hits")
                    .h(px(320.))
                    .overflow_y_scroll()
                    .children(rows),
            )
            .child(div().text_color(muted).child(format!(
                "{}: {}   {}: {unread}",
                tr("navigator.found"),
                found.total,
                tr("navigator.unread"),
            )))
    }
}

pub(crate) fn open(cx: &mut App) {
    let Some(window) = cx.active_window().or_else(|| cx.windows().first().copied()) else {
        return;
    };
    // Later, because the action is being dispatched by this window
    cx.defer(move |cx| {
        _ = window.update(cx, |_, window, cx| {
            let search = cx.new(|cx| Search::new(window, cx));
            search.read(cx).input.focus_handle(cx).focus(window, cx);
            window.open_dialog(cx, move |dialog, _, _| {
                dialog.title(tr("navigator.search")).child(search.clone())
            });
        });
    });
}
