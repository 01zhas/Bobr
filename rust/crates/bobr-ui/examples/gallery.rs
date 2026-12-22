//! Every common element in its states. `cargo run --example gallery`,
//! options: `--dark`, `--ru`, `--scale 1.5`.

use bobr_ui::components::{assets::Assets, icon};
use bobr_ui::i18n::{self, tr};
use bobr_ui::theme;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, ThemeMode, WindowExt as _,
    button::{Button, ButtonVariants as _},
    checkbox::Checkbox,
    h_flex,
    input::{Input, InputState},
    v_flex,
};
use gpui_kit::prelude::*;
use gpui_kit::{App, Bounds, Context, Entity, Window, WindowBounds, WindowOptions, div, px, size};

pub struct Gallery {
    filter: Entity<InputState>,
    port: Entity<InputState>,
    save: bool,
}

impl Gallery {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self {
            filter: cx.new(|cx| InputState::new(window, cx).placeholder(tr("field.filter"))),
            port: cx.new(|cx| InputState::new(window, cx).default_value("54a32")),
            save: true,
        }
    }
}

impl Render for Gallery {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .size_full()
            .p_4()
            .gap_3()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(tr("gallery.title"))
            .child(
                h_flex().gap_2().children(
                    ["database", "table", "view", "column", "folder", "sql_exec"].map(icon),
                ),
            )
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
            )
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
            i18n::set_locale(locale);
            let mode = if dark {
                ThemeMode::Dark
            } else {
                cx.theme().mode
            };
            theme::apply(mode, scale, cx);
            let bounds = Bounds::centered(None, size(px(900.), px(600.)), cx);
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
