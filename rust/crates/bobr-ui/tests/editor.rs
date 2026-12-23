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

//! The script editor: files stay byte for byte, and editing works on a real element tree.

use std::fs;
use std::path::PathBuf;

use bobr_ui::editor::buffer::{Document, FileError};
use bobr_ui::editor::view::SqlEditor;
use bobr_ui::i18n;
use encoding_rs::{UTF_8, WINDOWS_1251};
use gpui_kit::prelude::*;
use gpui_kit::{AnyWindowHandle, Entity, TestAppContext, px, size};

fn file(name: &str, bytes: &[u8]) -> PathBuf {
    let path = std::env::temp_dir().join(format!("bobr-editor-{}-{name}", std::process::id()));
    fs::write(&path, bytes).expect("write");
    path
}

#[test]
fn a_file_which_was_not_edited_keeps_every_byte() {
    let cases: [(&str, &[u8]); 6] = [
        ("lf", "select 'ы 😀';\n".as_bytes()),
        ("crlf", b"a\r\nb\r\n"),
        ("mixed", b"a\r\nb\nc\rd"),
        ("bom", b"\xef\xbb\xbfselect 1"),
        ("utf16le", b"\xff\xfea\0\r\0\n\0"),
        ("utf16be", b"\xfe\xff\0a\0\n"),
    ];
    for (name, bytes) in cases {
        let path = file(name, bytes);
        let (mut document, text) = Document::open(path.clone(), None).expect(name);
        assert_eq!(text.contains('\r'), name == "mixed", "{name}");
        document.save(&text, false).expect(name);
        assert_eq!(fs::read(&path).expect(name), bytes, "{name}");
        fs::remove_file(path).expect(name);
    }
}

#[test]
fn another_encoding_is_chosen_and_never_guessed() {
    let bytes = b"\xf2\xe5\xf1\xf2";
    let path = file("cp1251", bytes);
    assert!(matches!(
        Document::open(path.clone(), None),
        Err(FileError::Encoding("UTF-8"))
    ));
    let (mut document, text) = Document::open(path.clone(), Some(WINDOWS_1251)).expect("open");
    assert_eq!(text, "тест");
    assert!(matches!(
        document.save("😀", false),
        Err(FileError::Unencodable(_))
    ));
    assert_eq!(fs::read(&path).expect("read"), bytes);
    fs::remove_file(path).expect("remove");
}

#[test]
fn a_change_by_another_program_is_not_overwritten_unasked() {
    let path = file("changed", b"one");
    let (mut document, _) = Document::open(path.clone(), Some(UTF_8)).expect("open");
    assert!(!document.changed_on_disk());
    fs::write(&path, b"two").expect("write");
    assert!(matches!(
        document.save("mine", false),
        Err(FileError::Changed)
    ));
    assert_eq!(fs::read(&path).expect("read"), b"two");
    document.save("mine", true).expect("overwrite");
    assert_eq!(fs::read(&path).expect("read"), b"mine");
    fs::remove_file(&path).expect("remove");
    assert!(matches!(
        document.save("mine", false),
        Err(FileError::Changed)
    ));
    assert!(!path.exists());
    // a new script does not take the place of a file which appeared meanwhile
    fs::write(&path, b"there").expect("write");
    let mut new = Document::new(path.clone());
    assert!(matches!(new.save("mine", false), Err(FileError::Changed)));
    fs::remove_file(path).expect("remove");
}

#[cfg(unix)]
#[test]
fn a_link_and_the_permissions_stay() {
    use std::os::unix::fs::{PermissionsExt as _, symlink};

    let target = file("target", b"one");
    fs::set_permissions(&target, fs::Permissions::from_mode(0o600)).expect("mode");
    let link = target.with_extension("link");
    symlink(&target, &link).expect("link");
    let (mut document, _) = Document::open(link.clone(), None).expect("open");
    document.save("two", false).expect("save");
    assert!(fs::symlink_metadata(&link).expect("link").is_symlink());
    assert_eq!(fs::read(&target).expect("read"), b"two");
    let mode = fs::metadata(&target).expect("mode").permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
    fs::remove_file(link).expect("remove");
    fs::remove_file(target).expect("remove");
}

