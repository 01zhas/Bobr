//! Proposals at a cursor: names of the catalog, aliases, CTEs, functions and keywords.
//!
//! A [`Completion`] belongs to one revision of the text and one connection. [`Completion::list`]
//! answers at once with what the catalog already has and returns the loads it still needs. The
//! caller runs them, on any thread, and asks for the list again.
//!
//! The list keeps the order of its sources (columns in table order, tables in catalog order).
//! Keywords and functions come last and are not filtered by their position in the grammar.

mod grammar;
mod statement;

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::Arc;

use bobr_catalog::{
    Answer, Catalog, ConnectionId, Key, Load, Object, ObjectKind, Request, Segment, Ticket,
};

use sqlparser::keywords::Keyword;
use sqlparser::tokenizer::Token;

use crate::analysis::{Analysis, Clause, Cte, Document, Grammar, TableRef, analyze, tokenize};
use crate::profile::Profile;
use grammar::{Prediction, predict};
use statement::{Head, Name, Position, projection};

/// Object properties of the catalog which the proposals show.
pub const TYPE_PROPERTY: &str = "type";
pub const COMMENT_PROPERTY: &str = "comment";
/// The parameters of a procedure, separated by commas.
pub const ARGUMENTS_PROPERTY: &str = "arguments";

/// Queries of CTEs and derived tables that are followed into each other.
const MAX_NESTING: usize = 8;

/// The connection a list is made for.
#[derive(Clone, Debug)]
pub struct Session {
    pub connection: ConnectionId,
    /// See [`Key::access`].
    pub access: Arc<str>,
    /// The path above the schemas, such as the database of PostgreSQL.
    pub root: Vec<Segment>,
    /// What qualifies a table: a schema, or a database for MySQL.
    pub namespace: ObjectKind,
    /// The namespace of unqualified names.
    pub schema: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ProposalKind {
    Column,
    Table,
    View,
    Schema,
    Alias,
    Cte,
    Procedure,
    Function,
    Keyword,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Proposal {
    /// The text which replaces [`List::replace`].
    pub text: String,
    pub kind: ProposalKind,
    pub data_type: Option<Box<str>>,
    pub documentation: Option<Box<str>>,
}

/// The function around the cursor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Signature {
    pub name: String,
    /// Empty when the catalog does not know them.
    pub parameters: Vec<String>,
    /// The zero-based argument at the cursor.
    pub active: usize,
    pub documentation: Option<Box<str>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct List {
    /// The typed part of the word at the cursor, in UTF-16 code units of the document.
    pub replace: Range<usize>,
    pub proposals: Vec<Proposal>,
    pub signature: Option<Signature>,
    /// `false` while a load is running, and after one which failed or was partial.
    pub complete: bool,
}

impl List {
    /// The rest of the first proposal which continues the typed text, for a grey inline hint.
    pub fn inline<'a>(&'a self, typed: &str) -> Option<&'a str> {
        if typed.is_empty() {
            return None;
        }
        self.proposals.iter().find_map(|proposal| {
            let head = proposal.text.get(..typed.len())?;
            let rest = &proposal.text[typed.len()..];
            (head.to_lowercase() == typed.to_lowercase() && !rest.is_empty()).then_some(rest)
        })
    }
}

pub struct Completion {
    catalog: Catalog,
    session: Session,
    revision: u64,
    generation: u64,
    grammar: Grammar,
    profile: &'static Profile,
    head: Head,
    /// What the grammar expects at the cursor, `None` when it cannot follow the statement.
    prediction: Option<Prediction>,
    /// `None` for a position before or between statements.
    analysis: Option<Arc<Analysis>>,
    statement: String,
    /// The cursor in the statement.
    cursor: usize,
    replace: Range<usize>,
    tickets: HashMap<Key, Ticket>,
}

/// One pass over the sources of a list.
struct Pass<'a> {
    completion: &'a Completion,
    tickets: HashMap<Key, Ticket>,
    loads: Vec<Load>,
    complete: bool,
    proposals: Vec<Proposal>,
    seen: HashSet<(String, ProposalKind)>,
}

