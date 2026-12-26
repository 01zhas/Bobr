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

//! The commands of the SQL editor, headless. The last test runs statements on a real server,
//! set up as for `console.rs`.

// No glob import of `gpui_kit`: `gpui_kit::test` would replace the `#[test]` of its own macro
use std::fs;
use std::path::PathBuf;

use bobr_ui::connection::{self, Java};
use bobr_ui::layout::{self, EditorPanel, MainWindow, Source, commands, data::Data};
use bobr_ui::navigator::TreePanel;
use bobr_ui::navigator::model::{Node, View};
use gpui_kit::component::WindowExt as _;
use gpui_kit::prelude::*;
use gpui_kit::{Action, AnyWindowHandle, Entity, TestAppContext, px, size};

fn dispatch(cx: &mut TestAppContext, window: AnyWindowHandle, action: impl Action) {
    cx.update_window(window, |_, window, cx| {
        window.dispatch_action(action.boxed_clone(), cx);
    })
    .unwrap();
    cx.run_until_parked();
}

fn directory() -> PathBuf {
    let path = std::env::temp_dir().join(format!("bobr-commands-{}", Data::buffer_id()));
    fs::create_dir_all(path.join("workspace")).unwrap();
    path
}

fn start(cx: &mut TestAppContext, root: &PathBuf) -> (AnyWindowHandle, Entity<MainWindow>) {
    cx.update(|cx| {
        bobr_ui::init(cx);
        layout::init(cx);
    });
    let data = Data::open(root).unwrap();
    let mut main = None;
    let window = cx.open_window(size(px(1200.), px(800.)), |window, cx| {
        let view = cx.new(|cx| MainWindow::new(data, window, cx));
        main = Some(view.clone());
        gpui_kit::base::Root::new(view, window, cx)
    });
    cx.run_until_parked();
    (window.into(), main.unwrap())
}

fn open(
    cx: &mut TestAppContext,
    window: AnyWindowHandle,
    main: &Entity<MainWindow>,
    source: Source,
) {
    cx.update_window(window, |_, window, cx| {
        main.update(cx, |main, cx| main.open(source, window, cx));
    })
    .unwrap();
    cx.run_until_parked();
}

/// Replaces the text of the active editor, with everything of it selected afterwards.
fn write(cx: &mut TestAppContext, window: AnyWindowHandle, text: &str) {
    cx.simulate_keystrokes(window, "secondary-a");
    cx.simulate_input(window, text);
    cx.simulate_keystrokes(window, "secondary-a");
    cx.run_until_parked();
}

fn active(cx: &mut TestAppContext) -> Entity<EditorPanel> {
    cx.update(|cx| MainWindow::active_editor(cx).expect("an editor"))
}

fn text(cx: &mut TestAppContext) -> String {
    let editor = active(cx);
    cx.update(|cx| editor.read(cx).text(cx))
}

fn cursor(cx: &mut TestAppContext) -> usize {
    let editor = active(cx);
    cx.update(|cx| editor.read(cx).cursor(cx))
}

fn dialog(cx: &mut TestAppContext, window: AnyWindowHandle) -> bool {
    cx.update_window(window, |_, window, cx| window.has_active_dialog(cx))
        .unwrap()
}

/// Accepts the dialog and lets the focus come back.
fn confirm(cx: &mut TestAppContext, window: AnyWindowHandle) {
    dispatch(
        cx,
        window,
        gpui_kit::base::actions::Confirm { secondary: false },
    );
    cx.executor()
        .advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
}

const PROFILES: &str = r#"{"version": 1, "projects": {"General": {"profiles": {
    "p1": {"name": "local", "driver": "postgres-jdbc", "configuration": {
        "host": "localhost", "port": "PORT", "database": "postgres", "user": "USER"}}}}}}"#;

