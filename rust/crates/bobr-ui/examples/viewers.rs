//! The viewers of one value with sample data.
//! `cargo run --example viewers -- [null|json|xml|hex|image|damaged] [--tree] [--dark] [--ru]`

use bobr_ui::components::assets::Assets;
use bobr_ui::i18n;
use bobr_ui::theme;
use bobr_ui::viewers::{Draft, Format, Mode, ValueViewer};
use gpui_kit::component::{ActiveTheme as _, ThemeMode};
use gpui_kit::prelude::*;
use gpui_kit::{App, Bounds, WindowBounds, WindowOptions, px, size};

pub fn sample(name: &str) -> Draft {
    let png =
        include_bytes!("../../../../plugins/org.jkiss.dbeaver.ui/icons/dbeaver_logo_medium.png");
    let (bytes, format, binary): (Vec<u8>, _, _) = match name {
        "null" => return Draft::new(None, Format::Plain, false),
        "xml" => (
            b"<order id=\"7\"><buyer>Aya</buyer><items><item qty=\"2\"/></items></order>".to_vec(),
            Format::Xml,
            false,
        ),
        "hex" => ((0..=255).cycle().take(5000).collect(), Format::Plain, true),
        "image" => (png.to_vec(), Format::Plain, true),
        "damaged" => (png[..png.len() / 2].to_vec(), Format::Plain, true),
        _ => (
            br#"{"id":12345678901234567890,"name":"Aya","tags":["a","b"],"price":10.50,"empty":{}}"#
                .to_vec(),
            Format::Json,
            false,
        ),
    };
    Draft::new(Some(bytes), format, binary)
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let has = |name: &str| args.iter().any(|arg| arg == name);
    let name = args
        .iter()
        .find(|arg| !arg.starts_with("--"))
        .cloned()
        .unwrap_or_else(|| "json".to_owned());
    let dark = has("--dark");
    let tree = has("--tree");
    let formatted = has("--formatted");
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
            theme::apply(mode, 1.0, cx);
            let bounds = Bounds::centered(None, size(px(760.), px(480.)), cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..Default::default()
            };
            cx.on_window_closed(|cx, _| cx.quit()).detach();
            gpui_kit::open_window(options, cx, move |window, cx| {
                cx.new(|cx| {
                    let mut viewer = ValueViewer::new(sample(&name), window, cx);
                    if tree {
                        viewer.set_mode(Mode::Tree, window, cx);
                    }
                    if formatted {
                        viewer.set_formatted(true, window, cx);
                    }
                    viewer
                })
            })
            .detach_and_log_err(cx);
        });
}