#[derive(Clone)]
struct Column {
    name: String,
    data_type: Option<Box<str>>,
    documentation: Option<Box<str>>,
}

fn property(object: &Object, name: &str) -> Option<Box<str>> {
    object
        .properties
        .iter()
        .find(|(key, _)| &**key == name)
        .map(|(_, value)| value.clone())
}

impl Completion {
    /// `text` is the text `document` was last updated with and `revision` its revision. `None`
    /// inside a string or a comment.
    pub fn new(
        document: &Document,
        dialect: crate::Dialect,
        text: &str,
        cursor: usize,
        revision: u64,
        session: Session,
        catalog: &Catalog,
    ) -> Option<Self> {
        let grammar = document.grammar();
        let statement = statement::around(document, text, cursor);
        let head = statement::head(grammar, &statement.before)?;
        let replace = cursor - head.length..cursor;
        Some(Completion {
            catalog: catalog.clone(),
            generation: catalog.generation(session.connection),
            session,
            revision,
            grammar,
            profile: dialect.profile(),
            prediction: predict(&head.tokens),
            head,
            analysis: statement.analysis,
            statement: statement.text,
            cursor: statement.cursor,
            replace,
            tickets: HashMap::new(),
        })
    }

    /// Whether the list may still be shown: the text and the metadata are those it was made for.
    pub fn is_current(&self, revision: u64) -> bool {
        self.revision == revision
            && self.generation == self.catalog.generation(self.session.connection)
    }

    /// The proposals known now, and the loads which the caller has to run for more.
    pub fn list(&mut self) -> (List, Vec<Load>) {
        let tickets = std::mem::take(&mut self.tickets);
        let mut pass = Pass {
            completion: self,
            tickets,
            loads: Vec::new(),
            complete: true,
            proposals: Vec::new(),
            seen: HashSet::new(),
        };
        pass.collect();
        let signature = pass.signature();
        let list = List {
            replace: self.replace.clone(),
            proposals: pass.proposals,
            signature,
            complete: pass.complete,
        };
        let (tickets, loads) = (pass.tickets, pass.loads);
        self.tickets = tickets;
        (list, loads)
    }
}

impl<'a> Pass<'a> {
    fn objects(&mut self, path: &[Segment], kind: ObjectKind) -> Vec<Object> {
        let session = &self.completion.session;
        let key = Key {
            connection: session.connection,
            access: session.access.clone(),
            path: path.to_vec(),
            request: Request::List(kind),
        };
        let ticket = self.tickets.entry(key.clone()).or_insert_with(|| {
            let (ticket, load) = self.completion.catalog.request(key.clone());
            self.loads.extend(load);
            ticket
        });
        let Some(answer) = ticket.get() else {
            self.complete = false;
            return Vec::new();
        };
        match &*answer {
            Answer::Complete(objects) => objects.clone(),
            Answer::Partial(objects) => {
                self.complete = false;
                objects.clone()
            }
            Answer::Denied(_) => Vec::new(),
            Answer::Failed(_) => {
                self.complete = false;
                Vec::new()
            }
            Answer::Stale => {
                self.complete = false;
                self.tickets.remove(&key);
                Vec::new()
            }
        }
    }

    /// The object which an identifier of the text names.
    fn find(&self, objects: Vec<Object>, name: &Name) -> Option<Object> {
        let postgres = self.completion.grammar == Grammar::PostgreSql;
        let wanted = if postgres && !name.quoted {
            name.value.to_lowercase()
        } else {
            name.value.clone()
        };
        let exact = objects.iter().position(|o| *o.name == *wanted);
        let found = exact.or_else(|| {
            (!postgres && !name.quoted)
                .then(|| {
                    let lower = wanted.to_lowercase();
                    objects.iter().position(|o| o.name.to_lowercase() == lower)
                })
                .flatten()
        })?;
        objects.into_iter().nth(found)
    }

