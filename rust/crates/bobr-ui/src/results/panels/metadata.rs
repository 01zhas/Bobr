//! The Metadata panel: the columns of the result, `MetaDataPanel` of DBeaver. A click moves the
//! cursor of the table to the column.

use gpui_kit::component::{
    ActiveTheme as _, Sizable as _, h_flex,
    input::{Input, InputEvent, InputState},
    v_flex,
};
use gpui_kit::prelude::*;
use gpui_kit::{Context, Entity, Subscription, Window, div, px};

use super::message;
use crate::grid::Place;
use crate::i18n::tr;
use crate::results::ResultsView;

pub struct MetadataPanel {
    view: Entity<ResultsView>,
    filter: Entity<InputState>,
    _filter: Subscription,
}

impl MetadataPanel {
    pub fn new(view: Entity<ResultsView>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let filter =
            cx.new(|cx| InputState::new(window, cx).placeholder(tr("results.metadata.filter")));
        let subscription = cx.subscribe(&filter, |_, _, _: &InputEvent, cx| cx.notify());
        Self {
            view,
            filter,
            _filter: subscription,
        }
    }
}

impl Render for MetadataPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let view = self.view.read(cx);
        let Some(grid_view) = view.grid().cloned() else {
            return message(tr("results.empty"), cx);
        };
        let types = view.types().to_vec();
        let grid = &grid_view.read(cx).state.read(cx).delegate().grid;
        let names = grid.columns.names.clone();
        let visible = grid.columns.visible();
        let cursor = grid.selection.as_ref().and_then(|s| {
            let at = s.cursor;
            Some((at.row, *visible.get(at.column)?))
        });
        let wanted = self.filter.read(cx).value().to_uppercase();
        let row = cursor.map_or(0, |(row, _)| row);
        let rows = names
            .into_iter()
            .enumerate()
            .filter(|(_, name)| name.to_uppercase().contains(&wanted))
            .map(|(column, name)| {
                let shown = visible.iter().position(|&c| c == column);
                let grid_view = grid_view.clone();
                h_flex()
                    .id(("column", column))
                    .gap_2()
                    .px_1()
                    .when(cursor.is_some_and(|(_, c)| c == column), |line| {
                        line.bg(cx.theme().table_active)
                    })
                    // a column which the filter settings hide
                    .when(shown.is_none(), |line| line.italic())
                    .child(div().w(px(30.)).child((column + 1).to_string()))
                    .child(div().flex_1().overflow_hidden().child(name))
                    .child(
                        div()
                            .text_color(cx.theme().muted_foreground)
                            .child(types.get(column).cloned().unwrap_or_default()),
                    )
                    .on_click(move |_, _, cx| {
                        if let Some(column) = shown {
                            grid_view.update(cx, |view, cx| view.go_to(Place { row, column }, cx));
                        }
                    })
            })
            .collect::<Vec<_>>();
        v_flex()
            .size_full()
            .p_1()
            .gap_1()
            .child(Input::new(&self.filter).xsmall())
            .child(
                v_flex()
                    .id("columns")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .children(rows),
            )
            .into_any_element()
    }
}