#[gpui_kit::test]
fn commands_on_the_text_and_the_script(cx: &mut TestAppContext) {
    let root = directory();
    let state = PROFILES.replace("PORT", "1").replace("USER", "nobody");
    fs::write(root.join("workspace/state.json"), state).unwrap();
    let data = Data::open(&root).unwrap();
    data.store
        .save_script("General", "Scripts/one.sql", b"select 1;\n", None)
        .unwrap();
    let (window, main) = start(cx, &root);
    open(cx, window, &main, Source::New(1));

    write(cx, window, "select a");
    dispatch(cx, window, commands::ToggleLineComment);
    assert_eq!(text(cx), "--select a");
    dispatch(cx, window, commands::ToggleLineComment);
    assert_eq!(text(cx), "select a");
    write(cx, window, "select a");
    dispatch(cx, window, commands::ToggleBlockComment);
    assert_eq!(text(cx), "/*select a*/");

    write(cx, window, "  a  ");
    dispatch(cx, window, commands::TrimSpaces);
    assert_eq!(text(cx), "a");
    write(cx, window, "  a  ");
    dispatch(cx, window, commands::TrimLeadingSpaces);
    assert_eq!(text(cx), "a  ");
    write(cx, window, "  a  ");
    dispatch(cx, window, commands::TrimTrailingSpaces);
    assert_eq!(text(cx), "  a");
    write(cx, window, "aB");
    dispatch(cx, window, commands::UpperCase);
    assert_eq!(text(cx), "AB");
    write(cx, window, "aB");
    dispatch(cx, window, commands::LowerCase);
    assert_eq!(text(cx), "ab");

    write(cx, window, "(a)");
    cx.simulate_keystrokes(window, "left");
    dispatch(cx, window, commands::GoToBracket);
    let at_first = cursor(cx);
    dispatch(cx, window, commands::GoToBracket);
    assert_ne!(cursor(cx), at_first);
    dispatch(cx, window, commands::SelectToBracket);

    // the view only: the text stays
    write(cx, window, "select 1");
    for _ in 0..2 {
        dispatch(cx, window, commands::WordWrap);
        dispatch(cx, window, commands::Folding);
        dispatch(cx, window, commands::SqlParser);
        dispatch(cx, window, commands::FoldAll);
        dispatch(cx, window, commands::UnfoldAll);
        dispatch(cx, window, commands::MaximizeResults);
        dispatch(cx, window, commands::MultipleResults);
        dispatch(cx, window, commands::PinResult);
    }
    assert_eq!(text(cx), "select 1");

    write(cx, window, "select 1;\n\nselect 2;");
    cx.simulate_keystrokes(window, "right");
    dispatch(cx, window, commands::PreviousQuery);
    // the caret is after the statement and its delimiter
    assert_eq!(cursor(cx), "select 1;".len());
    dispatch(cx, window, commands::NextQuery);
    assert!(cursor(cx) > "select 1;\n\n".len());
    dispatch(cx, window, commands::CopyQuery);
    let copied = cx.read_from_clipboard().and_then(|item| item.text());
    assert_eq!(copied.as_deref(), Some("select 2"));

    write(cx, window, "a b");
    dispatch(cx, window, commands::SearchWeb);
    assert_eq!(
        cx.opened_url().as_deref(),
        Some("https://www.google.com/search?q=a+b")
    );

    write(cx, window, "a\nb");
    dispatch(cx, window, commands::DelimitedList);
    assert!(dialog(cx, window));
    confirm(cx, window);
    assert_eq!(text(cx), "\"a\",\"b\"");

    // the connection of what is chosen in the navigator
    let tree = cx.update(|cx| TreePanel::of(View::Connections, cx).expect("the navigator"));
    cx.update(|cx| {
        tree.update(cx, |tree, cx| {
            let node = Node::Connection {
                project: "General".into(),
                id: "p1".into(),
            };
            tree.reveal(node, cx)
        })
    });
    cx.run_until_parked();
    dispatch(cx, window, commands::ConnectionFromNavigator);
    let editor = active(cx);
    let chosen = cx.update(|cx| editor.read(cx).chosen_connection().map(str::to_owned));
    assert_eq!(chosen.as_deref(), Some("local"));
    dispatch(cx, window, commands::SyncConnection);
    dispatch(cx, window, commands::SyncConnection);
    dispatch(cx, window, commands::RefreshSchema);

    dispatch(cx, window, commands::ShowScripts);
    assert!(cx.update(|cx| TreePanel::of(View::Files, cx)).is_some());
    open(cx, window, &main, Source::New(1));

    // a script of the project: the last one, renamed, then deleted
    dispatch(cx, window, commands::RecentScript);
    assert_eq!(text(cx), "select 1;\n");
    dispatch(cx, window, commands::RenameScript);
    assert!(dialog(cx, window));
    dispatch(cx, window, gpui_kit::component::input::SelectAll);
    cx.simulate_input(window, "two.sql");
    confirm(cx, window);
    let scripts = root.join("workspace/projects/General/Scripts");
    assert!(scripts.join("two.sql").exists() && !scripts.join("one.sql").exists());
    open(cx, window, &main, Source::New(1));
    dispatch(cx, window, commands::RecentScript);

    let imported = root.join("imported.sql");
    fs::write(&imported, "select 2;").unwrap();
    let editor = active(cx);
    cx.update_window(window, |_, window, cx| {
        main.update(cx, |main, cx| {
            main.load_script(&editor, std::slice::from_ref(&imported), window, cx)
        });
    })
    .unwrap();
    cx.run_until_parked();
    assert_eq!(text(cx), "select 2;\n");

    let exported = root.join("exported.sql");
    dispatch(cx, window, commands::ExportScript);
    cx.simulate_new_path_selection(|_| Some(exported.clone()));
    cx.run_until_parked();
    assert_eq!(fs::read_to_string(&exported).unwrap(), "select 2;\n");

    dispatch(cx, window, commands::DeleteScript);
    assert!(dialog(cx, window));
    confirm(cx, window);
    let script = root.join("workspace/projects/General/Scripts/two.sql");
    assert!(!script.exists());
    fs::remove_dir_all(root).unwrap();
}