    fn namespaces(&mut self) -> Vec<Object> {
        let session = &self.completion.session;
        self.objects(&session.root, session.namespace)
    }

    /// The path of the namespace which `name` names.
    fn namespace(&mut self, name: &Name) -> Option<Vec<Segment>> {
        let objects = self.namespaces();
        let found = self.find(objects, name)?;
        let mut path = self.completion.session.root.clone();
        path.push(Segment::new(self.completion.session.namespace, found.name));
        Some(path)
    }

    fn active_schema(&self) -> Option<Vec<Segment>> {
        let session = &self.completion.session;
        let mut path = session.root.clone();
        path.push(Segment::new(session.namespace, session.schema.clone()?));
        Some(path)
    }

    /// The path of the table or view of the database which these names name.
    fn catalog_table(&mut self, table: &[Name]) -> Option<Vec<Segment>> {
        let (schema, name) = match table {
            [name] => (self.active_schema(), name),
            [.., schema, name] => (self.namespace(schema), name),
            [] => return None,
        };
        let mut path = schema?;
        for kind in [
            ObjectKind::Table,
            ObjectKind::View,
            ObjectKind::ForeignTable,
        ] {
            let objects = self.objects(&path, kind);
            if let Some(object) = self.find(objects, name) {
                path.push(Segment::new(kind, object.name));
                return Some(path);
            }
        }
        None
    }

    fn catalog_columns(&mut self, table: &[Name]) -> Vec<Column> {
        let Some(path) = self.catalog_table(table) else {
            return Vec::new();
        };
        self.objects(&path, ObjectKind::Column)
            .into_iter()
            .map(|column| Column {
                data_type: property(&column, TYPE_PROPERTY),
                documentation: property(&column, COMMENT_PROPERTY),
                name: column.name.into(),
            })
            .collect()
    }

    /// Conditions which join two tables of the query along a foreign key of one of them. Only
    /// PostgreSQL lists the keys with their definitions.
    fn join_conditions(&mut self, tables: &[&TableRef], ctes: &[&Cte]) {
        if self.completion.grammar != Grammar::PostgreSql {
            return;
        }
        let Some(depth) = tables.iter().map(|t| t.depth).max() else {
            return;
        };
        let mut found = Vec::new();
        for table in tables.iter().filter(|t| t.depth == depth) {
            let cte = matches!(&table.name[..], [name]
                if ctes.iter().any(|c| c.name.eq_ignore_ascii_case(name)));
            if cte || table.name.is_empty() {
                continue;
            }
            let names: Vec<Name> = table
                .name
                .iter()
                .map(|part| Name::as_written(part, &self.completion.statement))
                .collect();
            if let Some(path) = self.catalog_table(&names) {
                found.push((*table, path));
            }
        }
        let qualifier =
            |table: &TableRef| table.alias.clone().unwrap_or_else(|| table.name.join("."));
        for (from, (table, path)) in found.iter().enumerate() {
            for key in self.objects(path, ObjectKind::Key) {
                let Some(key) = property(&key, "definition").and_then(|d| foreign_key(&d)) else {
                    continue;
                };
                for (to, (other, target)) in found.iter().enumerate() {
                    let [.., namespace, relation] = &target[..] else {
                        continue;
                    };
                    // A name without a schema is of a table on the search path.
                    let schema = match &key.schema {
                        Some(schema) => *namespace.name == **schema,
                        None => {
                            *namespace.name == *"public"
                                || self.completion.session.schema.as_deref()
                                    == Some(&*namespace.name)
                        }
                    };
                    if from == to || !schema || *relation.name != *key.table {
                        continue;
                    }
                    let text = key
                        .columns
                        .iter()
                        .map(|(own, referenced)| {
                            format!(
                                "{}.{own} = {}.{referenced}",
                                qualifier(table),
                                qualifier(other)
                            )
                        })
                        .collect::<Vec<_>>()
                        .join(" AND ");
                    if self.matches(&text) {
                        self.add(Proposal {
                            text,
                            kind: ProposalKind::Column,
                            data_type: None,
                            documentation: None,
                        });
                    }
                }
            }
        }
    }

