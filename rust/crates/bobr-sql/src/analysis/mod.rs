//! Syntax tree, diagnostics and cursor context of one statement, without a database.
//!
//! There are two paths. The strict one is `sqlparser`: [`parse`] gives a tree for transformations
//! or the diagnostic with which it refuses the text. The tolerant one reads tokens only, so the editor still
//! knows the clause, tables and CTEs around the cursor while the statement is unfinished.

mod document;
mod scopes;

use sqlparser::ast::Statement;
use sqlparser::dialect::{
    Dialect as SqlDialect, GenericDialect, MsSqlDialect, MySqlDialect, OracleDialect,
    PostgreSqlDialect, SQLiteDialect,
};
use sqlparser::keywords::Keyword;
use sqlparser::parser::Parser;
use sqlparser::tokenizer::{Location, Token, TokenWithSpan, Tokenizer};

pub use document::{Analyzed, Document};
pub use scopes::{Clause, Context, Cte, TableRef};

/// The grammar a statement is read with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Grammar {
    Generic,
    Sqlite,
    PostgreSql,
    MySql,
    SqlServer,
    Oracle,
    /// Read as MySQL. StarRocks table clauses such as `DISTRIBUTED BY` are reported as errors.
    StarRocks,
}

impl Grammar {
    fn dialect(self) -> &'static dyn SqlDialect {
        match self {
            Grammar::Generic => &GenericDialect {},
            Grammar::Sqlite => &SQLiteDialect {},
            Grammar::PostgreSql => &PostgreSqlDialect {},
            Grammar::MySql | Grammar::StarRocks => &MySqlDialect {},
            Grammar::SqlServer => &MsSqlDialect {},
            Grammar::Oracle => &OracleDialect {},
        }
    }
}

impl From<crate::Dialect> for Grammar {
    fn from(dialect: crate::Dialect) -> Self {
        match dialect {
            crate::Dialect::Basic => Grammar::Generic,
            crate::Dialect::Sqlite => Grammar::Sqlite,
            crate::Dialect::PostgreSql => Grammar::PostgreSql,
            crate::Dialect::MySql => Grammar::MySql,
            crate::Dialect::SqlServer => Grammar::SqlServer,
        }
    }
}

/// Why the strict parser refused a statement. Offsets are UTF-16 code units of the analyzed text.
///
/// The parser does not know every construct of every database, so this is a hint for the editor,
/// never a reason to change or refuse the text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Diagnostic {
    pub offset: usize,
    pub length: usize,
    pub message: String,
}

/// What the editor keeps about one statement. It holds no tree: trees take most of the memory of
/// a long script and are needed for one statement at a time, see [`parse`].
#[derive(Debug, PartialEq)]
pub struct Analysis {
    pub diagnostic: Option<Diagnostic>,
    scopes: scopes::Scopes,
}

impl Analysis {
    /// The surroundings of a cursor, in UTF-16 code units of the analyzed text.
    pub fn context(&self, cursor: usize) -> Context<'_> {
        self.scopes.context(cursor)
    }
}

/// A token with its range in UTF-16 code units.
pub(crate) struct Lexeme {
    pub(crate) token: Token,
    pub(crate) start: usize,
    pub(crate) end: usize,
}

/// Turns the line and character column of the tokenizer into UTF-16 offsets. Locations must be
/// asked for in the order of the text, which makes the whole conversion one pass.
struct Offsets<'a> {
    rest: std::str::Chars<'a>,
    line: u64,
    column: u64,
    offset: usize,
}

impl<'a> Offsets<'a> {
    fn new(sql: &'a str) -> Self {
        Offsets {
            rest: sql.chars(),
            line: 1,
            column: 1,
            offset: 0,
        }
    }

    fn at(&mut self, location: Location) -> usize {
        while (self.line, self.column) < (location.line, location.column) {
            let Some(c) = self.rest.next() else {
                break;
            };
            self.offset += c.len_utf16();
            if c == '\n' {
                self.line += 1;
                self.column = 1;
            } else {
                self.column += 1;
            }
        }
        self.offset
    }
}

/// The tokens up to the end, or up to the unclosed literal or comment with its diagnostic.
pub(crate) fn tokenize(grammar: Grammar, sql: &str) -> (Vec<Lexeme>, Option<Diagnostic>) {
    let (mut lexemes, diagnostic) = tokenize_all(grammar, sql);
    lexemes.retain(|l| !matches!(l.token, Token::Whitespace(_)));
    (lexemes, diagnostic)
}

