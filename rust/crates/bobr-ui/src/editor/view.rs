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

//! The editor of SQL scripts: the code editor of GPUI Kit (its buffer, input method, selection,
//! undo, folding, search and drawing) with a file, bookmarks and a status line.

use std::hash::{DefaultHasher, Hasher};
use std::path::PathBuf;

use encoding_rs::Encoding;
use gpui_kit::component::input::{
    Editor, EditorState, GutterDecoration, GutterDecorationCollection, InputEvent, Rope,
    RopeExt as _,
};
use gpui_kit::component::{ActiveTheme as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{App, Context, Entity, EventEmitter, KeyBinding, Window, actions, div};

use super::buffer::{Document, FileError, LARGE};
use crate::i18n::tr;
use crate::primary;

actions!(sql_editor, [Save, ToggleBookmark, NextBookmark]);

const CONTEXT: &str = "BobrSqlEditor";

/// Search, replace, undo and the movement keys are those of the component.
pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new(primary!("s"), Save, Some(CONTEXT)),
        KeyBinding::new(primary!("f2"), ToggleBookmark, Some(CONTEXT)),
        KeyBinding::new("f2", NextBookmark, Some(CONTEXT)),
    ]);
}

pub enum SqlEditorEvent {
    /// The text is now at this revision. Analysis takes [`SqlEditor::snapshot`] and drops a result
    /// of an older revision, so typing never waits for it.
    Changed(u64),
    /// Saving did not happen. The file and the text are as they were.
    SaveFailed(FileError),
}

pub struct SqlEditor {
    state: Entity<EditorState>,
    document: Option<Document>,
    /// Length and hash of the text in the file.
    saved: (usize, u64),
    dirty: bool,
    revision: u64,
    bookmarks: GutterDecorationCollection,
}

impl EventEmitter<SqlEditorEvent> for SqlEditor {}

fn hash(text: &Rope) -> (usize, u64) {
    let mut hasher = DefaultHasher::new();
    for chunk in text.chunks() {
        for byte in chunk.as_bytes() {
            hasher.write_u8(*byte);
        }
    }
    (text.len(), hasher.finish())
}

