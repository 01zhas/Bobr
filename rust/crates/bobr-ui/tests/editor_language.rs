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

//! Proposals, errors and formatting in the editor, with a catalog of made up objects.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(unix)]
use std::time::Duration;

use bobr_catalog::{Answer, Catalog, ConnectionId, Load, Object, ObjectKind, Request, Segment};
use bobr_sql::Dialect;
use bobr_sql::completion::Session;
#[cfg(unix)]
use bobr_sql::format::External;
use bobr_ui::editor::language::{Language, Source};
use bobr_ui::editor::view::{Formatting, MetadataRefreshed, SqlEditor, SqlEditorEvent};
use gpui_kit::prelude::*;
use gpui_kit::{AnyWindowHandle, Entity, TestAppContext, px, size};

fn object(kind: ObjectKind, name: &str) -> Object {
    Object {
        kind,
        name: name.into(),
        properties: [("type".into(), "text".into())].into_iter().collect(),
    }
}

/// Schema `s1` with the table `rhub_orders (id, rhub_total)`.
fn answer(load: Load) {
    let key = load.key();
    let path: Vec<&str> = key.path.iter().map(|s| &*s.name).collect();
    let Request::List(kind) = key.request else {
        panic!("only lists are read");
    };
    let names: &[&str] = match (kind, &path[..]) {
        (ObjectKind::Schema, []) => &["s1"],
        (ObjectKind::Table, ["s1"]) => &["rhub_orders"],
        (ObjectKind::Column, ["s1", "rhub_orders"]) => &["id", "rhub_total"],
        _ => &[],
    };
    let objects = names.iter().map(|n| object(kind, n)).collect();
    load.finish(Answer::Complete(objects));
}

fn language(connected: bool, asked: Arc<AtomicBool>) -> Language {
    Language {
        dialect: Dialect::PostgreSql,
        connection: connected.then(|| Source {
            session: Session {
                connection: ConnectionId(1),
                access: Arc::from("owner"),
                root: Vec::<Segment>::new(),
                namespace: ObjectKind::Schema,
                schema: Some("s1".to_owned()),
            },
            catalog: Catalog::new(100),
            load: Arc::new(move |load| {
                asked.store(true, Ordering::Relaxed);
                answer(load);
            }),
        }),
    }
}

struct Open {
    window: AnyWindowHandle,
    editor: Entity<SqlEditor>,
    asked: Arc<AtomicBool>,
}

fn open(cx: &mut TestAppContext) -> Open {
    cx.update(bobr_ui::init);
    let mut editor = None;
    let window = cx.open_window(size(px(900.), px(600.)), |window, cx| {
        let created = cx.new(|cx| SqlEditor::new(window, cx));
        editor = Some(created.clone());
        gpui_kit::component::Root::new(created, window, cx)
    });
    cx.run_until_parked();
    let open = Open {
        window: window.into(),
        editor: editor.expect("the editor"),
        asked: Arc::default(),
    };
    let asked = open.asked.clone();
    cx.update_window(open.window, |_, window, cx| {
        open.editor.update(cx, |editor, cx| {
            editor.set_language(language(true, asked), cx);
            let state = editor.state().clone();
            state.update(cx, |state, cx| state.focus(window, cx));
        });
    })
    .expect("window");
    cx.run_until_parked();
    open
}

/// Types as the keyboard does and lets the debounce and the loads pass.
fn type_text(cx: &mut TestAppContext, open: &Open, text: &str) {
    cx.simulate_input(open.window, text);
    settle(cx);
}

fn settle(cx: &mut TestAppContext) {
    for _ in 0..100 {
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(20));
        cx.run_until_parked();
    }
}

fn text(cx: &mut TestAppContext, open: &Open) -> String {
    cx.read(|cx| open.editor.read(cx).snapshot(cx).1.to_string())
}

fn press(cx: &mut TestAppContext, open: &Open, keys: &str) {
    cx.simulate_keystrokes(open.window, keys);
    settle(cx);
}

