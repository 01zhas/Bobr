//! A script which is edited: only statements whose text changed are analyzed again.

use std::collections::HashMap;
use std::sync::Arc;

use super::{Analysis, Context, Diagnostic, Grammar, analyze, parse};
use crate::ast::Statement;
use crate::{Dialect, Kind, Options, Script, Splitter};

/// A statement of a document. `offset` and `length` are UTF-16 code units of the document,
/// offsets inside `analysis` are relative to `offset`.
#[derive(Debug, PartialEq)]
pub struct Analyzed {
    pub offset: usize,
    pub length: usize,
    /// See [`crate::Element::complete`].
    pub complete: bool,
    /// The statement with its parameters replaced by names of the same length.
    text: String,
    /// The names which took the place of the parameters.
    pub(crate) parameters: Vec<String>,
    pub analysis: Arc<Analysis>,
}

/// The statements of a script and their analyses.
///
/// An analysis depends on the text of its statement only, so an edit invalidates exactly the
/// statements whose text it changes. The boundaries are found again on every update.
pub struct Document {
    splitter: Splitter,
    grammar: Grammar,
    statements: Vec<Analyzed>,
    reanalyzed: usize,
}

impl Analyzed {
    /// The analyzed text, offsets of `analysis` are its UTF-16 code units.
    pub(crate) fn text(&self) -> &str {
        &self.text
    }
}

impl Document {
    pub(crate) fn grammar(&self) -> Grammar {
        self.grammar
    }

    pub fn new(dialect: Dialect, options: Options) -> Self {
        Document {
            splitter: Splitter::new(dialect, options),
            grammar: dialect.into(),
            statements: Vec::new(),
            reanalyzed: 0,
        }
    }

    /// Takes the new text of the document. Client commands and batch delimiters are left out.
    pub fn update(&mut self, text: &str) {
        let known: HashMap<String, Arc<Analysis>> = self
            .statements
            .drain(..)
            .map(|statement| (statement.text, statement.analysis))
            .collect();
        let script = Script::new(text);
        let mut reanalyzed = 0;
        for element in self.splitter.statements(&script) {
            let Kind::Query { parameters, .. } = &element.kind else {
                continue;
            };
            // The text sent to the database starts at the element and leaves out the delimiter.
            let mut units: Vec<u16> = element.text.encode_utf16().collect();
            let mut names = Vec::new();
            for parameter in parameters {
                let range = parameter.offset..parameter.offset + parameter.length;
                if let Some(name) = units.get_mut(range) {
                    // `:name` and `${name}` are client syntax which the parser does not know.
                    name.fill(u16::from(b'_'));
                    name[0] = u16::from(b'p');
                    names.push(String::from_utf16_lossy(name));
                }
            }
            let text = String::from_utf16_lossy(&units);
            let analysis = known.get(&text).cloned().unwrap_or_else(|| {
                reanalyzed += 1;
                Arc::new(analyze(self.grammar, &text))
            });
            self.statements.push(Analyzed {
                offset: element.offset,
                length: element.length,
                complete: element.complete,
                text,
                parameters: names,
                analysis,
            });
        }
        self.reanalyzed = reanalyzed;
    }

    pub fn statements(&self) -> &[Analyzed] {
        &self.statements
    }

    /// How many statements the last update had to analyze.
    pub fn reanalyzed(&self) -> usize {
        self.reanalyzed
    }

    /// The strict tree of one of [`Document::statements`], with parameters as plain names.
    pub fn parse(&self, statement: &Analyzed) -> Result<Option<Vec<Statement>>, Diagnostic> {
        parse(self.grammar, &statement.text)
    }

    /// The diagnostics of all statements, in offsets of the document.
    pub fn diagnostics(&self) -> impl Iterator<Item = Diagnostic> {
        self.statements.iter().filter_map(|statement| {
            let diagnostic = statement.analysis.diagnostic.as_ref()?;
            Some(Diagnostic {
                offset: statement.offset + diagnostic.offset,
                ..diagnostic.clone()
            })
        })
    }

    /// The surroundings of a cursor; `None` before the first statement.
    pub fn context(&self, cursor: usize) -> Option<Context<'_>> {
        let after = self.statements.partition_point(|s| s.offset <= cursor);
        let statement = &self.statements[after.checked_sub(1)?];
        Some(statement.analysis.context(cursor - statement.offset))
    }
}