    /// The columns of a table of the query: a CTE, a derived table or a table of the database.
    fn columns(&mut self, table: &TableRef, ctes: &[&Cte], nesting: usize) -> Vec<Column> {
        let statement = &self.completion.statement;
        if let [name] = &table.name[..]
            && let Some(cte) = ctes.iter().find(|c| c.name.eq_ignore_ascii_case(name))
        {
            return self.cte_columns(cte, ctes, nesting);
        }
        if table.name.is_empty() {
            return match table.body {
                Some(body) => self.query_columns(&slice(statement, body), ctes, nesting),
                None => Vec::new(),
            };
        }
        // The analysis drops the quotes; they are read back from the statement.
        let names: Vec<Name> = table
            .name
            .iter()
            .map(|part| Name::as_written(part, statement))
            .collect();
        self.catalog_columns(&names)
    }

    fn cte_columns(&mut self, cte: &Cte, ctes: &[&Cte], nesting: usize) -> Vec<Column> {
        if !cte.columns.is_empty() {
            return cte
                .columns
                .iter()
                .map(|name| Column {
                    name: name.clone(),
                    data_type: None,
                    documentation: None,
                })
                .collect();
        }
        // A CTE sees the ones before it, which also ends a recursive one.
        let earlier: Vec<&Cte> = ctes
            .iter()
            .copied()
            .take_while(|other| !std::ptr::eq(*other, cte))
            .collect();
        match cte.body {
            Some(body) => {
                let sql = slice(&self.completion.statement, body);
                self.query_columns(&sql, &earlier, nesting)
            }
            None => Vec::new(),
        }
    }

    /// The columns a query returns, as far as its select list names them.
    fn query_columns(&mut self, sql: &str, ctes: &[&Cte], nesting: usize) -> Vec<Column> {
        if nesting >= MAX_NESTING {
            return Vec::new();
        }
        let inner = analyze(self.completion.grammar, sql);
        let context = inner.context(sql.encode_utf16().count());
        let mut visible: Vec<&Cte> = ctes.to_vec();
        visible.extend(context.ctes.iter().copied());
        let mut columns = Vec::new();
        for item in projection(self.completion.grammar, sql) {
            match item {
                statement::Item::Named(name) => columns.push(Column {
                    name,
                    data_type: None,
                    documentation: None,
                }),
                statement::Item::All(of) => {
                    for table in &context.tables {
                        if of.as_deref().is_none_or(|of| named(table, of)) {
                            // Positions of the inner analysis are those of `sql`.
                            let mut table = (*table).clone();
                            table.body = None;
                            columns.extend(self.columns(&table, &visible, nesting + 1));
                        }
                    }
                }
            }
        }
        columns
    }

    fn matches(&self, name: &str) -> bool {
        let typed = &self.completion.head.partial;
        name.to_lowercase().starts_with(&typed.to_lowercase())
    }

    /// The name as it has to be written.
    fn quoted(&self, name: &str) -> String {
        let profile = self.completion.profile;
        let typed = self.completion.head.quote;
        let postgres = self.completion.grammar == Grammar::PostgreSql;
        if typed.is_none() && !crate::needs_quotes(profile, postgres, name) {
            return name.to_owned();
        }
        let (open, close) = match typed {
            Some('[') => ("[", "]"),
            Some('`') => ("`", "`"),
            Some(_) => ("\"", "\""),
            None => match profile.identifier_quotes.first() {
                Some([open, close]) => (open.as_str(), close.as_str()),
                None => ("\"", "\""),
            },
        };
        format!("{open}{}{close}", name.replace(close, &close.repeat(2)))
    }

    fn add(&mut self, proposal: Proposal) {
        if self.seen.insert((proposal.text.clone(), proposal.kind)) {
            self.proposals.push(proposal);
        }
    }

    fn name(&mut self, name: &str, kind: ProposalKind) {
        if self.matches(name) {
            self.add(Proposal {
                text: self.quoted(name),
                kind,
                data_type: None,
                documentation: None,
            });
        }
    }

