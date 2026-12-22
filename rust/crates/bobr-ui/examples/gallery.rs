//! Every common element in its states. `cargo run --example gallery`,
//! options: `--dark`, `--ru`, `--scale 1.5`.

use bobr_ui::components::{assets::Assets, icon};
use bobr_ui::i18n::{self, tr};
use bobr_ui::{primary, theme};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, IndexPath, ThemeMode, WindowExt as _,
    button::{Button, ButtonVariants as _},
    checkbox::Checkbox,
    h_flex,
    input::{Input, InputState},
    list::{List, ListDelegate, ListItem, ListState},
    menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenu},
    v_flex,
};
use gpui_kit::prelude::*;
use gpui_kit::{
    App, Bounds, Context, Entity, FocusHandle, Focusable as _, KeyBinding, Window, WindowBounds,
    WindowOptions, actions, div, px, size,
};

actions!(gallery, [Copy, Refresh, Rename, Delete]);

/// Key context of the list, so its commands do not steal keys from the text fields.
const LIST_CONTEXT: &str = "Connections";

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new(primary!("c"), Copy, Some(LIST_CONTEXT)),
        KeyBinding::new("f5", Refresh, Some(LIST_CONTEXT)),
        KeyBinding::new("f2", Rename, Some(LIST_CONTEXT)),
        KeyBinding::new("delete", Delete, Some(LIST_CONTEXT)),
    ]);
}

pub struct Connections {
    names: [&'static str; 4],
    selected: Option<usize>,
}

impl ListDelegate for Connections {
    type Item = ListItem;

    fn items_count(&self, _: usize, _: &App) -> usize {
        self.names.len()
    }

    fn render_item(
        &mut self,
        ix: IndexPath,
        _: &mut Window,
        _: &mut Context<ListState<Self>>,
    ) -> Option<ListItem> {
        let name = *self.names.get(ix.row)?;
        Some(
            ListItem::new(ix.row)
                .selected(self.selected == Some(ix.row))
                .child(h_flex().gap_2().child(icon("database")).child(name)),
        )
    }

    fn set_selected_index(
        &mut self,
        ix: Option<IndexPath>,
        _: &mut Window,
        cx: &mut Context<ListState<Self>>,
    ) {
        self.selected = ix.map(|ix| ix.row);
        cx.notify();
    }
}

fn menu(menu: PopupMenu, focus: FocusHandle) -> PopupMenu {
    menu.action_context(focus)
        .menu(tr("menu.copy"), Box::new(Copy))
        .menu(tr("menu.refresh"), Box::new(Refresh))
        .menu_with_disabled(tr("menu.rename"), Box::new(Rename), true)
        .separator()
        .menu(tr("menu.delete"), Box::new(Delete))
}

pub struct Gallery {
    filter: Entity<InputState>,
    port: Entity<InputState>,
    pub connections: Entity<ListState<Connections>>,
    /// The last command of a menu or shortcut.
    pub last: &'static str,
    save: bool,
}

impl Gallery {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self {
            filter: cx.new(|cx| InputState::new(window, cx).placeholder(tr("field.filter"))),
            port: cx.new(|cx| InputState::new(window, cx).default_value("54a32")),
            connections: cx.new(|cx| {
                let names = ["PostgreSQL local", "Analytics", "Staging", "Архив 2025"];
                let delegate = Connections {
                    names,
                    selected: None,
                };
                ListState::new(delegate, window, cx)
            }),
            last: "",
            save: true,
        }
    }
}

