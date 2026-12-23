//! The text side of completion: the statement around the cursor, the word being typed and the
//! names a query returns.

use std::sync::Arc;

use sqlparser::keywords::Keyword;
use sqlparser::tokenizer::Token;

use crate::analysis::{Analysis, Document, Grammar, Lexeme, tokenize};

/// An identifier of the text, without its quotes.
#[derive(Clone, Debug)]
pub(super) struct Name {
    pub value: String,
    pub quoted: bool,
}

impl Name {
    /// A name the analysis returned, quoted when the statement writes it in quotes.
    pub(super) fn as_written(value: &str, statement: &str) -> Self {
        let quoted = [('"', '"'), ('`', '`'), ('[', ']')]
            .iter()
            .any(|(open, close)| statement.contains(&format!("{open}{value}{close}")));
        Name {
            value: value.to_owned(),
            quoted,
        }
    }
}

/// What stands before the cursor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Position {
    /// A table after `FROM` or `JOIN`, which gets an alias.
    Source,
    /// A table after `INTO` or `UPDATE`.
    Target,
    Expression,
}

#[derive(Debug)]
pub(super) struct Head {
    /// The typed part of the word, without its opening quote.
    pub partial: String,
    pub quote: Option<char>,
    /// The UTF-16 length of the typed part with its quote.
    pub length: usize,
    /// `a.b.` before the word.
    pub qualifier: Vec<Name>,
    pub position: Position,
    /// The tokens of the statement before the word and its qualifier.
    pub tokens: Vec<Token>,
}

pub(super) struct Statement {
    pub text: String,
    pub analysis: Option<Arc<Analysis>>,
    pub cursor: usize,
    /// The statement up to the cursor.
    pub before: String,
}

pub(super) fn around(document: &Document, text: &str, cursor: usize) -> Statement {
    let units: Vec<u16> = text.encode_utf16().collect();
    let cursor = cursor.min(units.len());
    let statements = document.statements();
    let after = statements.partition_point(|s| s.offset <= cursor);
    let found = after.checked_sub(1).map(|i| &statements[i]).filter(|s| {
        // The statement ends at its delimiter or at a blank line.
        let end = s.offset + s.text().encode_utf16().count();
        cursor <= end || {
            let gap = String::from_utf16_lossy(&units[end..cursor]);
            !gap.contains(';') && gap.matches('\n').count() < 2
        }
    });
    let Some(statement) = found else {
        return Statement {
            text: String::new(),
            analysis: None,
            cursor: 0,
            before: String::new(),
        };
    };
    let relative = cursor - statement.offset;
    let mut before: Vec<u16> = statement.text().encode_utf16().take(relative).collect();
    before.extend_from_slice(&units[statement.offset + before.len()..cursor]);
    Statement {
        text: statement.text().to_owned(),
        analysis: Some(statement.analysis.clone()),
        cursor: relative,
        before: String::from_utf16_lossy(&before),
    }
}

fn word(lexeme: Option<&Lexeme>) -> Option<(Name, Keyword)> {
    match &lexeme?.token {
        Token::Word(word) => Some((
            Name {
                value: word.value.clone(),
                quoted: word.quote_style.is_some(),
            },
            word.keyword,
        )),
        _ => None,
    }
}

/// The word being typed at the end of `before`; `None` inside a string or a comment.
pub(super) fn head(grammar: Grammar, before: &str) -> Option<Head> {
    let units: Vec<u16> = before.encode_utf16().collect();
    let length = units.len();
    let (mut lexemes, unclosed) = tokenize(grammar, before);
    let mut head = Head {
        partial: String::new(),
        quote: None,
        length: 0,
        qualifier: Vec::new(),
        position: Position::Expression,
        tokens: Vec::new(),
    };
    if let Some(unclosed) = unclosed {
        let rest = String::from_utf16_lossy(&units[unclosed.offset..]);
        let quote = rest
            .chars()
            .next()
            .filter(|&c| c == '`' || c == '[' || c == '"' && grammar != Grammar::MySql)?;
        head.quote = Some(quote);
        head.partial = rest[1..].to_owned();
        head.length = length - unclosed.offset;
    } else {
        let end = lexemes.last().map_or(0, |l| l.end);
        let gap = String::from_utf16_lossy(&units[end..]);
        let line = gap.rsplit('\n').next().unwrap_or_default();
        if line.contains("--") || grammar == Grammar::MySql && line.contains('#') {
            return None;
        }
        if gap.is_empty() {
            match lexemes.last().map(|l| (&l.token, l.start)) {
                Some((Token::Word(word), start)) => {
                    head.partial = word.value.clone();
                    head.quote = word.quote_style;
                    head.length = length - start;
                    lexemes.pop();
                }
                Some((Token::SingleQuotedString(_) | Token::Number(..), _)) => return None,
                _ => {}
            }
        }
    }
    let mut at = lexemes.len();
    while at >= 2
        && lexemes[at - 1].token == Token::Period
        && let Some((name, _)) = word(lexemes.get(at - 2))
    {
        head.qualifier.insert(0, name);
        at -= 2;
    }
    head.position = position(&lexemes[..at]);
    head.tokens = lexemes[..at].iter().map(|l| l.token.clone()).collect();
    Some(head)
}

