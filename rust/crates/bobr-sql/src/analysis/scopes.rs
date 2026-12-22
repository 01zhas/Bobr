//! The tolerant path: which clause, tables, CTEs and function call surround a position.
//!
//! Every pair of parentheses opens a scope. Inside a scope a small state machine follows the
//! keywords which are followed by table names and the `WITH` list. Nothing here rejects text.

use sqlparser::keywords::Keyword;
use sqlparser::tokenizer::{Token, Word};

use super::Lexeme;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Clause {
    #[default]
    Unknown,
    Select,
    /// A table name is expected here: `FROM`, `JOIN`, `UPDATE` or `INTO`.
    From,
    On,
    Where,
    GroupBy,
    Having,
    OrderBy,
    Set,
    Values,
    Limit,
}

/// A table of a query. A derived table or table function has an empty name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TableRef {
    /// The parts of a qualified name, without quotes.
    pub name: Vec<String>,
    pub alias: Option<String>,
    /// How many parentheses hold the table; the query around the cursor has the larger number.
    pub depth: usize,
    /// The query of a derived table, once its parenthesis is closed.
    pub body: Option<(usize, usize)>,
}

/// A common table expression.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Cte {
    pub name: String,
    /// The column list after the name, empty without one.
    pub columns: Vec<String>,
    /// The query between the parentheses, once they are closed.
    pub body: Option<(usize, usize)>,
}

/// What surrounds a position.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Context<'a> {
    pub clause: Clause,
    /// Visible tables, those of the innermost query first.
    pub tables: Vec<&'a TableRef>,
    /// Visible common table expressions, the innermost first.
    pub ctes: Vec<&'a Cte>,
    /// The function whose parentheses hold the position, and the zero-based argument.
    pub call: Option<(&'a str, usize)>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum State {
    #[default]
    Other,
    /// A table name or a derived table comes next.
    Name,
    /// After a part of a table name; a period, an alias or a comma may follow.
    AfterName,
    AfterPeriod,
    Alias,
    CteName,
    /// After a CTE name, before the parentheses of its body.
    CteHead,
    CteBody,
    CteDone,
}

#[derive(Debug, Default, PartialEq)]
struct Scope {
    parent: Option<usize>,
    start: usize,
    end: usize,
    /// Position after each clause keyword.
    clauses: Vec<(usize, Clause)>,
    /// Positions where `UNION`, `;` and the like start another query.
    breaks: Vec<usize>,
    /// Each table with the number of the query it belongs to.
    tables: Vec<(usize, TableRef)>,
    ctes: Vec<Cte>,
    depth: usize,
    /// What the closing parenthesis completes in the parent.
    opens: Opens,
    call: Option<String>,
    commas: Vec<usize>,
    state: State,
    /// Whether the latest table follows `INTO`.
    into: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum Opens {
    #[default]
    Other,
    Derived(usize),
    CteColumns,
    CteBody,
}

#[derive(Debug, PartialEq)]
pub(super) struct Scopes(Vec<Scope>);

/// Words which end a table reference, so they are not taken for its alias.
const NOT_ALIAS: &[Keyword] = &[
    Keyword::WHERE,
    Keyword::JOIN,
    Keyword::ON,
    Keyword::LEFT,
    Keyword::RIGHT,
    Keyword::INNER,
    Keyword::OUTER,
    Keyword::FULL,
    Keyword::CROSS,
    Keyword::NATURAL,
    Keyword::GROUP,
    Keyword::ORDER,
    Keyword::HAVING,
    Keyword::LIMIT,
    Keyword::OFFSET,
    Keyword::UNION,
    Keyword::EXCEPT,
    Keyword::INTERSECT,
    Keyword::MINUS,
    Keyword::SET,
    Keyword::VALUES,
    Keyword::SELECT,
    Keyword::USING,
    Keyword::WITH,
    Keyword::FOR,
    Keyword::WINDOW,
    Keyword::RETURNING,
    Keyword::CONNECT,
    Keyword::START,
    Keyword::PIVOT,
    Keyword::UNPIVOT,
    Keyword::FETCH,
    Keyword::WHEN,
    Keyword::AND,
    Keyword::OR,
];

/// Words which may stand before `(` without naming a function.
const NOT_CALL: &[Keyword] = &[
    Keyword::IN,
    Keyword::AS,
    Keyword::ON,
    Keyword::AND,
    Keyword::OR,
    Keyword::NOT,
    Keyword::WHERE,
    Keyword::SELECT,
    Keyword::FROM,
    Keyword::JOIN,
    Keyword::EXISTS,
    Keyword::VALUES,
    Keyword::BY,
    Keyword::HAVING,
    Keyword::SET,
    Keyword::USING,
    Keyword::WITH,
    Keyword::OVER,
    Keyword::INTO,
    Keyword::ANY,
    Keyword::ALL,
    Keyword::UNION,
    Keyword::THEN,
    Keyword::WHEN,
    Keyword::ELSE,
    Keyword::CASE,
    Keyword::RETURN,
    Keyword::IS,
    Keyword::LIKE,
    Keyword::BETWEEN,
    Keyword::DISTINCT,
    Keyword::MATERIALIZED,
    Keyword::LATERAL,
];

fn keyword(lexeme: Option<&Lexeme>) -> Keyword {
    match lexeme.map(|l| &l.token) {
        Some(Token::Word(word)) => word.keyword,
        _ => Keyword::NoKeyword,
    }
}

impl Scopes {
    pub(super) fn new(lexemes: &[Lexeme], length: usize) -> Self {
        let mut scopes = vec![Scope {
            end: length,
            ..Scope::default()
        }];
        let mut current = 0;
        for (at, lexeme) in lexemes.iter().enumerate() {
            let previous = at.checked_sub(1).and_then(|p| lexemes.get(p));
            match &lexeme.token {
                Token::LParen => {
                    // `CREATE TABLE t (` calls nothing.
                    let defines =
                        keyword(at.checked_sub(2).and_then(|p| lexemes.get(p))) == Keyword::TABLE;
                    let called = previous.filter(|_| !defines);
                    current = open(&mut scopes, current, called, lexeme.end, length);
                }
                Token::RParen => {
                    if let Some(parent) = scopes[current].parent {
                        scopes[current].end = lexeme.start;
                        close(&mut scopes, current, parent, &lexemes[..at]);
                        current = parent;
                    }
                }
                Token::Comma => comma(&mut scopes[current], lexeme.start),
                Token::SemiColon => new_query(&mut scopes[current], lexeme.end),
                Token::Period => {
                    let scope = &mut scopes[current];
                    scope.state = match scope.state {
                        State::AfterName => State::AfterPeriod,
                        _ => State::Other,
                    };
                }
                Token::Word(word) => {
                    let next = lexemes.get(at + 1);
                    follow(&mut scopes[current], word, lexeme.end, previous, next);
                }
                _ => scopes[current].state = State::Other,
            }
        }
        Scopes(scopes)
    }

