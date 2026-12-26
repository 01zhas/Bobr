//! The Bobr client. `bobr [--data <directory>] [--import <DBeaver workspace>] [-f <file>]
//! [-con <specification>] [-newInstance] [-bringToFront] [-closeTabs] [-disconnectAll] [-stop]
//! [file…]`

use std::process::ExitCode;

use bobr_ui::components::assets::Assets;
use bobr_ui::connection::{self, Java};
use bobr_ui::instance::{self, Arguments};
use bobr_ui::layout::{self, MainWindow, data::Data};
use bobr_ui::policy::Policy;
use gpui_kit::prelude::*;
use gpui_kit::{App, WindowBounds, WindowOptions};

fn main() -> ExitCode {
    let mut args: Vec<_> = std::env::args_os().skip(1).collect();
    let policy = Policy::take(&mut args);
    let Arguments {
        command,
        data: root,
        import,
        new_instance,
    } = instance::arguments(args);
    let Some(root) = root.or_else(Data::default_root) else {
        eprintln!("bobr: no home directory, pass --data <directory>");
        return ExitCode::FAILURE;
    };
    // a running window does what a second start asks for; an import is for this start
    if !new_instance && import.is_none() && !command.is_empty() && instance::send(&root, &command) {
        return ExitCode::SUCCESS;
    }
    // there is nothing to stop
    if command.stop {
        return ExitCode::SUCCESS;
    }
    let data = match Data::open(root) {
        Ok(data) => data,
        Err(error) => {
            eprintln!("bobr: {error}");
            return ExitCode::FAILURE;
        }
    };
    copy_drivers(&data);
    if let Some(workspace) = import {
        match data.store.import(&workspace) {
            Ok(imported) => {
                for problem in imported.problems {
                    eprintln!("bobr: {problem}");
                }
            }
            Err(error) => {
                eprintln!("bobr: {error}");
                return ExitCode::FAILURE;
            }
        }
    }
    let later = instance::listen(data.root());
    gpui_kit::application()
        .with_assets(Assets)
        .run(move |cx: &mut App| {
            bobr_ui::init(cx);
            cx.set_global(policy);
            layout::init(cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(MainWindow::saved_bounds(&data, cx))),
                // Wayland desktops group windows and find the icon by it
                app_id: Some("bobr".into()),
                ..Default::default()
            };
            cx.on_window_closed(|cx, _| cx.quit()).detach();
            gpui_kit::open_window(options, cx, move |window, cx| {
                window.set_window_title("Bobr");
                cx.new(|cx| {
                    let mut main = MainWindow::new(data, window, cx);
                    // a dialog needs the root of the window, which is made after this
                    cx.defer_in(window, MainWindow::first_run);
                    cx.defer_in(window, |main, window, cx| {
                        main.run_command(command, window, cx);
                    });
                    if let Some(later) = later {
                        main.listen(later, window, cx);
                    }
                    main
                })
            })
            .detach_and_log_err(cx);
        });
    ExitCode::SUCCESS
}

/// The drivers which come with the application go where the wizard adds others, because the
/// application itself must not change.
fn copy_drivers(data: &Data) {
    let java = Java::from_environment(data.root());
    let Some(bundled) = connection::resources().map(|r| r.join("drivers")) else {
        return;
    };
    for jar in std::fs::read_dir(bundled).into_iter().flatten().flatten() {
        let copy = java.drivers.join(jar.file_name());
        if !copy.exists()
            && let Err(error) = std::fs::create_dir_all(&java.drivers)
                .and_then(|()| std::fs::copy(jar.path(), &copy).map(drop))
        {
            eprintln!("bobr: {}: {error}", copy.display());
        }
    }
}