#[gpui_kit::test]
fn a_proposal_is_taken_with_enter_and_one_undo_returns(cx: &mut TestAppContext) {
    let open = open(cx);
    type_text(cx, &open, "select * from rhub");
    assert!(open.asked.load(Ordering::Relaxed));
    // in FROM the proposal brings an alias
    press(cx, &open, "enter");
    assert_eq!(text(cx, &open), "select * from rhub_orders ro");
    press(cx, &open, "secondary-z");
    assert_eq!(text(cx, &open), "select * from rhub");
}

#[gpui_kit::test]
fn columns_of_an_alias_and_escape(cx: &mut TestAppContext) {
    let open = open(cx);
    type_text(cx, &open, "select  from rhub_orders o");
    cx.update(|cx| open.editor.update(cx, |e, cx| e.set_cursor(7, cx)));
    type_text(cx, &open, "o.rhub");
    press(cx, &open, "enter");
    assert_eq!(text(cx, &open), "select o.rhub_total from rhub_orders o");
    // after escape Enter breaks the line again
    cx.update(|cx| open.editor.update(cx, |e, cx| e.set_cursor(0, cx)));
    type_text(cx, &open, "sel");
    press(cx, &open, "escape enter");
    assert!(text(cx, &open).starts_with("sel\nselect"));
}

#[gpui_kit::test]
fn a_change_of_connection_drops_what_was_asked_before(cx: &mut TestAppContext) {
    let open = open(cx);
    type_text(cx, &open, "select * from rhub");
    cx.update(|cx| {
        open.editor.update(cx, |e, cx| {
            e.set_language(language(false, Arc::default()), cx)
        });
    });
    settle(cx);
    press(cx, &open, "enter");
    assert_eq!(text(cx, &open), "select * from rhub\n");
}

#[gpui_kit::test]
fn errors_are_marked_and_go_away(cx: &mut TestAppContext) {
    let open = open(cx);
    type_text(cx, &open, "select * frm (");
    assert_eq!(cx.read(|cx| open.editor.read(cx).diagnostics().len()), 1);
    cx.update(|cx| {
        let state = open.editor.read(cx).state().clone();
        let end = state.read(cx).text().len();
        state.update(cx, |state, cx| state.set_selected_range(0..end, cx));
    });
    type_text(cx, &open, "select 1;");
    assert_eq!(cx.read(|cx| open.editor.read(cx).diagnostics().len()), 0);
}

#[gpui_kit::test]
fn formatting_a_selection_is_one_step_of_undo(cx: &mut TestAppContext) {
    let open = open(cx);
    let script = "select a,b from t;\nselect c,d from u;";
    type_text(cx, &open, script);
    press(cx, &open, "escape");
    cx.update(|cx| {
        let state = open.editor.read(cx).state().clone();
        state.update(cx, |state, cx| state.set_selected_range(0..18, cx));
    });
    press(cx, &open, "secondary-shift-f");
    let formatted = text(cx, &open);
    assert!(formatted.ends_with("\nselect c,d from u;"), "{formatted}");
    assert!(
        formatted.starts_with("select\n    a,\n    b\n"),
        "{formatted}"
    );
    press(cx, &open, "secondary-z");
    assert_eq!(text(cx, &open), script);
}

#[gpui_kit::test]
fn the_formatter_of_the_settings_is_used(cx: &mut TestAppContext) {
    let open = open(cx);
    type_text(cx, &open, "select a,b from t");
    press(cx, &open, "escape");
    cx.update(|cx| {
        open.editor.update(cx, |editor, _| {
            editor.set_formatting(|_| Formatting {
                compact: true,
                ..Formatting::default()
            })
        });
    });
    press(cx, &open, "secondary-shift-f");
    assert_eq!(text(cx, &open), "select a, b\nfrom t");

    #[cfg(unix)]
    {
        cx.executor().allow_parking();
        cx.update(|cx| {
            open.editor.update(cx, |editor, _| {
                editor.set_formatting(|_| Formatting {
                    external: Some(External {
                        command: "tr a-z A-Z".to_owned(),
                        use_file: false,
                        timeout: Duration::from_secs(10),
                    }),
                    ..Formatting::default()
                })
            });
        });
        press(cx, &open, "secondary-shift-f");
        cx.run_until_parked();
        assert_eq!(text(cx, &open), "SELECT A, B\nFROM T");
    }
}