    fn column(&mut self, column: &Column, qualifier: Option<&str>) {
        if !self.matches(&column.name) {
            return;
        }
        let name = self.quoted(&column.name);
        self.add(Proposal {
            text: qualifier.map_or_else(|| name.clone(), |q| format!("{q}.{name}")),
            kind: ProposalKind::Column,
            data_type: column.data_type.clone(),
            documentation: column.documentation.clone(),
        });
    }

    /// Tables and views of a namespace. After `FROM` and `JOIN` they come with a new alias.
    fn tables(&mut self, path: &[Segment], used: &[&TableRef]) {
        for (kind, proposal) in [
            (ObjectKind::Table, ProposalKind::Table),
            (ObjectKind::View, ProposalKind::View),
            (ObjectKind::ForeignTable, ProposalKind::Table),
        ] {
            for object in self.objects(path, kind) {
                if !self.matches(&object.name) {
                    continue;
                }
                let mut text = self.quoted(&object.name);
                if self.completion.head.position == Position::Source {
                    text.push(' ');
                    text.push_str(&self.alias(&object.name, used));
                }
                self.add(Proposal {
                    text,
                    kind: proposal,
                    data_type: None,
                    documentation: property(&object, COMMENT_PROPERTY),
                });
            }
        }
    }

    /// The initials of the words of a name, as `SQLUtils.generateEntityAlias` takes them.
    fn alias(&self, name: &str, used: &[&TableRef]) -> String {
        let keywords = &self.completion.profile.keywords;
        crate::alias(
            name,
            |word| keywords.iter().any(|k| k.eq_ignore_ascii_case(word)),
            |alias| {
                used.iter().any(|t| {
                    t.alias
                        .as_deref()
                        .is_some_and(|a| a.eq_ignore_ascii_case(alias))
                })
            },
        )
    }

    fn collect(&mut self) {
        let analysis = self.completion.analysis.clone();
        let context = analysis
            .as_deref()
            .map(|a| a.context(self.completion.cursor))
            .unwrap_or_default();
        let head = &self.completion.head;
        let (tables, ctes) = (context.tables, context.ctes);
        let source = matches!(head.position, Position::Source | Position::Target);

        if !head.qualifier.is_empty() {
            let qualifier = head.qualifier.clone();
            if !source {
                // The innermost table with this name; of two with one name, the last.
                let table = tables
                    .iter()
                    .filter(|t| named(t, &qualifier))
                    .max_by_key(|t| t.depth);
                if let Some(table) = table {
                    for column in self.columns(table, &ctes, 0) {
                        self.column(&column, None);
                    }
                    return;
                }
                if let [name] = &qualifier[..]
                    && let Some(cte) = ctes
                        .iter()
                        .find(|c| c.name.eq_ignore_ascii_case(&name.value))
                {
                    for column in self.cte_columns(cte, &ctes, 0) {
                        self.column(&column, None);
                    }
                    return;
                }
            }
            if let Some(path) = qualifier.last().and_then(|name| self.namespace(name)) {
                self.tables(&path, &tables);
            }
            return;
        }

        if source {
            for cte in &ctes {
                self.name(&cte.name, ProposalKind::Cte);
            }
            if let Some(path) = self.active_schema() {
                self.tables(&path, &tables);
            }
            for schema in self.namespaces() {
                self.name(&schema.name, ProposalKind::Schema);
            }
            return;
        }

        let expression = head.position == Position::Expression
            && matches!(
                context.clause,
                Clause::Select
                    | Clause::On
                    | Clause::Where
                    | Clause::GroupBy
                    | Clause::Having
                    | Clause::OrderBy
                    | Clause::Set
            );
        if expression {
            if context.clause == Clause::On {
                self.join_conditions(&tables, &ctes);
            }
            self.visible_columns(&tables, &ctes);
            for table in &tables {
                if let Some(alias) = &table.alias {
                    self.name(alias, ProposalKind::Alias);
                }
            }
            self.functions();
        }
        self.keywords();
    }