impl Render for Gallery {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let focus = self.connections.focus_handle(cx);
        let button_focus = focus.clone();
        let list = v_flex()
            .gap_2()
            .w(px(320.))
            .key_context(LIST_CONTEXT)
            .on_action(cx.listener(|this, _: &Copy, _, cx| this.run("menu.copy", cx)))
            .on_action(cx.listener(|this, _: &Refresh, _, cx| this.run("menu.refresh", cx)))
            .on_action(cx.listener(|this, _: &Delete, window, cx| {
                this.run("menu.delete", cx);
                window.open_alert_dialog(cx, |alert, _, _| {
                    alert
                        .title(tr("dialog.title"))
                        .description(tr("dialog.text"))
                        .show_cancel(true)
                });
            }))
            .child(
                Button::new("menu")
                    .label(tr("button.menu"))
                    .dropdown_menu(move |popup, _, _| menu(popup, button_focus.clone())),
            )
            .child(
                div()
                    .h(px(160.))
                    .border_1()
                    .border_color(cx.theme().border)
                    .child(List::new(&self.connections))
                    .context_menu(move |popup, _, _| menu(popup, focus.clone())),
            )
            .child(div().h_5().child(if self.last.is_empty() {
                String::new()
            } else {
                tr(self.last)
            }));
        let fields =
            v_flex()
                .gap_3()
                .child(tr("gallery.title"))
                .child(h_flex().gap_2().children(
                    ["database", "table", "view", "column", "folder", "sql_exec"].map(icon),
                ))
                .child(
                    h_flex()
                        .gap_2()
                        .flex_wrap()
                        .child(Button::new("ok").primary().label(tr("button.ok")))
                        .child(Button::new("cancel").label(tr("button.cancel")))
                        .child(
                            Button::new("off")
                                .label(tr("button.disabled"))
                                .disabled(true),
                        )
                        .child(
                            Button::new("busy")
                                .label(tr("button.loading"))
                                .loading(true),
                        )
                        .child(Button::new("delete").danger().label(tr("button.delete")))
                        .child(Button::new("dialog").label(tr("button.dialog")).on_click(
                            |_, window, cx| {
                                window.open_dialog(cx, |dialog, _, _| {
                                    dialog.title(tr("dialog.title")).child(tr("dialog.text"))
                                });
                            },
                        ))
                        .child(Button::new("notify").label(tr("button.notify")).on_click(
                            |_, window, cx| window.push_notification(tr("notification.text"), cx),
                        )),
                )
                .child(div().w(px(320.)).child(Input::new(&self.filter)))
                .child(
                    div()
                        .w(px(320.))
                        .child(Input::new(&self.filter).disabled(true)),
                )
                .child(
                    v_flex()
                        .w(px(320.))
                        .gap_1()
                        .child(Input::new(&self.port).border_color(cx.theme().danger))
                        .child(div().text_color(cx.theme().danger).child(tr("field.error"))),
                )
                .child(
                    Checkbox::new("save")
                        .label(tr("check.save"))
                        .checked(self.save)
                        .on_click(cx.listener(|this, checked, _, cx| {
                            this.save = *checked;
                            cx.notify();
                        })),
                );
        h_flex()
            .size_full()
            .items_start()
            .p_4()
            .gap_6()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(fields)
            .child(list)
    }
}

impl Gallery {
    fn run(&mut self, command: &'static str, cx: &mut Context<Self>) {
        self.last = command;
        cx.notify();
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let has = |name: &str| args.iter().any(|arg| arg == name);
    let scale = args
        .iter()
        .position(|arg| arg == "--scale")
        .and_then(|index| args.get(index + 1)?.parse().ok())
        .unwrap_or(1.0);
    let dark = has("--dark");
    let locale = if has("--ru") {
        "ru"
    } else {
        i18n::system_locale()
    };
    gpui_kit::application()
        .with_assets(Assets)
        .run(move |cx: &mut App| {
            bobr_ui::init(cx);
            bind_keys(cx);
            i18n::set_locale(locale);
            let mode = if dark {
                ThemeMode::Dark
            } else {
                cx.theme().mode
            };
            theme::apply(mode, scale, cx);
            let bounds = Bounds::centered(None, size(px(1000.), px(600.)), cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..Default::default()
            };
            cx.on_window_closed(|cx, _| cx.quit()).detach();
            gpui_kit::open_window(options, cx, move |window, cx| {
                if !dark {
                    theme::follow_system(window);
                }
                cx.new(|cx| Gallery::new(window, cx))
            })
            .detach_and_log_err(cx);
        });
}