/// As [`tokenize`], with the blanks and comments.
pub(crate) fn tokenize_all(grammar: Grammar, sql: &str) -> (Vec<Lexeme>, Option<Diagnostic>) {
    let mut tokens: Vec<TokenWithSpan> = Vec::new();
    let error = Tokenizer::new(grammar.dialect(), sql)
        .with_unescape(false)
        .tokenize_with_location_into_buf(&mut tokens)
        .err();
    let length = sql.encode_utf16().count();
    let mut offsets = Offsets::new(sql);
    let starts: Vec<usize> = tokens.iter().map(|t| offsets.at(t.span.start)).collect();
    // Tokens cover the text without gaps, so each ends where the next one starts.
    let last_end = match (&error, tokens.last()) {
        (Some(_), Some(last)) => offsets.at(last.span.end),
        _ => length,
    };
    let diagnostic = error.map(|error| Diagnostic {
        offset: last_end,
        length: length - last_end,
        message: error.message,
    });
    let ends: Vec<usize> = starts.iter().skip(1).copied().chain([last_end]).collect();
    let lexemes = tokens
        .into_iter()
        .zip(starts.into_iter().zip(ends))
        .filter(|(t, _)| !matches!(t.token, Token::EOF))
        .map(|(t, (start, end))| Lexeme {
            token: t.token,
            start,
            end,
        })
        .collect();
    (lexemes, diagnostic)
}

/// The strict tree is as deep as the longest chain of operators, and dropping it recurses. Longer
/// statements, such as data dumps, get the tolerant path only instead of overflowing the stack.
const MAX_STRICT_TOKENS: usize = 20_000;

/// The position `sqlparser` appends to its messages.
fn location_of(message: &str) -> Option<Location> {
    let (_, position) = message.rsplit_once(" at Line: ")?;
    let (line, column) = position.split_once(", Column: ")?;
    Some(Location {
        line: line.parse().ok()?,
        column: column.parse().ok()?,
    })
}

/// The strict path, for transformations of the text. Comments and source ranges stay in the text
/// and the node spans. `Ok(None)` means the statement is too long to build a tree of.
pub fn parse(grammar: Grammar, sql: &str) -> Result<Option<Vec<Statement>>, Diagnostic> {
    let (lexemes, unclosed) = tokenize(grammar, sql);
    strict(grammar, sql, &lexemes, unclosed)
}

fn strict(
    grammar: Grammar,
    sql: &str,
    lexemes: &[Lexeme],
    unclosed: Option<Diagnostic>,
) -> Result<Option<Vec<Statement>>, Diagnostic> {
    if let Some(unclosed) = unclosed {
        return Err(unclosed);
    }
    if lexemes.len() > MAX_STRICT_TOKENS {
        return Ok(None);
    }
    Parser::parse_sql(grammar.dialect(), sql)
        .map(Some)
        .map_err(|error| {
            let message = error.to_string();
            let length = sql.encode_utf16().count();
            // Without a position the parser ran out of text.
            let offset = location_of(&message)
                .filter(|location| location.line > 0)
                .map_or(length, |location| Offsets::new(sql).at(location));
            let token_end = lexemes.iter().find(|l| l.start == offset).map(|l| l.end);
            Diagnostic {
                offset,
                length: token_end.map_or(0, |end| end - offset),
                message,
            }
        })
}

/// What makes a statement worth a confirmation before it runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Danger {
    /// `DELETE` or `UPDATE` without `WHERE` changes every row.
    AllRows,
    /// `DROP` or `TRUNCATE`.
    Destroys,
}

/// Reads tokens only, so it also warns about a statement which the parser does not know. A false
/// warning costs one question, so a doubtful statement is warned about.
pub fn danger(grammar: Grammar, sql: &str) -> Option<Danger> {
    let (lexemes, _) = tokenize(grammar, sql);
    let keywords: Vec<(Keyword, &Token)> = lexemes
        .iter()
        .map(|l| match &l.token {
            Token::Word(word) => (word.keyword, &l.token),
            token => (Keyword::NoKeyword, token),
        })
        .collect();
    if let Some((Keyword::DROP | Keyword::TRUNCATE, _)) = keywords.first() {
        return Some(Danger::Destroys);
    }
    // One entry for each open parenthesis: whether a change there still waits for its `WHERE`.
    let mut unfiltered = vec![false];
    let mut previous = Keyword::NoKeyword;
    for (keyword, token) in keywords {
        match (keyword, token) {
            (_, Token::LParen) => unfiltered.push(false),
            (_, Token::RParen) if unfiltered.len() > 1 => {
                if unfiltered.pop() == Some(true) {
                    return Some(Danger::AllRows);
                }
            }
            (Keyword::DELETE | Keyword::UPDATE, _)
                if !matches!(
                    previous,
                    Keyword::FOR | Keyword::KEY | Keyword::DO | Keyword::ON | Keyword::THEN
                ) =>
            {
                if let Some(open) = unfiltered.last_mut() {
                    *open = true;
                }
            }
            (Keyword::WHERE, _) => {
                if let Some(open) = unfiltered.last_mut() {
                    *open = false;
                }
            }
            _ => {}
        }
        previous = keyword;
    }
    unfiltered.contains(&true).then_some(Danger::AllRows)
}

pub fn analyze(grammar: Grammar, sql: &str) -> Analysis {
    let (lexemes, unclosed) = tokenize(grammar, sql);
    let scopes = scopes::Scopes::new(&lexemes, sql.encode_utf16().count());
    Analysis {
        diagnostic: strict(grammar, sql, &lexemes, unclosed).err(),
        scopes,
    }
}