    pub(super) fn context(&self, cursor: usize) -> Context<'_> {
        // Scopes are stored as they open, so the last one holding the cursor is the innermost.
        let mut index = self
            .0
            .iter()
            .rposition(|scope| scope.start <= cursor && cursor <= scope.end)
            .unwrap_or(0);
        let mut context = Context {
            call: self.0[index].call.as_deref().map(|name| {
                let commas = self.0[index].commas.iter().filter(|&&c| c < cursor);
                (name, commas.count())
            }),
            ..Context::default()
        };
        // Where the position is seen from in the scope being looked at.
        let mut position = cursor;
        loop {
            let scope = &self.0[index];
            let query = scope.breaks.iter().filter(|&&b| b <= position).count();
            if context.clause == Clause::Unknown {
                let from = scope.breaks[..query].last().copied().unwrap_or(0);
                context.clause = scope
                    .clauses
                    .iter()
                    .rev()
                    .find(|(at, _)| *at <= position && *at >= from)
                    .map_or(Clause::Unknown, |(_, clause)| *clause);
            }
            context.tables.extend(
                scope
                    .tables
                    .iter()
                    .filter(|(of, _)| *of == query)
                    .map(|(_, table)| table),
            );
            context.ctes.extend(&scope.ctes);
            let Some(parent) = scope.parent else {
                return context;
            };
            position = scope.start;
            index = parent;
        }
    }
}

fn open(
    scopes: &mut Vec<Scope>,
    current: usize,
    previous: Option<&Lexeme>,
    start: usize,
    length: usize,
) -> usize {
    let scope = &mut scopes[current];
    let mut call = match previous.map(|l| &l.token) {
        Some(Token::Word(word))
            if word.quote_style.is_none() && !NOT_CALL.contains(&word.keyword) =>
        {
            Some(word.value.clone())
        }
        _ => None,
    };
    let mut opens = Opens::Other;
    match scope.state {
        // A derived table: its alias follows the closing parenthesis.
        State::Name => {
            add_table(scope, Vec::new());
            opens = Opens::Derived(scope.tables.len() - 1);
            call = None;
        }
        // `INSERT INTO t (columns)` keeps the table, `FROM f(x)` is a table function.
        State::AfterName => {
            if scope.into {
                call = None;
                scope.state = State::Other;
            } else if let Some((_, table)) = scope.tables.last_mut() {
                table.name.clear();
            }
        }
        State::CteName => scope.state = State::Other,
        State::CteHead => {
            opens = Opens::CteColumns;
            call = None;
        }
        State::CteBody => {
            opens = Opens::CteBody;
            scope.state = State::CteDone;
            call = None;
        }
        _ => {}
    }
    let depth = scope.depth + 1;
    scopes.push(Scope {
        depth,
        opens,
        parent: Some(current),
        start,
        end: length,
        call,
        ..Scope::default()
    });
    scopes.len() - 1
}

