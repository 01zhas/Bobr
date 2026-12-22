//! The result panel of the main window with made rows, its filter settings open.
//!
//! ```sh
//! cargo run --example results
//! ```

use std::time::Duration;

use bobr_data::{Table, Value};
use bobr_ui::components::assets::Assets;
use bobr_ui::grid::{Grid, Place};
use bobr_ui::layout::{self, MainWindow, Source, data::Data};
use gpui_kit::prelude::*;
use gpui_kit::{App, WindowBounds, WindowOptions};

fn rows() -> Grid {
    let mut table = Table::new(3, usize::MAX);
    let page = (1..=40)
        .map(|n| {
            vec![
                Value::Int(n),
                Value::Text(format!("customer {n}")),
                Value::Int(n * 37 % 500),
            ]
        })
        .collect();
    assert!(table.append(page).is_ok());
    table.finish();
    Grid::new(table, vec!["id".into(), "name".into(), "total".into()])
}

fn main() {
    let directory = std::env::temp_dir().join("bobr-results-example");
    gpui_kit::application()
        .with_assets(Assets)
        .run(move |cx: &mut App| {
            bobr_ui::init(cx);
            layout::init(cx);
            let data = Data::open(&directory).expect("a workspace directory");
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(MainWindow::saved_bounds(&data, cx))),
                ..Default::default()
            };
            cx.on_window_closed(|cx, _| cx.quit()).detach();
            gpui_kit::open_window(options, cx, move |window, cx| {
                let main = cx.new(|cx| MainWindow::new(data, window, cx));
                let shown = main.clone();
                window.defer(cx, move |window, cx| {
                    let view = shown.update(cx, |main, cx| {
                        main.open(Source::New(1), window, cx);
                        main.result_view(window, cx)
                    });
                    let view = view.expect("a script tab");
                    view.update(cx, |view, cx| {
                        let grid = view.show(rows(), Duration::from_millis(12), false, window, cx);
                        view.toggle_settings(cx);
                        view.set_column(2, true, Some(true), "> 100", window, cx);
                        grid.update(cx, |grid, cx| {
                            grid.update(cx, |d| d.grid.select(Place { row: 0, column: 1 }))
                        });
                    });
                });
                main
            })
            .detach_and_log_err(cx);
        });
}