    /// The columns of every table of the innermost query which has tables. A name which two of
    /// them have is offered with the table.
    fn visible_columns(&mut self, tables: &[&TableRef], ctes: &[&Cte]) {
        let Some(depth) = tables.first().map(|t| t.depth) else {
            return;
        };
        let columns: Vec<(&TableRef, Vec<Column>)> = tables
            .iter()
            .filter(|t| t.depth == depth)
            .map(|table| (*table, self.columns(table, ctes, 0)))
            .collect();
        let mut count: HashMap<&str, usize> = HashMap::new();
        for (_, of) in &columns {
            for column in of {
                *count.entry(&column.name).or_default() += 1;
            }
        }
        for (table, of) in &columns {
            let qualifier = table.alias.clone().unwrap_or_else(|| table.name.join("."));
            for column in of {
                let ambiguous = count[column.name.as_str()] > 1;
                self.column(column, ambiguous.then_some(qualifier.as_str()));
            }
        }
    }

    /// Keywords and functions continue a typed lower case word in lower case.
    fn cased(&self, word: &str) -> String {
        let typed = &self.completion.head.partial;
        if !typed.is_empty() && !typed.chars().any(char::is_uppercase) {
            word.to_lowercase()
        } else {
            word.to_owned()
        }
    }

    fn words(&mut self, words: &[String], kind: ProposalKind) {
        if self.completion.head.quote.is_some() {
            return;
        }
        for word in words {
            if self.matches(word) {
                self.add(Proposal {
                    text: self.cased(word),
                    kind,
                    data_type: None,
                    documentation: None,
                });
            }
        }
    }

    /// The keywords the grammar allows at the cursor, all of the dialect when it cannot follow
    /// the statement.
    fn keywords(&mut self) {
        let profile = self.completion.profile;
        match &self.completion.prediction {
            // At the start of a statement the dialect has words of its own.
            _ if self.completion.head.tokens.is_empty() => {
                self.words(&profile.starts, ProposalKind::Keyword);
            }
            Some(prediction) => {
                let words: Vec<String> = prediction.words.iter().map(|w| (*w).into()).collect();
                self.words(&words, ProposalKind::Keyword);
            }
            None => self.words(&profile.keywords, ProposalKind::Keyword),
        }
    }

    fn functions(&mut self) {
        if let Some(path) = self.active_schema() {
            for procedure in self.objects(&path, ObjectKind::Procedure) {
                if self.matches(&procedure.name) {
                    self.add(Proposal {
                        text: self.quoted(&procedure.name),
                        kind: ProposalKind::Procedure,
                        data_type: property(&procedure, TYPE_PROPERTY),
                        documentation: property(&procedure, COMMENT_PROPERTY),
                    });
                }
            }
        }
        // As Java: built-in functions once a letter is typed, where a column may stand.
        let column = self.completion.prediction.as_ref().is_none_or(|p| p.column);
        if !self.completion.head.partial.is_empty() && column {
            self.words(&self.completion.profile.functions, ProposalKind::Function);
        }
    }

    fn signature(&mut self) -> Option<Signature> {
        let analysis = self.completion.analysis.clone()?;
        let (name, active) = analysis.context(self.completion.cursor).call?;
        let procedure = self.active_schema().and_then(|path| {
            let objects = self.objects(&path, ObjectKind::Procedure);
            let name = Name::as_written(name, &self.completion.statement);
            self.find(objects, &name)
        });
        let parameters = procedure
            .as_ref()
            .and_then(|p| property(p, ARGUMENTS_PROPERTY))
            .map(|arguments| {
                arguments
                    .split(',')
                    .map(|a| a.trim().to_owned())
                    .filter(|a| !a.is_empty())
                    .collect()
            })
            .unwrap_or_default();
        Some(Signature {
            name: name.to_owned(),
            parameters,
            active,
            documentation: procedure.and_then(|p| property(&p, COMMENT_PROPERTY)),
        })
    }
}

