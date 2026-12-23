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
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use bobr_sql::Dialect;
use bobr_sql::analysis::Diagnostic;
use bobr_sql::format::{self, Edit};
use encoding_rs::Encoding;
use gpui_kit::component::highlighter::{Diagnostic as Mark, DiagnosticSeverity};
use gpui_kit::component::input::{
    Editor, EditorState, GutterDecoration, GutterDecorationCollection, InputEvent, Rope,
    RopeExt as _, ShowCompletions,
};
use gpui_kit::component::{ActiveTheme as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    App, Context, Entity, EventEmitter, Global, KeyBinding, Task, Window, actions, div,
};

use super::buffer::{Document, FileError, LARGE};
use super::language::{self, Analyzer, LIMIT, Language, Provider, Source};
use super::text::{self, Change, Morph, Trim};
use crate::i18n::tr;
use crate::primary;

actions!(
    sql_editor,
    [Save, ToggleBookmark, NextBookmark, Format, OpenObject]
);

/// Errors are looked for when typing pauses.
const PAUSE: Duration = Duration::from_millis(300);

const CONTEXT: &str = "BobrSqlEditor";

/// Search, replace, undo and the movement keys are those of the component.
pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new(primary!("s"), Save, Some(CONTEXT)),
        KeyBinding::new(primary!("f2"), ToggleBookmark, Some(CONTEXT)),
        KeyBinding::new("f2", NextBookmark, Some(CONTEXT)),
        // The text field binds Cmd+Shift+F to "replace" on macOS; DBeaver formats with it. A
        // binding at the depth of the field, made later, wins.
        KeyBinding::new(primary!("shift-f"), Format, Some("BobrSqlEditor > Input")),
        KeyBinding::new("f4", OpenObject, Some(CONTEXT)),
        KeyBinding::new("ctrl-space", ShowCompletions, Some(CONTEXT)),
    ]);
}

pub enum SqlEditorEvent {
    /// The text is now at this revision. Analysis takes [`SqlEditor::snapshot`] and drops a result
    /// of an older revision, so typing never waits for it.
    Changed(u64),
    /// Saving did not happen. The file and the text are as they were.
    SaveFailed(FileError),
    /// The formatter left the text as it was, with the reason.
    FormatRefused(Diagnostic),
    /// The person asked for the object named at the cursor; the host knows where it is.
    OpenObject(Vec<String>),
}

/// How [`SqlEditor::format`] lays the text out, from the settings.
#[derive(Clone, Debug, Default)]
pub struct Formatting {
    pub compact: bool,
    pub delimiter_on_blank_lines: bool,
    /// The command of the user takes the place of the built-in formatter.
    pub external: Option<format::External>,
}

pub struct SqlEditor {
    /// Reads the settings at the time of formatting.
    formatting: fn(&App) -> Formatting,
    /// Whether words of the script are proposed, from the settings.
    pub(super) word_proposals: fn(&App) -> bool,
    /// The running external formatter; replacing it drops its answer.
    formatter: Task<()>,
    state: Entity<EditorState>,
    document: Option<Document>,
    /// Length and hash of the text in the file.
    saved: (usize, u64),
    dirty: bool,
    revision: u64,
    bookmarks: GutterDecorationCollection,
    dialect: Option<Dialect>,
    analyzer: Option<Analyzer>,
    /// The connection whose tables and columns the names are checked against.
    source: Option<Source>,
    /// Shared with the providers of the language, see [`Provider::epoch`].
    epoch: Arc<AtomicU64>,
    diagnostics: Vec<Diagnostic>,
    /// The waiting or running search for errors; replacing it cancels it.
    analysis: Task<()>,
    signature: Option<String>,
    /// Long lines are broken on the screen.
    wrap: bool,
    folding: bool,
    /// Off, the script is neither coloured nor checked.
    parsing: bool,
}

impl EventEmitter<SqlEditorEvent> for SqlEditor {}

/// Set when objects of a database were read again on request, so that open editors do not go on
/// with what they read before.
#[derive(Default)]
pub struct MetadataRefreshed;

