/*
 * DBeaver - Universal Database Manager
 * Copyright (C) 2010-2026 DBeaver Corp and others
 *
 * Licensed under the Apache License, Version 2.0 (the "License");
 * you may not use this file except in compliance with the License.
 * You may obtain a copy of the License at
 *
 *     http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing, software
 * distributed under the License is distributed on an "AS IS" BASIS,
 * WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
 * See the License for the specific language governing permissions and
 * limitations under the License.
 */

//! The script editor alone. `cargo run --example editor -- [--dark] [--ru] [file]`.
//! With `--plain` it shows the file without highlighting. With `--measure` it opens the file, types into its middle, prints the times and the memory of
//! the process and closes.

use std::path::PathBuf;
use std::time::Instant;

use bobr_ui::components::assets::Assets;
use bobr_ui::editor::view::SqlEditor;
use bobr_ui::{i18n, theme};
use gpui_kit::component::{ActiveTheme as _, ThemeMode};
use gpui_kit::prelude::*;
use gpui_kit::{App, Bounds, Window, WindowBounds, WindowOptions, px, size};

fn memory() -> String {
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    status
        .lines()
        .filter(|line| line.starts_with("VmRSS") || line.starts_with("VmHWM"))
        .map(|line| line.split_whitespace().collect::<Vec<_>>().join(" "))
        .collect::<Vec<_>>()
        .join(", ")
}

/// Types characters one by one, each followed by a drawn frame.
fn measure(
    editor: gpui_kit::Entity<SqlEditor>,
    left: u32,
    mut times: Vec<(f64, f64)>,
    window: &mut Window,
) {
    window.on_next_frame(move |window, cx| {
        if left == 0 {
            for (name, pick) in [("edit", 0), ("until the next frame", 1)] {
                let mut all: Vec<f64> = times.iter().map(|t| [t.0, t.1][pick]).collect();
                all.sort_by(f64::total_cmp);
                println!(
                    "typing one character, {name}: median {:.2} ms, worst {:.2} ms",
                    all[all.len() / 2],
                    all[all.len() - 1]
                );
            }
            println!("after typing: {}", memory());
            cx.quit();
            return;
        }
        let start = Instant::now();
        let state = editor.read(cx).state().clone();
        state.update(cx, |state, cx| state.insert("x", window, cx));
        let edit = start.elapsed().as_secs_f64() * 1000.;
        window.on_next_frame(move |window, _| {
            times.push((edit, start.elapsed().as_secs_f64() * 1000.));
            measure(editor, left - 1, times, window);
        });
        window.refresh();
    });
    window.refresh();
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let has = |name: &str| args.iter().any(|arg| arg == name);
    let (dark, measured) = (has("--dark"), has("--measure"));
    // without highlighting and folding, to see what they cost
    let plain = has("--plain");
    let locale = if has("--ru") {
        "ru"
    } else {
        i18n::system_locale()
    };
    let path = args
        .iter()
        .find(|a| !a.starts_with("--"))
        .map(PathBuf::from);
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
            let bounds = Bounds::centered(None, size(px(900.), px(600.)), cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..Default::default()
            };
            cx.on_window_closed(|cx, _| cx.quit()).detach();
            gpui_kit::open_window(options, cx, move |window, cx| {
                cx.new(|cx| {
                    let mut editor = SqlEditor::new(window, cx);
                    if let Some(path) = path {
                        println!("before opening: {}", memory());
                        let start = Instant::now();
                        if let Err(error) = editor.open(path, None, window, cx) {
                            eprintln!("The file was not opened: {error:?}");
                        }
                        println!("opening: {} ms", start.elapsed().as_millis());
                        let state = editor.state().clone();
                        if plain {
                            state.update(cx, |state, cx| {
                                state.set_highlighter("text", cx);
                                state.set_folding(false, window, cx);
                            });
                        }
                        state.update(cx, |state, cx| {
                            let middle = state.text().len() / 2;
                            state.set_selected_range(middle..middle, cx);
                            state.focus(window, cx);
                        });
                    }
                    if measured {
                        measure(cx.entity(), 50, Vec::new(), window);
                    }
                    editor
                })
            })
            .detach_and_log_err(cx);
        });
}