#[gpui_kit::test]
#[ignore = "needs a JDBC worker and a PostgreSQL server, see console.rs"]
fn statements_run_on_postgresql(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let port = std::env::var("BOBR_PG_PORT").unwrap_or_else(|_| "5432".into());
    let user = std::env::var("BOBR_PG_USER").expect("BOBR_PG_USER");
    let root = directory();
    let state = PROFILES.replace("PORT", &port).replace("USER", &user);
    fs::write(root.join("workspace/state.json"), state).unwrap();
    let data = Data::open(&root).unwrap();
    let profile = data.profiles().remove(0);
    let java = Java::from_environment(data.root());
    let (window, main) = start(cx, &root);
    open(cx, window, &main, Source::New(1));
    let connected = connection::open(&java, &profile, None, 1).expect("a connection");
    cx.update(|cx| {
        connection::global(cx).update(cx, |all, cx| all.set(Some(connected), cx));
        main.update(cx, |main, cx| {
            let mut session = main.session().clone();
            session.connection = Some("local".into());
            main.set_session(session, cx);
        });
    });
    cx.run_until_parked();
    let results = |cx: &mut TestAppContext| cx.update(|cx| main.read(cx).result_views(cx).len());

    write(cx, window, "select * from generate_series(1, 450)");
    dispatch(cx, window, commands::SelectAllRows);
    assert_eq!(rows(cx, &main), 450);
    write(cx, window, "1 + 1");
    dispatch(cx, window, commands::EvaluateExpression);
    assert_eq!(rows(cx, &main), 1);

    write(cx, window, "select 1;\nselect 2;\nselect 3;");
    cx.simulate_keystrokes(window, "left down");
    dispatch(cx, window, commands::ExecuteFromPosition);
    assert_eq!(results(cx), 2);
    // a pinned result stays when the next script runs
    dispatch(cx, window, commands::PinResult);
    dispatch(cx, window, commands::MultipleResults);
    write(cx, window, "select 4");
    dispatch(cx, window, commands::ExecuteScript);
    assert_eq!(results(cx), 2);
    dispatch(cx, window, commands::MaximizeResults);
    fs::remove_dir_all(root).unwrap();
}

/// How many rows the last result has.
fn rows(cx: &mut TestAppContext, main: &Entity<MainWindow>) -> usize {
    cx.update(|cx| {
        let view = main.read(cx).result_views(cx).pop().expect("the results");
        let grid = view.read(cx).grid().expect("a result").clone();
        grid.read(cx).state.read(cx).delegate().grid.rows()
    })
}

#[gpui_kit::test]
fn an_address_leads_to_the_wizard(cx: &mut TestAppContext) {
    let root = directory();
    let (window, _main) = start(cx, &root);
    dispatch(cx, window, layout::commands::NewConnectionFromUrl);
    assert!(dialog(cx, window));
    // Enter does nothing while no driver fits
    confirm(cx, window);
    assert!(dialog(cx, window));
    cx.simulate_input(window, "jdbc:postgresql://db/shop");
    confirm(cx, window);
    assert!(dialog(cx, window), "the wizard is open");
    cx.update_window(window, |_, window, cx| window.close_dialog(cx))
        .unwrap();
    cx.run_until_parked();
    assert!(!dialog(cx, window), "the address dialog is gone");
}