/// Whether a qualifier names the table: its alias, or without one the end of its name.
fn named(table: &TableRef, qualifier: &[Name]) -> bool {
    let same = |part: &str, name: &Name| part.eq_ignore_ascii_case(&name.value);
    match &table.alias {
        Some(alias) => matches!(qualifier, [name] if same(alias, name)),
        None => {
            qualifier.len() <= table.name.len()
                && table
                    .name
                    .iter()
                    .rev()
                    .zip(qualifier.iter().rev())
                    .all(|(part, name)| same(part, name))
        }
    }
}

struct ForeignKey {
    schema: Option<String>,
    table: String,
    /// Each column of the key and the one it refers to, as they have to be written.
    columns: Vec<(String, String)>,
}

/// Reads `FOREIGN KEY (a, b) REFERENCES s.t(x, y) …`, as `pg_get_constraintdef` writes it.
fn foreign_key(definition: &str) -> Option<ForeignKey> {
    let (lexemes, _) = tokenize(Grammar::PostgreSql, definition);
    let mut tokens = lexemes.into_iter().map(|lexeme| lexeme.token).peekable();
    let word = |token: Option<Token>| match token {
        Some(Token::Word(word)) => Some(word),
        _ => None,
    };
    for keyword in [Keyword::FOREIGN, Keyword::KEY] {
        if word(tokens.next())?.keyword != keyword {
            return None;
        }
    }
    let list = |tokens: &mut std::iter::Peekable<_>| {
        if tokens.next() != Some(Token::LParen) {
            return None;
        }
        let mut names = Vec::new();
        loop {
            names.push(word(tokens.next())?.to_string());
            match tokens.next()? {
                Token::Comma => {}
                Token::RParen => return Some(names),
                _ => return None,
            }
        }
    };
    let own = list(&mut tokens)?;
    if word(tokens.next())?.keyword != Keyword::REFERENCES {
        return None;
    }
    let mut schema = None;
    let mut table = word(tokens.next())?.value;
    if tokens.next_if_eq(&Token::Period).is_some() {
        schema = Some(std::mem::replace(&mut table, word(tokens.next())?.value));
    }
    let referenced = list(&mut tokens)?;
    (own.len() == referenced.len()).then(|| ForeignKey {
        schema,
        table,
        columns: own.into_iter().zip(referenced).collect(),
    })
}

/// A part of a statement by UTF-16 offsets.
fn slice(text: &str, (start, end): (usize, usize)) -> String {
    let units: Vec<u16> = text.encode_utf16().take(end).skip(start).collect();
    String::from_utf16_lossy(&units)
}

/// The words of the text which start like the one before `cursor`, a byte offset: those before
/// it from the nearest one, then those after it (`HippieCompletionEngine`).
pub fn words(text: &str, cursor: usize) -> Vec<String> {
    let part = |c: char| c.is_alphanumeric() || c == '_' || c == '$';
    let Some(before) = text.get(..cursor) else {
        return Vec::new();
    };
    let start = before.trim_end_matches(part).len();
    let prefix = &before[start..];
    if prefix.is_empty() {
        return Vec::new();
    }
    // the rest of the word at the cursor is not another word
    let after = text[cursor..].trim_start_matches(part);
    let mut seen = std::collections::HashSet::new();
    before[..start]
        .split(|c| !part(c))
        .rev()
        .chain(after.split(|c| !part(c)))
        .filter(|word| word.len() > prefix.len() && word.starts_with(prefix))
        .filter(|word| seen.insert(*word))
        .map(str::to_owned)
        .collect()
}

#[cfg(test)]
mod word_tests {
    use super::words;

    #[test]
    fn the_nearest_words_come_first() {
        let text = "total tab_a; totals to|x total_after";
        let cursor = text.find('|').expect("cursor");
        let text = text.replace('|', "");
        assert_eq!(words(&text, cursor), ["totals", "total", "total_after"]);
        assert!(words(&text, 6).is_empty());
    }
}