/// Whether a table name is expected after these tokens.
fn position(lexemes: &[Lexeme]) -> Position {
    let keyword = |l: &Lexeme| match &l.token {
        Token::Word(word) => word.keyword,
        _ => Keyword::NoKeyword,
    };
    let of = |key| match key {
        Keyword::FROM | Keyword::JOIN => Some(Position::Source),
        Keyword::INTO | Keyword::UPDATE => Some(Position::Target),
        _ => None,
    };
    let Some(last) = lexemes.last() else {
        return Position::Expression;
    };
    if let Some(position) = of(keyword(last)) {
        return position;
    }
    if last.token != Token::Comma {
        return Position::Expression;
    }
    // A comma continues the list of `FROM` when no other clause started since.
    let mut depth = 0usize;
    for lexeme in lexemes.iter().rev().skip(1) {
        match lexeme.token {
            Token::RParen => depth += 1,
            Token::LParen if depth == 0 => break,
            Token::LParen => depth -= 1,
            _ if depth > 0 => {}
            _ => match keyword(lexeme) {
                Keyword::FROM => return Position::Source,
                Keyword::SELECT
                | Keyword::WHERE
                | Keyword::ON
                | Keyword::SET
                | Keyword::BY
                | Keyword::VALUES
                | Keyword::INTO => break,
                _ => {}
            },
        }
    }
    Position::Expression
}

/// One item of a select list.
pub(super) enum Item {
    Named(String),
    /// `*`, or `t.*` with its qualifier.
    All(Option<Vec<Name>>),
}

/// The names the first select list of `sql` gives its columns. An expression without a name gives
/// none.
pub(super) fn projection(grammar: Grammar, sql: &str) -> Vec<Item> {
    let (lexemes, _) = tokenize(grammar, sql);
    let mut depth = 0usize;
    let mut items = Vec::new();
    let mut item: Vec<&Lexeme> = Vec::new();
    let mut inside = false;
    for lexeme in &lexemes {
        let key = match &lexeme.token {
            Token::Word(word) => word.keyword,
            _ => Keyword::NoKeyword,
        };
        match lexeme.token {
            _ if !inside => inside = depth == 0 && key == Keyword::SELECT,
            Token::Comma if depth == 0 => {
                items.extend(name_of(&item));
                item.clear();
                continue;
            }
            _ if depth == 0 && key == Keyword::FROM => break,
            _ if item.is_empty() && matches!(key, Keyword::DISTINCT | Keyword::ALL) => {}
            _ => item.push(lexeme),
        }
        match lexeme.token {
            Token::LParen => depth += 1,
            Token::RParen => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    items.extend(name_of(&item));
    items
}

fn name_of(item: &[&Lexeme]) -> Option<Item> {
    let (last, before) = item.split_last()?;
    match &last.token {
        Token::Mul => {
            let qualifier: Vec<Name> = before
                .iter()
                .filter_map(|l| word(Some(*l)).map(|(name, _)| name))
                .collect();
            // Anything else before `*` is a multiplication.
            let all = before.is_empty() || before.last()?.token == Token::Period;
            all.then(|| Item::All((!qualifier.is_empty()).then_some(qualifier)))
        }
        // The alias, or the column of `a.b`. A literal or a call gives no name.
        Token::Word(word) if word.quote_style.is_some() || word.keyword != Keyword::END => {
            Some(Item::Named(word.value.clone()))
        }
        _ => None,
    }
}