/// Records in the parent what a closed pair of parentheses held.
fn close(scopes: &mut [Scope], current: usize, parent: usize, before: &[Lexeme]) {
    let (start, end, opens) = (
        scopes[current].start,
        scopes[current].end,
        scopes[current].opens,
    );
    let parent = &mut scopes[parent];
    match opens {
        Opens::Derived(table) => parent.tables[table].1.body = Some((start, end)),
        Opens::CteBody => {
            if let Some(cte) = parent.ctes.last_mut() {
                cte.body = Some((start, end));
            }
        }
        Opens::CteColumns => {
            if let Some(cte) = parent.ctes.last_mut() {
                let first = before.partition_point(|l| l.start < start);
                cte.columns = before[first..]
                    .iter()
                    .filter_map(|l| match &l.token {
                        Token::Word(word) => Some(word.value.clone()),
                        _ => None,
                    })
                    .collect();
            }
        }
        Opens::Other => {}
    }
}

fn comma(scope: &mut Scope, at: usize) {
    scope.commas.push(at);
    scope.state = match scope.state {
        State::CteDone => State::CteName,
        _ if scope.clauses.last().is_some_and(|c| c.1 == Clause::From) => State::Name,
        _ => State::Other,
    };
}

fn new_query(scope: &mut Scope, at: usize) {
    scope.breaks.push(at);
    scope.state = State::Other;
}

fn add_table(scope: &mut Scope, name: Vec<String>) {
    let query = scope.breaks.len();
    let table = TableRef {
        name,
        alias: None,
        depth: scope.depth,
        body: None,
    };
    scope.tables.push((query, table));
    scope.state = State::AfterName;
}

fn follow(
    scope: &mut Scope,
    word: &Word,
    end: usize,
    previous: Option<&Lexeme>,
    next: Option<&Lexeme>,
) {
    let previous_keyword = keyword(previous);
    let quoted = word.quote_style.is_some();
    let key = word.keyword;
    let clause = match key {
        Keyword::SELECT => Some(Clause::Select),
        // Inside `EXTRACT(x FROM y)` and after `IS DISTINCT` this is not a query clause.
        Keyword::FROM
            if previous_keyword != Keyword::DISTINCT
                && (scope.call.is_none()
                    || scope.clauses.iter().any(|c| c.1 == Clause::Select)) =>
        {
            Some(Clause::From)
        }
        Keyword::JOIN | Keyword::INTO => Some(Clause::From),
        // `FOR UPDATE` and `ON DUPLICATE KEY UPDATE` name no table.
        Keyword::UPDATE
            if !matches!(
                previous_keyword,
                Keyword::FOR | Keyword::KEY | Keyword::DO | Keyword::ON
            ) =>
        {
            Some(Clause::From)
        }
        Keyword::ON => Some(Clause::On),
        Keyword::WHERE => Some(Clause::Where),
        Keyword::GROUP => Some(Clause::GroupBy),
        Keyword::HAVING => Some(Clause::Having),
        Keyword::ORDER => Some(Clause::OrderBy),
        Keyword::SET => Some(Clause::Set),
        Keyword::VALUES => Some(Clause::Values),
        Keyword::LIMIT => Some(Clause::Limit),
        _ => None,
    };
    if let Some(clause) = clause {
        scope.clauses.push((end, clause));
        if clause == Clause::From {
            scope.into = key == Keyword::INTO;
        }
        scope.state = match clause {
            Clause::From => State::Name,
            _ => State::Other,
        };
        return;
    }
    if matches!(
        key,
        Keyword::UNION | Keyword::EXCEPT | Keyword::INTERSECT | Keyword::MINUS
    ) {
        new_query(scope, end);
        return;
    }
    if key == Keyword::WITH {
        scope.state = State::CteName;
        return;
    }
    let alias = quoted || !NOT_ALIAS.contains(&key);
    scope.state = match scope.state {
        // `UPDATE ONLY t`, `FROM LATERAL (...)`.
        State::Name if matches!(key, Keyword::ONLY | Keyword::LATERAL) => State::Name,
        State::Name => {
            add_table(scope, vec![word.value.clone()]);
            return;
        }
        State::AfterPeriod => {
            if let Some((_, table)) = scope.tables.last_mut() {
                table.name.push(word.value.clone());
            }
            State::AfterName
        }
        State::AfterName if key == Keyword::AS => State::Alias,
        State::AfterName | State::Alias if alias => {
            if let Some((_, table)) = scope.tables.last_mut() {
                table.alias = Some(word.value.clone());
            }
            State::Other
        }
        State::CteName if key == Keyword::RECURSIVE => State::CteName,
        State::CteName => {
            // A name is followed by its columns or `AS`; `WITH TIME ZONE` and the like are not.
            let named = keyword(next) == Keyword::AS
                || next.is_some_and(|n| n.token == Token::LParen)
                || next.is_none();
            if named {
                scope.ctes.push(Cte {
                    name: word.value.clone(),
                    ..Cte::default()
                });
                State::CteHead
            } else {
                State::Other
            }
        }
        State::CteHead if key == Keyword::AS => State::CteBody,
        State::CteBody if matches!(key, Keyword::NOT | Keyword::MATERIALIZED) => State::CteBody,
        _ => State::Other,
    };
}
