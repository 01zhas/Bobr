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

//! Proposals, errors and formatting of `bobr-sql` in the editor. The list is that of the
//! component. There is no grey hint in the line: the component shows it only while its list is
//! closed, and here the list is open whenever there is something to propose.

use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use bobr_catalog::{Catalog, Load};
use bobr_sql::analysis::{Diagnostic, Document};
use bobr_sql::completion::{self, Completion, List, Proposal, ProposalKind, Session};
use bobr_sql::semantics::Check;
use bobr_sql::{Dialect, Options};
use gpui_kit::AppContext as _;
use gpui_kit::component::input::{CompletionProvider, Rope, RopeExt as _};
use gpui_kit::{App, BackgroundExecutor, Task, WeakEntity, Window};
use lsp_types::{
    CompletionContext, CompletionItem, CompletionItemKind, CompletionResponse, CompletionTextEdit,
    CompletionTriggerKind, Documentation, TextEdit,
};

use super::view::SqlEditor;

/// Above this size there are no proposals and errors: they read the whole script.
pub const LIMIT: usize = 4 << 20;
/// How long a list waits for metadata before it is shown with what is there.
const WAIT: Duration = Duration::from_millis(1500);
const POLL: Duration = Duration::from_millis(20);

/// Runs one load of metadata. It is called off the window thread and may block.
pub type Loader = Arc<dyn Fn(Load) + Send + Sync>;

/// What the script is written for.
pub struct Language {
    pub dialect: Dialect,
    /// `None` without a connection: no proposals, errors and formatting stay.
    pub connection: Option<Source>,
}

#[derive(Clone)]
pub struct Source {
    pub session: Session,
    pub catalog: Catalog,
    pub load: Loader,
}

/// The analysis which proposals and errors share, so that unchanged statements are read once.
pub(super) type Analyzer = Arc<Mutex<Document>>;

pub(super) fn analyzer(dialect: Dialect) -> Analyzer {
    Arc::new(Mutex::new(Document::new(dialect, Options::default())))
}

/// The unknown tables and columns of the script. It reads the metadata it needs, so it runs off
/// the window thread; `None` when the loads take longer than a minute.
pub(super) async fn unknown_names(
    analyzer: Analyzer,
    source: Source,
    executor: BackgroundExecutor,
) -> Option<Vec<Diagnostic>> {
    let mut check = Check::new(source.session, &source.catalog);
    let mut waited = Duration::ZERO;
    loop {
        let (found, loads) = {
            let document = analyzer.lock().unwrap_or_else(PoisonError::into_inner);
            check.run(&document)
        };
        if loads.is_empty() && !check.waiting() {
            return Some(found);
        }
        for wanted in loads {
            let load = source.load.clone();
            executor.spawn(async move { load(wanted) }).detach();
        }
        // The check reads the whole script, so it runs again only once everything answered.
        while check.waiting() {
            if waited >= Duration::from_secs(60) {
                return None;
            }
            executor.timer(POLL).await;
            waited += POLL;
        }
    }
}

pub(super) struct Provider {
    pub dialect: Dialect,
    pub analyzer: Analyzer,
    pub source: Source,
    /// Counts the changes of the language: a late answer for an earlier one is dropped.
    pub epoch: Arc<AtomicU64>,
    pub editor: WeakEntity<SqlEditor>,
}

/// The typed part of the word at the cursor in bytes, and the proposals.
struct Answer {
    start: usize,
    list: List,
}