impl Global for MetadataRefreshed {}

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
                this.signature = None;
                this.analyze(cx);
                cx.notify();
            }
        })
        .detach();
        // the status line follows the cursor
        cx.observe(&state, |_, _, cx| cx.notify()).detach();
        cx.observe_global::<MetadataRefreshed>(Self::metadata_changed)
            .detach();
        let bookmarks = state.update(cx, |state, cx| {
            state.create_gutter_decorations_collection(Vec::new(), cx)
        });
        Self {
            formatting: |_| Formatting::default(),
            word_proposals: |_| false,
            formatter: Task::ready(()),
            state,
            document: None,
            saved: hash(&Rope::new()),
            dirty: false,
            revision: 0,
            bookmarks,
            dialect: None,
            analyzer: None,
            source: None,
            epoch: Arc::default(),
            diagnostics: Vec::new(),
            analysis: Task::ready(()),
            signature: None,
            wrap: false,
            folding: true,
            parsing: true,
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
        self.document = Some(document);
        self.set_text(text, window, cx);
        Ok(())
    }

    /// Puts in the text of a host which reads and writes the file itself.
    pub fn set_text(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        let large = text.len() > LARGE;
        self.bookmarks.set(Vec::new(), cx);
        let (parsing, folding) = (self.parsing, self.folding);
        self.state.update(cx, |state, cx| {
            // highlighting and folds of a very large script would hold up typing
            let plain = large || !parsing;
            state.set_highlighter(if plain { "text" } else { "sql" }, cx);
            state.set_folding(folding && !large, window, cx);
            state.set_value(text, window, cx);
        });
        self.saved = hash(self.state.read(cx).text());
        self.dirty = false;
        self.revision += 1;
        cx.emit(SqlEditorEvent::Changed(self.revision));
        self.analyze(cx);
        cx.notify();
    }

    /// Sets the dialect and the connection of the script. Call it again when either changes:
    /// answers asked for before are not shown.
    pub fn set_language(&mut self, language: Language, cx: &mut Context<Self>) {
        self.epoch.fetch_add(1, Ordering::Relaxed);
        let dialect = language.dialect;
        let analyzer = language::analyzer(dialect);
        self.source = language.connection.clone();
        let provider = language.connection.map(|source| {
            language::provider(Provider {
                dialect,
                analyzer: analyzer.clone(),
                source,
                epoch: self.epoch.clone(),
                editor: cx.weak_entity(),
            })
        });
        self.state.update(cx, |state, cx| {
            state.lsp_mut().completion_provider = provider;
            // setting the selection closes the list and drops the hint of the old connection
            state.set_selected_range(state.selected_range(), cx);
        });
        self.dialect = Some(dialect);
        self.analyzer = Some(analyzer);
        self.signature = None;
        self.analyze(cx);
        cx.notify();
    }

    /// Something was run on the connection: what was read about its objects may be out of date.
    pub fn metadata_changed(&mut self, cx: &mut Context<Self>) {
        let Some(source) = &self.source else {
            return;
        };
        source.catalog.invalidate(source.session.connection, &[]);
        self.analyze(cx);
    }

    /// Errors found in the current text.
    pub fn diagnostics(&self) -> &[Diagnostic] {
        &self.diagnostics
    }

    /// Asks the host to show the object named at the cursor.
    pub fn open_object(&mut self, cx: &mut Context<Self>) {
        let state = self.state.read(cx);
        let name = language::name_at(state.text(), state.cursor());
        if !name.is_empty() {
            cx.emit(SqlEditorEvent::OpenObject(name));
        }
    }

    pub(super) fn show_signature(&mut self, signature: Option<String>, cx: &mut Context<Self>) {
        self.signature = signature;
        cx.notify();
    }

    fn analyze(&mut self, cx: &mut Context<Self>) {
        let Some(analyzer) = self.analyzer.clone().filter(|_| self.parsing) else {
            return;
        };
        let (revision, text) = self.snapshot(cx);
        let source = self.source.clone();
        self.analysis = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(PAUSE).await;
            let parsed = analyzer.clone();
            let found = cx.background_executor().spawn(async move {
                if text.len() > LIMIT {
                    return (text, Vec::new());
                }
                let script = text.to_string();
                let mut document = parsed.lock().unwrap_or_else(|p| p.into_inner());
                document.update(&script);
                let found: Vec<Diagnostic> = document.diagnostics().collect();
                (text, found)
            });
            let (text, mut found) = found.await;
            // the editor may be closed by now
            let marked = this.update(cx, |this, cx| {
                this.mark_errors(revision, &text, found.clone(), cx)
            });
            let Some(source) = source.filter(|_| marked.is_ok() && text.len() <= LIMIT) else {
                return;
            };
            // Names are checked afterwards: syntax errors do not wait for the metadata.
            let executor = cx.background_executor().clone();
            let names = language::unknown_names(analyzer, source, executor.clone());
            let Some(names) = executor.spawn(names).await else {
                return;
            };
            if !names.is_empty() {
                found.extend(names);
                let _ = this.update(cx, |this, cx| this.mark_errors(revision, &text, found, cx));
            }
        });
    }

    fn mark_errors(
        &mut self,
        revision: u64,
        text: &Rope,
        found: Vec<Diagnostic>,
        cx: &mut Context<Self>,
    ) {
        if revision != self.revision {
            return;
        }
        let position = |offset| text.offset_to_position(text.offset_utf16_to_offset(offset));
        self.state.update(cx, |state, cx| {
            if let Some(set) = state.diagnostics_mut() {
                set.reset(text);
                set.extend(found.iter().map(|d| {
                    Mark::new(
                        position(d.offset)..position(d.offset + d.length.max(1)),
                        d.message.clone(),
                    )
                    .with_severity(DiagnosticSeverity::Error)
                }));
            }
            cx.notify();
        });
        self.diagnostics = found;
        cx.notify();
    }

    /// Formats the selection, or without one the whole script, as one step of undo.
    pub fn format(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(dialect) = self.dialect else {
            return;
        };
        let state = self.state.read(cx);
        let text = state.text();
        let selected = state.selected_range();
        let selection = (!selected.is_empty()).then(|| {
            text.offset_to_offset_utf16(selected.start)..text.offset_to_offset_utf16(selected.end)
        });
        let cursor = text.offset_to_offset_utf16(state.cursor());
        let script = text.to_string();
        let formatting = (self.formatting)(cx);
        if let Some(external) = formatting.external {
            let revision = self.revision;
            let answer = cx.background_spawn(async move {
                format::format_external(&external, &script, selection, cursor)
            });
            self.formatter = cx.spawn_in(window, async move |this, cx| {
                let answer = answer.await;
                let _ = this.update_in(cx, |this, window, cx| {
                    // The answer is for the text which was sent
                    if this.revision == revision {
                        this.formatted(answer, window, cx);
                    }
                });
            });
            return;
        }
        let options = format::Options {
            compact: formatting.compact,
            delimiter_on_blank_lines: formatting.delimiter_on_blank_lines,
            ..format::Options::new(dialect)
        };
        let answer = format::format(dialect, &script, selection, cursor, &options);
        self.formatted(answer, window, cx);
    }

    fn formatted(
        &mut self,
        answer: Result<format::Formatted, Diagnostic>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match answer {
            Ok(formatted) => self.apply(&formatted.edits, formatted.cursor, window, cx),
            Err(refused) => cx.emit(SqlEditorEvent::FormatRefused(refused)),
        }
    }

    pub fn set_word_proposals(&mut self, word_proposals: fn(&App) -> bool) {
        self.word_proposals = word_proposals;
    }

    pub fn set_formatting(&mut self, formatting: fn(&App) -> Formatting) {
        self.formatting = formatting;
    }

    fn apply(
        &mut self,
        edits: &[Edit],
        cursor: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if edits.is_empty() {
            return;
        }
        self.state.update(cx, |state, cx| {
            state.begin_undo_group();
            // from the end, so that the offsets of the earlier edits stay
            for edit in edits.iter().rev() {
                let text = state.text();
                let range =
                    text.offset_utf16_to_offset(edit.start)..text.offset_utf16_to_offset(edit.end);
                state.set_selected_range(range, cx);
                state.replace(edit.text.clone(), window, cx);
            }
            state.end_undo_group();
            let at = state.text().offset_utf16_to_offset(cursor);
            state.set_selected_range(at..at, cx);
        });
    }

    fn change(&mut self, change: Change, window: &mut Window, cx: &mut Context<Self>) {
        self.state.update(cx, |state, cx| {
            state.begin_undo_group();
            state.set_selected_range(change.range, cx);
            state.replace(change.text, window, cx);
            state.end_undo_group();
            state.set_selected_range(change.select, cx);
        });
    }

    /// Applies what `edit` makes of the text and the selection.
    fn edit(
        &mut self,
        edit: impl FnOnce(&str, std::ops::Range<usize>) -> Option<Change>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let state = self.state.read(cx);
        let change = edit(&state.value(), state.selected_range());
        if let Some(change) = change {
            self.change(change, window, cx);
        }
    }

    pub fn toggle_line_comment(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let edit = |t: &str, s| Some(text::toggle_line_comment(t, s));
        self.edit(edit, window, cx);
    }

    pub fn toggle_block_comment(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let edit = |t: &str, s| Some(text::toggle_block_comment(t, s));
        self.edit(edit, window, cx);
    }

    pub fn trim(&mut self, how: Trim, window: &mut Window, cx: &mut Context<Self>) {
        self.edit(|t, s| Some(text::trim(t, s, how)), window, cx);
    }

    pub fn change_case(&mut self, upper: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.edit(|t, s| text::change_case(t, s, upper), window, cx);
    }

    /// The selected values as a delimited list. `false` without a selection.
    pub fn morph(&mut self, options: &Morph, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let state = self.state.read(cx);
        let range = state.selected_range();
        if range.is_empty() {
            return false;
        }
        let made = text::morph(&state.value()[range.clone()], options);
        let select = range.start..range.start + made.len();
        let change = Change {
            range,
            text: made,
            select,
        };
        self.change(change, window, cx);
        true
    }

    /// Goes past the pair of the bracket at the cursor, or with `select` selects both and what
    /// is between.
    pub fn matching_bracket(&mut self, select: bool, cx: &mut Context<Self>) {
        let state = self.state.read(cx);
        let Some((here, pair)) = text::matching_bracket(&state.value(), state.cursor()) else {
            return;
        };
        let range = match select {
            true => here.min(pair)..here.max(pair) + 1,
            false => pair + 1..pair + 1,
        };
        self.state
            .update(cx, |state, cx| state.set_selected_range(range, cx));
    }

    pub fn toggle_word_wrap(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.wrap = !self.wrap;
        let wrap = self.wrap;
        self.state
            .update(cx, |state, cx| state.set_soft_wrap(wrap, window, cx));
    }

    pub fn word_wrap(&self) -> bool {
        self.wrap
    }

    pub fn toggle_folding(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.folding = !self.folding;
        let folding = self.folding && self.state.read(cx).text().len() <= LARGE;
        self.state
            .update(cx, |state, cx| state.set_folding(folding, window, cx));
    }

    pub fn folding(&self) -> bool {
        self.folding
    }

    pub fn fold_all(&mut self, fold: bool, cx: &mut Context<Self>) {
        self.state.update(cx, |state, cx| match fold {
            true => state.fold_all(cx),
            false => state.unfold_all(cx),
        });
    }

    /// Turns highlighting and the search for errors off and on.
    pub fn toggle_parsing(&mut self, cx: &mut Context<Self>) {
        self.parsing = !self.parsing;
        let plain = !self.parsing || self.state.read(cx).text().len() > LARGE;
        self.state.update(cx, |state, cx| {
            state.set_highlighter(if plain { "text" } else { "sql" }, cx)
        });
        if self.parsing {
            self.analyze(cx);
        } else {
            self.analysis = Task::ready(());
            let text = self.state.read(cx).text().clone();
            self.mark_errors(self.revision, &text, Vec::new(), cx);
        }
        cx.notify();
    }

    pub fn parsing(&self) -> bool {
        self.parsing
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
        if !self.diagnostics.is_empty() {
            status.push_str(&format!(
                "   {}: {}",
                tr("editor.errors"),
                self.diagnostics.len()
            ));
        }
        if let Some(signature) = &self.signature {
            status.push_str("   ");
            status.push_str(signature);
        }
        // a host which keeps the file shows this itself
        if self.dirty && self.document.is_some() {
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
            .on_action(cx.listener(|this, _: &OpenObject, _, cx| this.open_object(cx)))
            .on_action(cx.listener(|this, _: &Format, window, cx| this.format(window, cx)))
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