fn open(cx: &mut TestAppContext) -> (AnyWindowHandle, Entity<SqlEditor>) {
    cx.update(bobr_ui::init);
    let mut view = None;
    let window = cx.open_window(size(px(800.), px(600.)), |window, cx| {
        let editor = cx.new(|cx| SqlEditor::new(window, cx));
        view = Some(editor.clone());
        gpui_kit::base::Root::new(editor, window, cx)
    });
    (window.into(), view.expect("editor"))
}

fn load(
    cx: &mut TestAppContext,
    window: AnyWindowHandle,
    editor: &Entity<SqlEditor>,
    path: PathBuf,
) {
    cx.update_window(window, |_, window, cx| {
        editor.update(cx, |editor, cx| editor.open(path, None, window, cx))
    })
    .expect("window")
    .expect("open");
    cx.update_window(window, |_, window, cx| {
        let state = editor.read(cx).state().clone();
        state.update(cx, |state, cx| state.focus(window, cx));
    })
    .expect("window");
    cx.run_until_parked();
}

#[gpui_kit::test]
fn typing_undo_and_save(cx: &mut TestAppContext) {
    let (window, editor) = open(cx);
    let bytes = "выбор 😀\r\nfrom t\r\n".as_bytes();
    let path = file("typing", bytes);
    load(cx, window, &editor, path.clone());
    assert!(!cx.read(|cx| editor.read(cx).is_dirty()));
    cx.update(|cx| editor.update(cx, |editor, cx| editor.set_cursor("выбор 😀".len(), cx)));
    cx.simulate_keystrokes(window, "x enter y");
    cx.run_until_parked();
    let text = |cx: &mut TestAppContext| cx.read(|cx| editor.read(cx).snapshot(cx).1.to_string());
    assert_eq!(text(cx), "выбор 😀x\ny\nfrom t\n");
    assert!(cx.read(|cx| editor.read(cx).is_dirty()));
    cx.simulate_keystrokes(window, "secondary-s");
    cx.run_until_parked();
    assert_eq!(
        fs::read(&path).expect("read"),
        "выбор 😀x\r\ny\r\nfrom t\r\n".as_bytes()
    );
    assert!(!cx.read(|cx| editor.read(cx).is_dirty()));
    for _ in 0..8 {
        cx.simulate_keystrokes(window, "secondary-z");
    }
    cx.run_until_parked();
    assert_eq!(text(cx), "выбор 😀\nfrom t\n");
    assert_eq!(cx.read(|cx| editor.read(cx).cursor(cx)), "выбор 😀".len());
    fs::remove_file(path).expect("remove");
}

#[gpui_kit::test]
fn bookmarks_move_with_their_lines(cx: &mut TestAppContext) {
    let (window, editor) = open(cx);
    let path = file("marks", b"a\nb\nc\n");
    load(cx, window, &editor, path.clone());
    cx.update(|cx| editor.update(cx, |editor, cx| editor.set_cursor(2, cx)));
    cx.simulate_keystrokes(window, "secondary-f2");
    cx.run_until_parked();
    assert_eq!(cx.read(|cx| editor.read(cx).bookmarks(cx)), [1]);
    cx.update(|cx| editor.update(cx, |editor, cx| editor.set_cursor(0, cx)));
    cx.simulate_keystrokes(window, "enter");
    cx.run_until_parked();
    assert_eq!(cx.read(|cx| editor.read(cx).bookmarks(cx)), [2]);
    cx.update(|cx| editor.update(cx, |editor, cx| editor.set_cursor(0, cx)));
    cx.simulate_keystrokes(window, "f2");
    assert_eq!(cx.read(|cx| editor.read(cx).cursor(cx)), 3);
    // undo back to the saved text is not a change any more
    for _ in 0..4 {
        cx.simulate_keystrokes(window, "secondary-z");
    }
    cx.run_until_parked();
    assert!(!cx.read(|cx| editor.read(cx).is_dirty()));
    fs::remove_file(path).expect("remove");
}

#[test]
fn the_status_has_its_texts() {
    assert_eq!(rust_i18n_text("ru"), "Изменён");
    assert_eq!(rust_i18n_text("en"), "Modified");
}

fn rust_i18n_text(locale: &str) -> String {
    i18n::set_locale(locale);
    let text = i18n::tr("editor.modified");
    i18n::set_locale("en");
    text
}