impl SqlEditor {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let state = cx.new(|cx| {
            EditorState::new(window, cx)
                .language("sql")
                .line_number(true)
                .folding(true)
                .searchable(true)
                .soft_wrap(false)
        });
        cx.subscribe(&state, |this, state, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                let text = state.read(cx).text();
                // the hash is taken only when the length is the saved one again
                this.dirty = text.len() != this.saved.0 || hash(text) != this.saved;
                this.revision += 1;
                cx.emit(SqlEditorEvent::Changed(this.revision));
                cx.notify();
            }
        })
        .detach();
        // the status line follows the cursor
        cx.observe(&state, |_, _, cx| cx.notify()).detach();
        let bookmarks = state.update(cx, |state, cx| {
            state.create_gutter_decorations_collection(Vec::new(), cx)
        });
        Self {
            state,
            document: None,
            saved: hash(&Rope::new()),
            dirty: false,
            revision: 0,
            bookmarks,
        }
    }

    /// Reads a file in place of what the editor held. The caller asks about unsaved text first.
    pub fn open(
        &mut self,
        path: PathBuf,
        encoding: Option<&'static Encoding>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), FileError> {
        let (document, text) = Document::open(path, encoding)?;
        let large = text.len() > LARGE;
        self.bookmarks.set(Vec::new(), cx);
        self.state.update(cx, |state, cx| {
            // highlighting and folds of a very large script would hold up typing
            state.set_highlighter(if large { "text" } else { "sql" }, cx);
            state.set_folding(!large, window, cx);
            state.set_value(text, window, cx);
        });
        self.document = Some(document);
        self.saved = hash(self.state.read(cx).text());
        self.dirty = false;
        self.revision += 1;
        cx.emit(SqlEditorEvent::Changed(self.revision));
        cx.notify();
        Ok(())
    }

    /// The first [`SqlEditor::save`] of a script without a file writes it to `path`.
    pub fn save_as(&mut self, path: PathBuf, cx: &mut Context<Self>) -> Result<(), FileError> {
        let mut document = Document::new(path);
        let text = self.state.read(cx).value();
        document.save(&text, false)?;
        self.document = Some(document);
        self.note_saved(cx);
        Ok(())
    }

    /// `overwrite` is the answer of the user to [`FileError::Changed`].
    pub fn save(&mut self, overwrite: bool, cx: &mut Context<Self>) -> Result<(), FileError> {
        let Some(document) = self.document.as_mut() else {
            return Ok(());
        };
        let text = self.state.read(cx).value();
        document.save(&text, overwrite)?;
        self.note_saved(cx);
        Ok(())
    }

    fn note_saved(&mut self, cx: &mut Context<Self>) {
        self.saved = hash(self.state.read(cx).text());
        self.dirty = false;
        cx.notify();
    }

    pub fn document(&self) -> Option<&Document> {
        self.document.as_ref()
    }

    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    pub fn state(&self) -> &Entity<EditorState> {
        &self.state
    }

    /// The text and its revision. A copy of the rope shares its memory.
    pub fn snapshot(&self, cx: &App) -> (u64, Rope) {
        (self.revision, self.state.read(cx).text().clone())
    }

    /// The byte offset of the cursor, to bring it back with [`SqlEditor::set_cursor`].
    pub fn cursor(&self, cx: &App) -> usize {
        self.state.read(cx).cursor()
    }

    pub fn set_cursor(&mut self, offset: usize, cx: &mut Context<Self>) {
        self.state.update(cx, |state, cx| {
            let offset = offset.min(state.text().len());
            state.set_selected_range(offset..offset, cx);
        });
    }

    /// Lines with a bookmark, counted from 0. They move with the text.
    pub fn bookmarks(&self, cx: &App) -> Vec<usize> {
        let text = self.state.read(cx).text();
        let mut lines: Vec<usize> = self
            .bookmarks
            .get_ranges(cx)
            .iter()
            .map(|range| text.offset_to_point(range.start).row)
            .collect();
        lines.sort_unstable();
        lines.dedup();
        lines
    }

    fn mark(&mut self, lines: &[usize], cx: &mut Context<Self>) {
        let text = self.state.read(cx).text();
        let color = cx.theme().primary;
        let marks = lines
            .iter()
            .map(|&line| {
                let start = text.line_start_offset(line);
                GutterDecoration::new(start..start)
                    .with_color(color)
                    .with_folded_color(color)
            })
            .collect();
        self.bookmarks.set(marks, cx);
        cx.notify();
    }

    pub fn toggle_bookmark(&mut self, cx: &mut Context<Self>) {
        let line = self.state.read(cx).cursor_position().line as usize;
        let mut lines = self.bookmarks(cx);
        match lines.binary_search(&line) {
            Ok(at) => drop(lines.remove(at)),
            Err(at) => lines.insert(at, line),
        }
        self.mark(&lines, cx);
    }

    pub fn next_bookmark(&mut self, cx: &mut Context<Self>) {
        let line = self.state.read(cx).cursor_position().line as usize;
        let lines = self.bookmarks(cx);
        if let Some(&next) = lines.iter().find(|&&l| l > line).or(lines.first()) {
            let offset = self.state.read(cx).text().line_start_offset(next);
            self.set_cursor(offset, cx);
        }
    }

    fn status(&self, cx: &App) -> String {
        let position = self.state.read(cx).cursor_position();
        let mut status = format!("{} : {}", position.line + 1, position.character + 1);
        if let Some(document) = &self.document {
            let bom = if document.has_bom() { " BOM" } else { "" };
            let end = if document.is_crlf() { "CRLF" } else { "LF" };
            status.push_str(&format!("   {}{bom}   {end}", document.encoding()));
        }
        if self.dirty {
            status.push_str("   ");
            status.push_str(&tr("editor.modified"));
        }
        status
    }
}

impl Render for SqlEditor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .size_full()
            .key_context(CONTEXT)
            .on_action(cx.listener(|this, _: &Save, _, cx| {
                if let Err(error) = this.save(false, cx) {
                    cx.emit(SqlEditorEvent::SaveFailed(error));
                }
            }))
            .on_action(cx.listener(|this, _: &ToggleBookmark, _, cx| this.toggle_bookmark(cx)))
            .on_action(cx.listener(|this, _: &NextBookmark, _, cx| this.next_bookmark(cx)))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .font_family(cx.theme().mono_font_family.clone())
                    .child(Editor::new(&self.state).h_full().bordered(false)),
            )
            .child(
                h_flex()
                    .px_2()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(self.status(cx)),
            )
    }
}