impl Provider {
    fn ask(&self, text: &Rope, offset: usize, cx: &mut App) -> Task<Option<Answer>> {
        if text.len() > LIMIT {
            return Task::ready(None);
        }
        let text = text.clone();
        let (dialect, analyzer) = (self.dialect, self.analyzer.clone());
        let session = self.source.session.clone();
        let (catalog, load) = (self.source.catalog.clone(), self.source.load.clone());
        let (epoch, now) = (self.epoch.clone(), self.epoch.load(Ordering::Relaxed));
        let executor = cx.background_executor().clone();
        cx.background_executor().spawn(async move {
            let cursor = text.offset_to_offset_utf16(offset);
            let mut completion = {
                let script = text.to_string();
                let mut document = analyzer.lock().unwrap_or_else(PoisonError::into_inner);
                document.update(&script);
                Completion::new(&document, dialect, &script, cursor, 0, session, &catalog)?
            };
            let mut waited = Duration::ZERO;
            loop {
                let (list, loads) = completion.list();
                for wanted in loads {
                    let load = load.clone();
                    executor.spawn(async move { load(wanted) }).detach();
                }
                if epoch.load(Ordering::Relaxed) != now {
                    return None;
                }
                if list.complete || waited >= WAIT {
                    let start = text.offset_utf16_to_offset(list.replace.start);
                    return Some(Answer { start, list });
                }
                executor.timer(POLL).await;
                waited += POLL;
            }
        })
    }
}

fn kind(kind: ProposalKind) -> (CompletionItemKind, &'static str) {
    match kind {
        ProposalKind::Column => (CompletionItemKind::FIELD, "column"),
        ProposalKind::Table => (CompletionItemKind::CLASS, "table"),
        ProposalKind::View => (CompletionItemKind::INTERFACE, "view"),
        ProposalKind::Schema => (CompletionItemKind::MODULE, "schema"),
        ProposalKind::Alias => (CompletionItemKind::VARIABLE, "alias"),
        ProposalKind::Cte => (CompletionItemKind::STRUCT, "cte"),
        ProposalKind::Procedure => (CompletionItemKind::METHOD, "procedure"),
        ProposalKind::Function => (CompletionItemKind::FUNCTION, "function"),
        ProposalKind::Keyword => (CompletionItemKind::KEYWORD, "keyword"),
    }
}

fn item(proposal: &Proposal, range: lsp_types::Range) -> CompletionItem {
    let (item_kind, word) = kind(proposal.kind);
    let detail = match &proposal.data_type {
        Some(data_type) => format!("{data_type} · {word}"),
        None => word.to_owned(),
    };
    CompletionItem {
        label: proposal.text.clone(),
        kind: Some(item_kind),
        detail: Some(detail),
        documentation: proposal
            .documentation
            .as_deref()
            .map(|text| Documentation::String(text.to_owned())),
        text_edit: Some(CompletionTextEdit::Edit(TextEdit {
            range,
            new_text: proposal.text.clone(),
        })),
        ..Default::default()
    }
}

fn word_item(word: String, range: lsp_types::Range) -> CompletionItem {
    CompletionItem {
        label: word.clone(),
        kind: Some(CompletionItemKind::TEXT),
        text_edit: Some(CompletionTextEdit::Edit(TextEdit {
            range,
            new_text: word,
        })),
        ..Default::default()
    }
}

/// `name(a, [b], c)` with the argument at the cursor in brackets.
fn signature(list: &List) -> Option<String> {
    let signature = list.signature.as_ref()?;
    let parameters: Vec<String> = signature
        .parameters
        .iter()
        .enumerate()
        .map(|(at, p)| {
            if at == signature.active {
                format!("[{p}]")
            } else {
                p.clone()
            }
        })
        .collect();
    Some(format!("{}({})", signature.name, parameters.join(", ")))
}