#[gpui_kit::test]
fn a_word_of_the_script_is_proposed_if_asked(cx: &mut TestAppContext) {
    let open = open(cx);
    cx.update(|cx| {
        open.editor
            .update(cx, |editor, _| editor.set_word_proposals(|_| true));
    });
    type_text(cx, &open, "-- zzzyx\nzzz");
    press(cx, &open, "enter");
    assert_eq!(text(cx, &open), "-- zzzyx\nzzzyx");
}

#[gpui_kit::test]
fn the_name_at_the_cursor_is_opened(cx: &mut TestAppContext) {
    let open = open(cx);
    type_text(cx, &open, "select * from s1.\"rhub_orders\" o");
    press(cx, &open, "escape");
    let names = Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = names.clone();
    cx.update(|cx| {
        cx.subscribe(&open.editor, move |_, event: &SqlEditorEvent, _| {
            if let SqlEditorEvent::OpenObject(name) = event {
                seen.lock().expect("names").push(name.clone());
            }
        })
        .detach();
        open.editor.update(cx, |e, cx| e.set_cursor(20, cx));
    });
    press(cx, &open, "f4");
    assert_eq!(*names.lock().expect("names"), [["s1", "\"rhub_orders\""]]);
}

/// `cargo test --release --test editor_language -- --ignored --nocapture`
#[gpui_kit::test]
#[ignore = "a measurement, not a check"]
fn time_to_proposals_in_a_long_script(cx: &mut TestAppContext) {
    let open = open(cx);
    type_text(cx, &open, "select * from rhub");
    press(cx, &open, "escape");
    for statements in [10, 1_000, 10_000] {
        let script = "select id, rhub_total from rhub_orders o where o.id > 1;\n"
            .repeat(statements)
            + "select * from ";
        let bytes = script.len();
        cx.update_window(open.window, |_, window, cx| {
            open.editor.update(cx, |editor, cx| {
                editor.set_text(script, window, cx);
                editor.set_cursor(bytes, cx);
            });
        })
        .expect("window");
        settle(cx);
        let started = std::time::Instant::now();
        cx.simulate_input(open.window, "rhub");
        cx.run_until_parked();
        let typed = started.elapsed() / 4;
        press(cx, &open, "enter");
        let end = text(cx, &open);
        let end = &end[end.len().saturating_sub(60)..];
        assert!(end.contains("from rhub_orders"), "{end:?}");
        println!("{bytes} bytes: {typed:?} for one character with its list");
    }
}

#[gpui_kit::test]
fn unknown_names_are_marked_once_the_metadata_is_read(cx: &mut TestAppContext) {
    let open = open(cx);
    let messages = |cx: &mut TestAppContext| {
        cx.read(|cx| {
            let found = open.editor.read(cx).diagnostics().iter();
            found.map(|d| d.message.clone()).collect::<Vec<_>>()
        })
    };
    type_text(cx, &open, "select nope from rhub_orders");
    press(cx, &open, "escape");
    assert_eq!(messages(cx), ["Column nope not found"]);
    cx.update(|cx| open.editor.update(cx, |e, cx| e.metadata_changed(cx)));
    settle(cx);
    assert_eq!(messages(cx), ["Column nope not found"]);
    cx.update_window(open.window, |_, window, cx| {
        open.editor.update(cx, |e, cx| {
            e.set_text("select id from rhub_orders".to_owned(), window, cx)
        });
    })
    .expect("window");
    settle(cx);
    assert_eq!(messages(cx), [""; 0]);
}

#[gpui_kit::test]
fn a_refresh_reads_the_names_of_the_script_again(cx: &mut TestAppContext) {
    let open = open(cx);
    type_text(cx, &open, "select id from rhub_orders");
    press(cx, &open, "escape");
    open.asked.store(false, Ordering::Relaxed);
    settle(cx);
    // without a refresh the database is not asked again
    assert!(!open.asked.load(Ordering::Relaxed));
    cx.update(|cx| {
        cx.default_global::<MetadataRefreshed>();
    });
    settle(cx);
    assert!(open.asked.load(Ordering::Relaxed));
}
