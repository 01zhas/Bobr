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

//! The other ways of DBeaver to run or pick a statement of the script.

use std::ops::Range;

use gpui_kit::{Context, Entity, Window};

use super::super::super::commands::*;
use super::{Into, MainWindow, Request};
use crate::i18n::tr;
use crate::layout::panels::EditorPanel;
use bobr_sql::script::Target;
use bobr_sql::{Dialect, Kind, Options, Script, Splitter};

/// The statements of the script, each with its place in bytes.
fn statements(text: &str, dialect: Dialect) -> Vec<(Range<usize>, String)> {
    let script = Script::new(text);
    let splitter = Splitter::new(dialect, Options::default());
    splitter
        .statements(&script)
        .filter(|element| matches!(element.kind, Kind::Query { .. }))
        .map(|element| {
            let start = script.byte_offset(element.offset);
            let end = script.byte_offset(element.offset + element.length);
            (start..end, element.text)
        })
        .collect()
}

/// The statement after the one at `cursor`, or the one before it.
fn neighbour(found: &[(Range<usize>, String)], cursor: usize, next: bool) -> Option<Range<usize>> {
    // the one which holds the cursor, else the last which ends before it
    let current = found.iter().rposition(|(range, _)| range.start <= cursor);
    let other = match (next, current) {
        (true, Some(at)) => at + 1,
        (true, None) => 0,
        (false, at) => at?.checked_sub(1)?,
    };
    found.get(other).map(|(range, _)| range.clone())
}

impl MainWindow {
    fn script_of_editor(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<(Entity<EditorPanel>, String, Range<usize>, Dialect)> {
        let editor = Self::active_editor(cx)?;
        let dialect = self
            .open_for(Some(&editor), cx)
            .and_then(|active| active.driver.dialect)
            .unwrap_or(Dialect::PostgreSql);
        let state = editor.read(cx).state.read(cx);
        let (text, selected) = (state.value().to_string(), state.selected_range());
        Some((editor, text, selected, dialect))
    }

    pub(in super::super) fn go_to_query(
        &mut self,
        next: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((editor, text, selected, dialect)) = self.script_of_editor(cx) else {
            return;
        };
        let found = statements(&text, dialect);
        if let Some(range) = neighbour(&found, selected.start, next) {
            editor.read(cx).state.clone().update(cx, |state, cx| {
                state.set_selected_range(range, cx);
                state.focus(window, cx);
            });
        }
    }

    pub(in super::super) fn execute_from_position(
        &mut self,
        _: &ExecuteFromPosition,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((editor, text, selected, dialect)) = self.script_of_editor(cx) else {
            return;
        };
        let found = statements(&text, dialect);
        // the statement at the cursor and all after it
        let from = found.iter().find(|(range, _)| range.end > selected.start);
        let Some(from) = from.map(|(range, _)| range.start) else {
            return;
        };
        let units = |to: usize| text[..to].encode_utf16().count();
        let target = Target::Selection(units(from)..units(text.len()));
        self.send_text(editor, text, target, true, false, window, cx);
    }

    /// `SELECT` and the selected expression, as `SQLQueryTransformerExpression` does.
    pub(in super::super) fn evaluate_expression(
        &mut self,
        _: &EvaluateExpression,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((editor, text, selected, _)) = self.script_of_editor(cx) else {
            return;
        };
        let expression = match selected.is_empty() {
            true => self.statement(cx),
            false => Some(text[selected].to_owned()),
        };
        let Some(expression) = expression else {
            self.report(tr("console.no_selection"), window, cx);
            return;
        };
        let text = format!("SELECT {expression}");
        let target = Target::Selection(0..text.encode_utf16().count());
        self.send_text(editor, text, target, false, false, window, cx);
    }

    pub(in super::super) fn select_all_rows(
        &mut self,
        _: &SelectAllRows,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(statement) = self.statement(cx) else {
            self.report(tr("console.one_statement"), window, cx);
            return;
        };
        let Some(editor) = Self::active_editor(cx) else {
            return;
        };
        let target = Target::Selection(0..statement.encode_utf16().count());
        self.send_text(editor, statement, target, false, true, window, cx);
    }

    #[allow(clippy::too_many_arguments)]
    fn send_text(
        &mut self,
        editor: Entity<EditorPanel>,
        text: String,
        target: Target,
        jump: bool,
        all: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let request = Request {
            text,
            target,
            into: Into::Replace,
            tab: editor.downgrade(),
            jump,
            on: None,
            confirmed: false,
            all,
        };
        self.send(request, false, window, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queries_are_walked_both_ways() {
        let text = "select 1;\n\nselect 'ы';\nselect 3";
        let found = statements(text, Dialect::PostgreSql);
        assert_eq!(found.len(), 3);
        let second = neighbour(&found, 0, true).unwrap();
        assert!(text[second.clone()].starts_with("select 'ы'"));
        assert_eq!(
            neighbour(&found, second.start, false),
            Some(found[0].0.clone())
        );
        assert_eq!(neighbour(&found, 0, false), None);
        assert_eq!(neighbour(&found, text.len(), true), None);
    }
}
