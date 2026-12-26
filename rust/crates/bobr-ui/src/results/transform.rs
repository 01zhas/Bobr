//! "Transform" of the menu of the result: how the column under the cursor shows its values.

use bobr_data::transform::{TRANSFORMERS, Transform};
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::h_flex;
use gpui_kit::component::input::{Textarea, TextareaState};
use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::component::{WindowExt, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{Context, SharedString, WeakEntity, Window, div, px};

use super::ResultsView;
use super::{ResultsEvent, VirtualAction};
use crate::i18n::tr;

/// The column of the cursor and its transformer.
fn chosen(view: &ResultsView, cx: &gpui_kit::App) -> Option<(usize, Option<Transform>)> {
    let grid = &view.grid()?.read(cx).state.read(cx).delegate().grid;
    let (_, column) = grid.cell(grid.selection.as_ref()?.cursor)?;
    Some((column, grid.transforms.get(&column).cloned()))
}

fn set(
    view: &WeakEntity<ResultsView>,
    column: usize,
    to: Option<Transform>,
    cx: &mut gpui_kit::App,
) {
    _ = view.update(cx, |view, cx| {
        let Some(grid) = view.grid().cloned() else {
            return;
        };
        let name = grid.update(cx, |grid, cx| {
            grid.update(cx, |delegate| {
                let name = delegate.grid.columns.names[column].clone();
                match to.clone() {
                    Some(transform) => delegate.grid.transforms.insert(column, transform),
                    None => delegate.grid.transforms.remove(&column),
                };
                name
            })
        });
        cx.emit(ResultsEvent::Virtual(VirtualAction::Transform(name, to)));
        cx.notify();
    });
}

pub(super) fn menu(
    menu: PopupMenu,
    view: WeakEntity<ResultsView>,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let entity = view.upgrade();
    let Some((column, current)) = entity.and_then(|view| chosen(view.read(cx), cx)) else {
        return menu;
    };
    menu.submenu(
        tr("results.transform"),
        window,
        cx,
        move |mut menu, _, _| {
            let id = current.as_ref().map(|t| t.id.as_str());
            let to_default = view.clone();
            menu = menu.item(
                PopupMenuItem::new(tr("results.transform_default"))
                    .checked(id.is_none())
                    .on_click(move |_, _, cx| set(&to_default, column, None, cx)),
            );
            for (transformer, label, options) in TRANSFORMERS {
                let view = view.clone();
                menu = menu.item(
                    PopupMenuItem::new(label)
                        .checked(id == Some(transformer))
                        .on_click(move |_, _, cx| {
                            let to = Transform::new(transformer, options);
                            set(&view, column, Some(to), cx);
                        }),
                );
            }
            if let Some(current) = current.clone().filter(|t| !t.options.is_empty()) {
                let view = view.clone();
                menu = menu.item(
                    PopupMenuItem::new(tr("results.transform_settings")).on_click(
                        move |_, window, cx| settings(view.clone(), column, &current, window, cx),
                    ),
                );
            }
            menu
        },
    )
}

/// The options of the transformer, one `name=value` a line.
fn settings(
    view: WeakEntity<ResultsView>,
    column: usize,
    current: &Transform,
    window: &mut Window,
    cx: &mut gpui_kit::App,
) {
    let lines: Vec<String> = current
        .options
        .iter()
        .map(|(name, value)| format!("{name}={value}"))
        .collect();
    let id = current.id.clone();
    let input = cx.new(|cx| {
        TextareaState::new(window, cx)
            .rows(6)
            .default_value(lines.join("\n"))
    });
    window.open_dialog(cx, move |dialog, _, _| {
        let (view, id, text) = (view.clone(), id.clone(), input.clone());
        dialog
            .title(SharedString::from(tr("results.transform_settings")))
            .child(v_flex().child(div().child(Textarea::new(&input).h(px(140.)))))
            .footer(h_flex().justify_end().child(
                Button::new("ok").label(tr("button.ok")).primary().on_click(
                    move |_, window, cx| {
                        let typed = text.read(cx).value().to_string();
                        window.close_dialog(cx);
                        set(&view, column, Some(Transform::new(&id, &typed)), cx);
                    },
                ),
            ))
    });
}
