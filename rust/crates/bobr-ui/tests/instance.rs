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

//! A second start hands its command line to the first one; the window does what it says.

use std::ffi::OsString;
use std::fs;
use std::path::PathBuf;

use bobr_ui::instance::{self, Command};
use bobr_ui::layout::data::Data;
use bobr_ui::layout::{MainWindow, Source};
use gpui_kit::prelude::*;
use gpui_kit::{TestAppContext, px, size};

fn folder(name: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!("bobr-{name}-{}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    root
}

#[test]
fn the_arguments_of_dbeaver() {
    let args = "--data /d -f a.sql,b.sql -con name=x|connect=false c.sql -newInstance";
    let found = instance::arguments(args.split(' ').map(OsString::from));
    assert_eq!(found.data, Some(PathBuf::from("/d")));
    assert!(found.new_instance);
    let files: Vec<PathBuf> = ["a.sql", "b.sql", "c.sql"].map(PathBuf::from).into();
    assert_eq!(found.command.files, files);
    assert_eq!(found.command.connections, ["name=x|connect=false"]);
    assert!(instance::arguments([]).command.is_empty());
}

#[cfg(unix)]
#[test]
fn a_second_start_reaches_the_first() {
    let root = folder("instance");
    let command = Command {
        files: vec![root.join("a.sql")],
        connections: vec!["one".to_owned()],
        front: true,
        ..Command::default()
    };
    assert!(!instance::send(&root, &command));
    let mut listener = instance::listen(&root).unwrap();
    // the socket is taken
    assert!(instance::listen(&root).is_none());
    assert!(instance::send(&root, &command));
    assert_eq!(listener.try_recv().unwrap(), command);
    use std::os::unix::fs::PermissionsExt as _;
    let mode = fs::metadata(root.join("instance.sock"))
        .unwrap()
        .permissions();
    assert_eq!(mode.mode() & 0o777, 0o600);
    fs::remove_dir_all(root).unwrap();
}

#[gpui_kit::test]
fn the_window_opens_what_it_is_asked_for(cx: &mut TestAppContext) {
    cx.update(|cx| {
        bobr_ui::init(cx);
        bobr_ui::layout::init(cx);
    });
    let root = folder("command-line");
    let script = root.join("a.sql");
    fs::write(&script, "SELECT 1;").unwrap();
    let data = Data::open(root.clone()).unwrap();
    let mut made = None;
    let window = cx.open_window(size(px(1200.), px(800.)), |window, cx| {
        let main = cx.new(|cx| MainWindow::new(data, window, cx));
        made = Some(main.clone());
        gpui_kit::base::Root::new(main, window, cx)
    });
    let (window, main): (gpui_kit::AnyWindowHandle, _) = (window.into(), made.unwrap());
    let command = Command {
        files: vec![script.clone()],
        connections: vec!["no such".to_owned()],
        ..Command::default()
    };
    cx.update_window(window, |_, window, cx| {
        main.update(cx, |main, cx| main.run_command(command, window, cx));
    })
    .unwrap();
    cx.run_until_parked();
    let file = Source::File(script);
    cx.update(|cx| {
        let editors = MainWindow::editors(cx);
        assert!(
            editors
                .iter()
                .any(|editor| *editor.read(cx).source() == file)
        );
    });
    cx.update_window(window, |_, window, cx| {
        let close = Command {
            close_tabs: true,
            ..Command::default()
        };
        main.update(cx, |main, cx| main.run_command(close, window, cx));
    })
    .unwrap();
    cx.run_until_parked();
    assert_eq!(cx.update(|cx| MainWindow::editors(cx).len()), 0);
    fs::remove_dir_all(root).unwrap();
}
