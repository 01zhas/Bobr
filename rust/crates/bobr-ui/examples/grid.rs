//! The result grid over made-up rows. `cargo run --release --example grid`, options:
//! `--rows N`, `--columns N`, `--dark`, `--measure` (scroll, print the figures and quit).

use std::time::Instant;

use bobr_data::{Table, Value};
use bobr_ui::components::assets::Assets;
use bobr_ui::grid::{Grid, GridEvent, GridView, Place};
use bobr_ui::theme;
use gpui_kit::component::ThemeMode;
use gpui_kit::prelude::*;
use gpui_kit::{
    App, Bounds, Entity, Focusable as _, Window, WindowBounds, WindowOptions, px, size,
};

/// Frames of the measured scroll, and the rows each one moves.
const FRAMES: usize = 300;
const ROWS_PER_FRAME: usize = 997;
const PAGE: usize = 10_000;

fn made_up(rows: usize, columns: usize) -> Grid {
    let mut table = Table::new(columns, usize::MAX);
    for first in (0..rows).step_by(PAGE) {
        let page = (first..rows.min(first + PAGE))
            .map(|row| {
                (0..columns)
                    .map(|column| match column % 4 {
                        0 => Value::Int((row * (column + 1)) as i64),
                        1 => Value::Text(format!("row {row}")),
                        2 if row % 7 == 0 => Value::Null,
                        _ => Value::Double(row as f64 / 8.),
                    })
                    .collect()
            })
            .collect();
        assert!(table.append(page).is_ok(), "made-up rows are valid");
    }
    table.finish();
    Grid::new(table, (0..columns).map(|c| format!("column_{c}")).collect())
}

/// A line of `/proc/self/status` in MiB; only Linux has it.
fn memory(field: &str) -> u64 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    let line = status.lines().find_map(|line| line.strip_prefix(field));
    let kib = line.and_then(|rest| rest.split_whitespace().next()?.parse::<u64>().ok());
    kib.unwrap_or(0) / 1024
}

fn scroll(view: Entity<GridView>, mut frames: Vec<f64>, last: Instant, window: &mut Window) {
    window.on_next_frame(move |window, cx| {
        let now = Instant::now();
        frames.push((now - last).as_secs_f64() * 1000.);
        if frames.len() < FRAMES {
            let step = frames.len();
            view.read(cx).state.clone().update(cx, |state, cx| {
                let row = (step * ROWS_PER_FRAME) % state.delegate().grid.rows().max(1);
                state.scroll_to_row(row, cx);
            });
            scroll(view, frames, now, window);
            return;
        }
        frames.sort_by(f64::total_cmp);
        let at = |percent: usize| frames[(frames.len() - 1) * percent / 100];
        println!(
            "frames {FRAMES}: p50 {:.1} ms, p95 {:.1} ms, max {:.1} ms",
            at(50),
            at(95),
            at(100)
        );
        let built = view.read(cx).state.read(cx).delegate().built;
        println!("cells built: {built}");
        println!(
            "memory: RSS {} MiB, peak {} MiB",
            memory("VmRSS:"),
            memory("VmHWM:")
        );
        cx.quit();
    });
}

fn main() {
    let start = Instant::now();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let has = |name: &str| args.iter().any(|arg| arg == name);
    let number = |name: &str, or: usize| {
        let at = args.iter().position(|arg| arg == name);
        at.and_then(|at| args.get(at + 1)?.parse().ok())
            .unwrap_or(or)
    };
    let rows = number("--rows", 1_000_000);
    let columns = number("--columns", 40);
    let (dark, measure) = (has("--dark"), has("--measure"));
    gpui_kit::application()
        .with_assets(Assets)
        .run(move |cx: &mut App| {
            bobr_ui::init(cx);
            if dark {
                theme::apply(ThemeMode::Dark, 1.0, cx);
            }
            let bounds = Bounds::centered(None, size(px(1200.), px(700.)), cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..Default::default()
            };
            cx.on_window_closed(|cx, _| cx.quit()).detach();
            gpui_kit::open_window(options, cx, move |window, cx| {
                let started = start.elapsed();
                let grid = made_up(rows, columns);
                let data = start.elapsed() - started;
                if measure {
                    println!("{rows} rows x {columns} columns, data made in {data:?}");
                    println!("memory with data: RSS {} MiB", memory("VmRSS:"));
                }
                let shown = Instant::now();
                let view = cx.new(|cx| GridView::new(grid, window, cx));
                view.focus_handle(cx).focus(window, cx);
                view.update(cx, |view, cx| {
                    view.update(cx, |delegate| {
                        delegate.grid.select(Place { row: 0, column: 0 });
                    });
                });
                cx.subscribe(&view, |_, event: &GridEvent, _| println!("{event:?}"))
                    .detach();
                if measure {
                    let view = view.clone();
                    window.on_next_frame(move |window, _| {
                        window.on_next_frame(move |window, _| {
                            println!("first screen: {:?} after the data", shown.elapsed());
                            scroll(view, Vec::new(), Instant::now(), window);
                        });
                    });
                }
                view
            })
            .detach_and_log_err(cx);
        });
}