impl CompletionProvider for Provider {
    fn completions(
        &self,
        text: &Rope,
        offset: usize,
        context: CompletionContext,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<anyhow::Result<CompletionResponse>> {
        // A list opens by itself only inside a word and after a dot, so that Enter after a
        // space still breaks the line. An empty answer closes the open list.
        let asked = context.trigger_kind == CompletionTriggerKind::INVOKED;
        let answer = if asked || follows_name(text, offset) {
            self.ask(text, offset, cx)
        } else {
            Task::ready(None)
        };
        let (text, editor) = (text.clone(), self.editor.clone());
        let wanted = editor
            .upgrade()
            .is_some_and(|editor| (editor.read(cx).word_proposals)(cx));
        let words = (wanted && (asked || follows_name(&text, offset))).then(|| {
            let script = text.to_string();
            cx.background_spawn(async move { completion::words(&script, offset) })
        });
        cx.spawn(async move |cx| {
            let Some(answer) = answer.await else {
                return Ok(CompletionResponse::Array(Vec::new()));
            };
            let range = lsp_types::Range {
                start: text.offset_to_position(answer.start),
                end: text.offset_to_position(offset),
            };
            let mut items: Vec<CompletionItem> = answer
                .list
                .proposals
                .iter()
                .map(|proposal| item(proposal, range))
                .collect();
            if let Some(words) = words {
                // after the names of the database, without what these already offer
                let from = text.slice(answer.start..offset).to_string();
                for word in words.await {
                    if word.starts_with(&from) && !items.iter().any(|i| i.label == word) {
                        items.push(word_item(word, range));
                    }
                }
            }
            let shown = signature(&answer.list);
            // the editor may be closed by now
            let _ = editor.update(cx, |editor, cx| editor.show_signature(shown, cx));
            Ok(CompletionResponse::Array(items))
        })
    }

    fn is_completion_trigger(&self, _: usize, new_text: &str, _: &mut App) -> bool {
        !new_text.is_empty()
    }
}

fn is_name(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn follows_name(text: &Rope, offset: usize) -> bool {
    text.chars_at(offset)
        .reversed()
        .next()
        .is_some_and(|c| is_name(c) || c == '.')
}

/// The parts of the name at `offset`, such as `schema.table.column`, up to the one at the offset.
/// Each is as written, quotes included, so that the database reads it as it would in a statement.
pub(super) fn name_at(text: &Rope, offset: usize) -> Vec<String> {
    let row = text.offset_to_point(offset).row;
    let start = text.line_start_offset(row);
    let line = text.slice(start..text.line_end_offset(row)).to_string();
    names_at(&line, offset - start)
}

fn names_at(line: &str, offset: usize) -> Vec<String> {
    let mut chars = line.char_indices().peekable();
    let mut parts: Vec<String> = Vec::new();
    let mut found = Vec::new();
    // whether the last thing read was a dot after a part, so that the next one goes on the name
    let mut dotted = false;
    while let Some((from, c)) = chars.next() {
        let mut to = from + c.len_utf8();
        if c == '.' && !parts.is_empty() && !dotted {
            dotted = true;
            continue;
        }
        if c == '"' {
            let mut closed = false;
            while let Some((at, c)) = chars.next() {
                to = at + c.len_utf8();
                // a doubled quote stands for one inside the name
                if c == '"' && chars.next_if(|(_, c)| *c == '"').is_none() {
                    closed = true;
                    break;
                }
            }
            if !closed {
                break;
            }
        } else if is_name(c) && !c.is_numeric() {
            while let Some((at, c)) = chars.next_if(|(_, c)| is_name(*c) || *c == '$') {
                to = at + c.len_utf8();
            }
        } else {
            (parts, dotted) = (Vec::new(), false);
            continue;
        }
        if !dotted {
            parts.clear();
        }
        parts.push(line[from..to].to_owned());
        dotted = false;
        if found.is_empty() && (from..=to).contains(&offset) {
            found.clone_from(&parts);
        }
    }
    found
}

pub(super) fn provider(provider: Provider) -> Rc<dyn CompletionProvider> {
    Rc::new(provider)
}

#[cfg(test)]
mod name_tests {
    use super::names_at;

    #[test]
    fn a_name_is_read_with_its_quotes() {
        let line = "select o.id from \"My schema\".\"a.\"\"b\" o, s.t where x = 1";
        let at = |word: &str| names_at(line, line.find(word).expect("in the line"));
        assert_eq!(at("id"), ["o", "id"]);
        assert_eq!(at("o.id"), ["o"]);
        assert_eq!(at("schema"), ["\"My schema\""]);
        assert_eq!(at("b\" o"), ["\"My schema\"", "\"a.\"\"b\""]);
        assert_eq!(at("t where"), ["s", "t"]);
        assert!(at("= 1").is_empty() && at("1").is_empty());
    }
}
