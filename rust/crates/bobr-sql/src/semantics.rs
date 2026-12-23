//! Names of a script checked against the catalog, as the semantic analysis of the SQL editor does:
//! unknown tables and unknown columns of queries, `UPDATE`, `DELETE` and `INSERT`.
//!
//! A name is reported only when the catalog can be sure: every list it was looked for in is
//! complete, and no source of the statement has columns which are not known (a function, a
//! `SELECT` of an expression without a name, a table created by the script itself), and nothing
//! is reported after a statement which may change what names mean (`ALTER`, `search_path`, `USE`,
//! `ATTACH`, a `CREATE` which cannot be parsed). Only queries, `INSERT`, `UPDATE`, `DELETE` and
//! views are checked. The same
//! protocol of loads as [`crate::completion`]: run what [`Check::run`] returns and call it again.

use std::collections::{HashMap, HashSet};
use std::ops::ControlFlow;

use bobr_catalog::{Answer, Catalog, Key, Load, Object, ObjectKind, Request, Segment, Ticket};
use sqlparser::ast::{
    AlterTable, AlterTableOperation, CreateIndex, Delete, Expr, FromTable, Ident, Insert, Merge,
    MergeAction, MergeUpdateExpr, MergeUpdateKind, ObjectName, ObjectType, OrderBy, Query, Select,
    SelectItem, SelectItemQualifiedWildcardKind, SetExpr, Statement, TableAlias, TableFactor,
    TableObject, TableWithJoins, Update, UpdateTableFromKind, Visit, Visitor,
};

use crate::analysis::{Diagnostic, Document, Grammar};
use crate::completion::Session;

/// Names which are not columns of the tables: system columns, constants written as words and the
/// date parts some functions take as an argument.
const NOT_COLUMNS: &[&str] = &[
    "ctid",
    "xmin",
    "xmax",
    "cmin",
    "cmax",
    "tableoid",
    "oid",
    "rowid",
    "_rowid_",
    "rownum",
    "true",
    "false",
    "unknown",
    "default",
    "current_date",
    "current_time",
    "current_timestamp",
    "current_user",
    "session_user",
    "current_schema",
    "current_catalog",
    "current_role",
    "user",
    "localtime",
    "localtimestamp",
    "sysdate",
    "systimestamp",
];
const DATE_PARTS: &[&str] = &[
    "year",
    "quarter",
    "month",
    "week",
    "day",
    "hour",
    "minute",
    "second",
    "millisecond",
    "microsecond",
    "epoch",
    "yy",
    "yyyy",
    "mm",
    "dd",
    "hh",
    "mi",
    "ss",
];
/// Queries of CTEs and derived tables that are followed into each other.
const MAX_NESTING: usize = 8;

/// The columns of a source of rows; `None` when they are not known.
type Columns = Option<Vec<String>>;

struct Source {
    /// The alias, or the name of the table.
    name: String,
    columns: Columns,
}

#[derive(Default)]
struct Frame {
    sources: Vec<Source>,
    /// Names given in the select list, which other clauses may use.
    aliases: HashSet<String>,
}

pub struct Check {
    catalog: Catalog,
    session: Session,
    tickets: HashMap<Key, Ticket>,
}

impl Check {
    pub fn new(session: Session, catalog: &Catalog) -> Self {
        Check {
            catalog: catalog.clone(),
            session,
            tickets: HashMap::new(),
        }
    }

    /// Whether a load which [`Check::run`] returned has not answered yet.
    pub fn waiting(&self) -> bool {
        self.tickets.values().any(|ticket| ticket.get().is_none())
    }

    /// The unknown names of the statements which can be parsed, with offsets of the document in
    /// UTF-16 code units, and the loads the caller has to run to learn more.
    pub fn run(&mut self, document: &Document) -> (Vec<Diagnostic>, Vec<Load>) {
        let mut pass = Pass {
            check: self,
            grammar: document.grammar(),
            loads: Vec::new(),
            found: Vec::new(),
            created: HashSet::new(),
            frames: Vec::new(),
            ctes: Vec::new(),
            ordering: 0,
            plain: Vec::new(),
            selected: None,
            ordered: Vec::new(),
            parameters: &[],
            text: "",
            offset: 0,
        };
        let mut diagnostics = Vec::new();
        for analyzed in document.statements() {
            let parsed = document.parse(analyzed);
            let last = changes_names(analyzed.text(), matches!(parsed, Ok(Some(_))));
            let Ok(Some(statements)) = parsed else {
                if last {
                    break;
                }
                continue;
            };
            pass.parameters = &analyzed.parameters;
            pass.text = analyzed.text();
            pass.offset = analyzed.offset;
            for statement in &statements {
                pass.frames.clear();
                pass.ctes.clear();
                pass.ordering = 0;
                pass.plain.clear();
                pass.selected = None;
                pass.ordered.clear();
                if checked(statement) {
                    let _ = statement.visit(&mut pass);
                }
                pass.remember(statement);
            }
            diagnostics.append(&mut pass.found);
            // the statement itself still names what was there before it
            if last {
                break;
            }
        }
        (diagnostics, pass.loads)
    }
}

/// Whether the names of the statements after this one cannot be trusted.
fn changes_names(text: &str, parsed: bool) -> bool {
    let text = text.to_lowercase();
    let mut words = text.split_whitespace();
    matches!(words.next(), Some("alter" | "use" | "attach" | "detach"))
        || (!parsed && text.contains("create"))
        || text.contains("search_path")
}

fn checked(statement: &Statement) -> bool {
    match statement {
        Statement::Query(_)
        | Statement::Insert(_)
        | Statement::Update(_)
        | Statement::Delete(_)
        | Statement::Merge(_)
        | Statement::CreateView(_)
        | Statement::CreateIndex(_)
        | Statement::AlterTable(_)
        | Statement::Truncate(_) => true,
        Statement::Drop { object_type, .. } => matches!(
            object_type,
            ObjectType::Table | ObjectType::View | ObjectType::MaterializedView
        ),
        Statement::Explain { statement, .. } => checked(statement),
        _ => false,
    }
}

struct Pass<'a> {
    check: &'a mut Check,
    grammar: Grammar,
    loads: Vec<Load>,
    found: Vec<Diagnostic>,
    /// Tables and views which earlier statements of the script create.
    created: HashSet<String>,
    frames: Vec<Frame>,
    ctes: Vec<Vec<(String, Columns)>>,
    /// Above zero inside an `ORDER BY` whose names are not checked.
    ordering: usize,
    /// For each open query: whether its body is one `SELECT`.
    plain: Vec<bool>,
    /// The names of the `SELECT` which ended last, for the `ORDER BY` after it.
    selected: Option<(Frame, Option<Vec<String>>)>,
    /// For each open `ORDER BY`: whether it has the frame of its `SELECT`.
    ordered: Vec<bool>,
    parameters: &'a [String],
    text: &'a str,
    offset: usize,
}

impl<'a> Pass<'a> {
    fn fold(&self, ident: &Ident) -> String {
        if self.grammar == Grammar::PostgreSql && ident.quote_style.is_some() {
            ident.value.clone()
        } else {
            ident.value.to_lowercase()
        }
    }

    /// Whether the folded name of the text names this object.
    fn names(&self, object: &str, name: &str) -> bool {
        object == name || (self.grammar != Grammar::PostgreSql && object.to_lowercase() == name)
    }

    fn report(&mut self, ident: &Ident, message: String) {
        // The position of the parser counts lines and characters from one.
        let start = ident.span.start;
        if start.line == 0 {
            return;
        }
        let mut lines = self.text.split_inclusive('\n');
        let mut offset: usize = lines
            .by_ref()
            .take(start.line as usize - 1)
            .map(|line| line.encode_utf16().count())
            .sum();
        let Some(line) = lines.next() else {
            return;
        };
        let mut rest = line.chars();
        offset += rest
            .by_ref()
            .take(start.column as usize - 1)
            .map(char::len_utf16)
            .sum::<usize>();
        let quotes = if ident.quote_style.is_some() { 2 } else { 0 };
        self.found.push(Diagnostic {
            offset: self.offset + offset,
            length: ident.value.encode_utf16().count() + quotes,
            message,
        });
    }

    /// A list of the catalog, only when it is complete.
    fn list(&mut self, path: &[Segment], kind: ObjectKind) -> Option<Vec<Object>> {
        let session = &self.check.session;
        let key = Key {
            connection: session.connection,
            access: session.access.clone(),
            path: path.to_vec(),
            request: Request::List(kind),
        };
        let ticket = self.check.tickets.entry(key.clone()).or_insert_with(|| {
            let (ticket, load) = self.check.catalog.request(key.clone());
            self.loads.extend(load);
            ticket
        });
        match &*ticket.get()? {
            Answer::Complete(objects) => Some(objects.clone()),
            Answer::Stale => {
                self.check.tickets.remove(&key);
                None
            }
            _ => None,
        }
    }

    /// The columns of a table of the database, and an error when there is no such table.
    fn table(&mut self, name: &ObjectName) -> Columns {
        let idents: Vec<&Ident> = name.0.iter().filter_map(|part| part.as_ident()).collect();
        let (&last, qualifier) = idents.split_last()?;
        let wanted = self.fold(last);
        if self.created.contains(&wanted) {
            return None;
        }
        let session = self.check.session.clone();
        let postgres = self.grammar == Grammar::PostgreSql;
        let inside = |schema: Box<str>| {
            let mut path = session.root.clone();
            path.push(Segment::new(session.namespace, schema));
            path
        };
        let paths = match qualifier {
            [] => {
                let active = session.schema.clone()?;
                // `public` is on the search path of PostgreSQL next to the active schema.
                let public = (postgres && active != "public").then(|| inside("public".into()));
                // The catalog tables are found without their schema.
                let system =
                    (postgres && wanted.starts_with("pg_")).then(|| inside("pg_catalog".into()));
                [Some(inside(active.into())), public, system]
                    .into_iter()
                    .flatten()
                    .collect()
            }
            // An unknown schema is not reported: system schemas may be left out of the list.
            [.., schema] => {
                let schema = self.fold(schema);
                let found = self
                    .list(&session.root, session.namespace)?
                    .into_iter()
                    .find(|object| self.names(&object.name, &schema))?;
                vec![inside(found.name)]
            }
        };
        let kinds: &[ObjectKind] = if postgres {
            &[
                ObjectKind::Table,
                ObjectKind::View,
                ObjectKind::ForeignTable,
            ]
        } else {
            &[ObjectKind::Table, ObjectKind::View]
        };
        let mut sure = true;
        for mut path in paths {
            for &kind in kinds {
                let Some(objects) = self.list(&path, kind) else {
                    sure = false;
                    continue;
                };
                // The partitions of a table are not listed with the tables.
                sure &= !objects.iter().any(|object| {
                    object
                        .properties
                        .iter()
                        .any(|(name, value)| &**name == "type" && &**value == "PARTITIONED TABLE")
                });
                if let Some(object) = objects.into_iter().find(|o| self.names(&o.name, &wanted)) {
                    path.push(Segment::new(kind, object.name));
                    let columns = self.list(&path, ObjectKind::Column)?;
                    return Some(columns.iter().map(|c| c.name.to_string()).collect());
                }
            }
        }
        // The databases find their catalog tables without a schema.
        let system = match self.grammar {
            Grammar::PostgreSql => wanted.starts_with("pg_"),
            Grammar::Sqlite => wanted.starts_with("sqlite_"),
            _ => false,
        };
        if sure && !system && wanted != "dual" {
            self.report(last, format!("Table {} not found", last.value));
        }
        None
    }

    fn cte(&self, name: &str) -> Option<Columns> {
        self.ctes
            .iter()
            .rev()
            .flatten()
            .find(|cte| cte.0 == name)
            .map(|cte| cte.1.clone())
    }

    fn source(&mut self, factor: &TableFactor, sources: &mut Vec<Source>, nesting: usize) {
        let named = |pass: &Self, alias: &Option<TableAlias>| {
            alias.as_ref().map(|alias| pass.fold(&alias.name))
        };
        let (name, columns, alias) = match factor {
            TableFactor::Table {
                name, alias, args, ..
            } => {
                let last = name.0.last().and_then(|part| part.as_ident());
                let columns = match (last, args) {
                    (Some(last), None) if name.0.len() == 1 => match self.cte(&self.fold(last)) {
                        Some(columns) => columns,
                        None => self.table(name),
                    },
                    (Some(_), None) => self.table(name),
                    // A function which returns rows.
                    _ => None,
                };
                let table = last.map(|last| self.fold(last)).unwrap_or_default();
                (named(self, alias).unwrap_or(table), columns, alias)
            }
            TableFactor::Derived {
                subquery, alias, ..
            } => {
                let columns = self.projected(subquery, nesting + 1);
                (named(self, alias).unwrap_or_default(), columns, alias)
            }
            TableFactor::NestedJoin {
                table_with_joins,
                alias: None,
            } => return self.joined(table_with_joins, sources, nesting),
            _ => {
                sources.push(Source {
                    name: String::new(),
                    columns: None,
                });
                return;
            }
        };
        let renamed = alias.as_ref().map(|alias| &alias.columns);
        let columns = match renamed {
            Some(renamed) if !renamed.is_empty() => columns.and_then(|mut columns| {
                if renamed.len() > columns.len() {
                    return None;
                }
                for (column, new) in columns.iter_mut().zip(renamed) {
                    *column = self.fold(&new.name);
                }
                Some(columns)
            }),
            _ => columns,
        };
        sources.push(Source { name, columns });
    }

    fn joined(&mut self, from: &TableWithJoins, sources: &mut Vec<Source>, nesting: usize) {
        self.source(&from.relation, sources, nesting);
        for join in &from.joins {
            self.source(&join.relation, sources, nesting);
        }
    }

    /// The names of the columns a query returns, without reporting anything twice: the query is
    /// visited on its own.
    fn projected(&mut self, query: &Query, nesting: usize) -> Columns {
        // A query with its own `WITH` would need the names of its CTEs here.
        if nesting > MAX_NESTING || query.with.is_some() {
            return None;
        }
        let reported = self.found.len();
        let columns = self.projected_body(&query.body, nesting);
        self.found.truncate(reported);
        columns
    }

    fn projected_body(&mut self, body: &SetExpr, nesting: usize) -> Columns {
        let select = match body {
            SetExpr::Select(select) => select,
            SetExpr::Query(query) => return self.projected(query, nesting + 1),
            SetExpr::SetOperation { left, .. } => return self.projected_body(left, nesting + 1),
            _ => return None,
        };
        let mut sources = Vec::new();
        for from in &select.from {
            self.joined(from, &mut sources, nesting);
        }
        let mut columns = Vec::new();
        for item in &select.projection {
            match item {
                SelectItem::ExprWithAlias { alias, .. } => columns.push(self.fold(alias)),
                SelectItem::UnnamedExpr(Expr::Identifier(ident)) => columns.push(self.fold(ident)),
                SelectItem::UnnamedExpr(Expr::CompoundIdentifier(parts)) => {
                    columns.push(self.fold(parts.last()?));
                }
                SelectItem::Wildcard(_) => {
                    for source in &sources {
                        columns.extend(source.columns.clone()?);
                    }
                }
                SelectItem::QualifiedWildcard(
                    SelectItemQualifiedWildcardKind::ObjectName(name),
                    _,
                ) => {
                    let name = self.fold(name.0.last()?.as_ident()?);
                    let source = sources.iter().find(|source| source.name == name)?;
                    columns.extend(source.columns.clone()?);
                }
                // The database makes up a name, such as the one of the function.
                _ => return None,
            }
        }
        Some(columns)
    }

    /// Whether every source of the statement has known columns.
    fn closed(&self) -> bool {
        self.frames
            .iter()
            .flat_map(|frame| &frame.sources)
            .all(|source| source.columns.is_some())
    }

    fn has_column(&self, source: &Source, name: &str) -> bool {
        source
            .columns
            .as_ref()
            .is_none_or(|columns| columns.iter().any(|c| self.names(c, name)))
    }

    fn column(&mut self, ident: &Ident) {
        // MySQL and SQLite read an unknown name in double quotes as a string.
        let string = ident.quote_style == Some('"')
            && matches!(self.grammar, Grammar::MySql | Grammar::Sqlite);
        let word = ident.value.to_lowercase();
        let constant = ident.quote_style.is_none()
            && (NOT_COLUMNS.contains(&word.as_str())
                || (self.grammar != Grammar::PostgreSql && DATE_PARTS.contains(&word.as_str()))
                || word.starts_with('@'));
        if self.frames.is_empty()
            || string
            || constant
            || self.parameters.contains(&ident.value)
            || !self.closed()
        {
            return;
        }
        let name = self.fold(ident);
        let known = self.frames.iter().any(|frame| {
            frame.aliases.contains(&name)
                // A whole row can be named by the name of its source.
                || frame.sources.iter().any(|s| s.name == name || self.has_column(s, &name))
        });
        if !known {
            self.report(ident, format!("Column {} not found", ident.value));
        }
    }

    fn qualified(&mut self, table: &Ident, column: &Ident) {
        if self.frames.is_empty() {
            return;
        }
        let name = self.fold(table);
        let wanted = self.fold(column);
        let system = NOT_COLUMNS.contains(&wanted.as_str());
        let source = self
            .frames
            .iter()
            .rev()
            .flat_map(|frame| &frame.sources)
            .find(|source| source.name == name);
        match source {
            Some(source) => {
                if !system && !self.has_column(source, &wanted) {
                    self.report(column, format!("Column {} not found", column.value));
                }
            }
            // It may be a field of a column of a composite type.
            None if self.closed() => {
                let field = self
                    .frames
                    .iter()
                    .flat_map(|frame| &frame.sources)
                    .any(|source| self.has_column(source, &name));
                // `excluded`, `new` and `old` name rows which no `FROM` lists.
                if !field && !["excluded", "new", "old"].contains(&name.as_str()) {
                    self.report(table, format!("Table {} not found", table.value));
                }
            }
            None => {}
        }
    }

    fn frame(&mut self, from: &[TableWithJoins]) -> Frame {
        let mut frame = Frame::default();
        for table in from {
            self.joined(table, &mut frame.sources, 0);
        }
        frame
    }

    /// The columns which `UPDATE` sets and `INSERT` lists.
    fn targets<'n>(&mut self, columns: &Columns, names: impl Iterator<Item = &'n ObjectName>) {
        let Some(columns) = columns else {
            return;
        };
        for name in names {
            let Some(ident) = name.0.last().and_then(|part| part.as_ident()) else {
                continue;
            };
            let wanted = self.fold(ident);
            if !columns.iter().any(|c| self.names(c, &wanted)) {
                self.report(ident, format!("Column {} not found", ident.value));
            }
        }
    }

    fn update(&mut self, update: &Update) {
        let mut frame = self.frame(std::slice::from_ref(&update.table));
        let target = frame.sources.first().and_then(|s| s.columns.clone());
        if let Some(UpdateTableFromKind::BeforeSet(from) | UpdateTableFromKind::AfterSet(from)) =
            &update.from
        {
            frame.sources.append(&mut self.frame(from).sources);
        }
        // MySQL sets columns of the joined tables as well.
        if update.table.joins.is_empty() {
            let names = update.assignments.iter().filter_map(|a| match &a.target {
                sqlparser::ast::AssignmentTarget::ColumnName(name) if name.0.len() == 1 => {
                    Some(name)
                }
                _ => None,
            });
            self.targets(&target, names);
        }
        self.frames.push(frame);
    }

    fn delete(&mut self, delete: &Delete) {
        let (FromTable::WithFromKeyword(from) | FromTable::WithoutKeyword(from)) = &delete.from;
        let mut frame = self.frame(from);
        if let Some(using) = &delete.using {
            frame.sources.append(&mut self.frame(using).sources);
        }
        self.frames.push(frame);
    }

    /// Only `ON CONFLICT` sees the target, so there is no frame without it.
    fn insert(&mut self, insert: &Insert) {
        let mut frame = Frame::default();
        if let TableObject::TableName(name) = &insert.table {
            let columns = self.table(name);
            self.targets(&columns, insert.columns.iter());
            if insert.on.is_some() {
                let alias = match &insert.table_alias {
                    Some(alias) => Some(self.fold(&alias.alias)),
                    None => name
                        .0
                        .last()
                        .and_then(|p| p.as_ident())
                        .map(|p| self.fold(p)),
                };
                frame.sources.push(Source {
                    name: alias.unwrap_or_default(),
                    columns,
                });
            }
        }
        if insert.on.is_some() {
            self.frames.push(frame);
        }
    }

    /// The names which `ORDER BY` may use besides those of the sources and the aliases; `None`
    /// when a column has a name which the database makes up in a way not known here.
    fn returned(&self, select: &Select) -> Option<Vec<String>> {
        let mut names = Vec::new();
        for item in &select.projection {
            let SelectItem::UnnamedExpr(expr) = item else {
                continue;
            };
            match expr {
                Expr::Identifier(_) | Expr::CompoundIdentifier(_) | Expr::Cast { .. } => {}
                Expr::Function(function) => {
                    names.push(self.fold(function.name.0.last()?.as_ident()?));
                }
                Expr::Case { .. } => names.push("case".to_owned()),
                Expr::Exists { .. } => names.push("exists".to_owned()),
                _ => return None,
            }
        }
        Some(names)
    }

    fn merge(&mut self, merge: &Merge) {
        let mut frame = Frame::default();
        self.source(&merge.table, &mut frame.sources, 0);
        let target = frame.sources.first().and_then(|s| s.columns.clone());
        self.source(&merge.source, &mut frame.sources, 0);
        for clause in &merge.clauses {
            match &clause.action {
                MergeAction::Insert(insert) => self.targets(&target, insert.columns.iter()),
                MergeAction::Update(MergeUpdateExpr {
                    kind: MergeUpdateKind::Set(assignments),
                    ..
                }) => {
                    let names = assignments.iter().filter_map(|a| match &a.target {
                        sqlparser::ast::AssignmentTarget::ColumnName(name) if name.0.len() == 1 => {
                            Some(name)
                        }
                        _ => None,
                    });
                    self.targets(&target, names);
                }
                _ => {}
            }
        }
        self.frames.push(frame);
    }

    /// A column which a statement of the schema names, unknown when the table has no such one.
    fn member(&mut self, columns: &[String], ident: &Ident) {
        let wanted = self.fold(ident);
        if !NOT_COLUMNS.contains(&wanted.as_str())
            && !columns.iter().any(|c| self.names(c, &wanted))
        {
            self.report(ident, format!("Column {} not found", ident.value));
        }
    }

    fn alter(&mut self, alter: &AlterTable) {
        if alter.if_exists {
            return;
        }
        let Some(mut columns) = self.table(&alter.name) else {
            return;
        };
        // The operations of one statement see what those before them did.
        for operation in &alter.operations {
            match operation {
                AlterTableOperation::AddColumn { column_def, .. } => {
                    columns.push(self.fold(&column_def.name));
                }
                AlterTableOperation::DropColumn {
                    column_names,
                    if_exists: false,
                    ..
                } => {
                    for name in column_names {
                        self.member(&columns, name);
                    }
                }
                AlterTableOperation::AlterColumn { column_name, .. } => {
                    self.member(&columns, column_name);
                }
                AlterTableOperation::RenameColumn {
                    old_column_name,
                    new_column_name,
                } => {
                    self.member(&columns, old_column_name);
                    columns.push(self.fold(new_column_name));
                }
                _ => {}
            }
        }
    }

    fn index(&mut self, index: &CreateIndex) {
        let Some(columns) = self.table(&index.table_name) else {
            return;
        };
        for column in &index.columns {
            if let Expr::Identifier(ident) = &column.column.expr {
                self.member(&columns, ident);
            }
        }
    }

    fn remember(&mut self, statement: &Statement) {
        let name = match statement {
            Statement::CreateTable(create) => &create.name,
            Statement::CreateView(create) => &create.name,
            _ => return,
        };
        if let Some(ident) = name.0.last().and_then(|part| part.as_ident()) {
            let name = self.fold(ident);
            self.created.insert(name);
        }
    }
}

impl Visitor for Pass<'_> {
    type Break = ();

    fn pre_visit_query(&mut self, query: &Query) -> ControlFlow<()> {
        self.plain.push(matches!(*query.body, SetExpr::Select(_)));
        self.ctes.push(Vec::new());
        for cte in query.with.iter().flat_map(|with| &with.cte_tables) {
            let name = self.fold(&cte.alias.name);
            let level = self.ctes.len() - 1;
            // A recursive CTE reads itself.
            self.ctes[level].push((name, None));
            let columns = if cte.alias.columns.is_empty() {
                self.projected(&cte.query, 1)
            } else {
                Some(
                    cte.alias
                        .columns
                        .iter()
                        .map(|c| self.fold(&c.name))
                        .collect(),
                )
            };
            if let Some(last) = self.ctes[level].last_mut() {
                last.1 = columns;
            }
        }
        ControlFlow::Continue(())
    }

    fn post_visit_query(&mut self, _: &Query) -> ControlFlow<()> {
        self.ctes.pop();
        self.plain.pop();
        ControlFlow::Continue(())
    }

    fn pre_visit_select(&mut self, select: &Select) -> ControlFlow<()> {
        let mut frame = self.frame(&select.from);
        frame.aliases = select
            .projection
            .iter()
            .filter_map(|item| match item {
                SelectItem::ExprWithAlias { alias, .. } => Some(self.fold(alias)),
                _ => None,
            })
            .collect();
        self.frames.push(frame);
        ControlFlow::Continue(())
    }

    fn post_visit_select(&mut self, select: &Select) -> ControlFlow<()> {
        let names = self.returned(select);
        self.selected = self.frames.pop().map(|frame| (frame, names));
        ControlFlow::Continue(())
    }

    // `ORDER BY` follows the select it orders and may name what that returns. After `UNION` and
    // the like, or with a column whose name the database makes up, it is not checked.
    fn pre_visit_order_by(&mut self, _: &OrderBy) -> ControlFlow<()> {
        let select = self.selected.take();
        let checked = match select {
            Some((mut frame, Some(names))) if self.plain.last() == Some(&true) => {
                frame.aliases.extend(names);
                self.frames.push(frame);
                true
            }
            _ => false,
        };
        self.ordering += usize::from(!checked);
        self.ordered.push(checked);
        ControlFlow::Continue(())
    }

    fn post_visit_order_by(&mut self, _: &OrderBy) -> ControlFlow<()> {
        if self.ordered.pop() == Some(true) {
            self.frames.pop();
        } else {
            self.ordering -= 1;
        }
        ControlFlow::Continue(())
    }

    fn pre_visit_statement(&mut self, statement: &Statement) -> ControlFlow<()> {
        match statement {
            Statement::Update(update) => self.update(update),
            Statement::Delete(delete) => self.delete(delete),
            Statement::Insert(insert) => self.insert(insert),
            Statement::Merge(merge) => self.merge(merge),
            Statement::AlterTable(alter) => self.alter(alter),
            Statement::CreateIndex(index) => self.index(index),
            Statement::Drop {
                if_exists: false,
                names,
                ..
            } => {
                for name in names {
                    self.table(name);
                }
            }
            Statement::Truncate(truncate) if !truncate.if_exists => {
                for target in &truncate.table_names {
                    self.table(&target.name);
                }
            }
            _ => {}
        }
        ControlFlow::Continue(())
    }

    fn post_visit_statement(&mut self, statement: &Statement) -> ControlFlow<()> {
        match statement {
            Statement::Update(_) | Statement::Delete(_) | Statement::Merge(_) => {
                self.frames.pop();
            }
            Statement::Insert(insert) if insert.on.is_some() => {
                self.frames.pop();
            }
            _ => {}
        }
        ControlFlow::Continue(())
    }

    fn pre_visit_expr(&mut self, expr: &Expr) -> ControlFlow<()> {
        if self.ordering == 0 {
            match expr {
                Expr::Identifier(ident) => self.column(ident),
                Expr::CompoundIdentifier(parts) => {
                    if let [table, column] = &parts[..] {
                        self.qualified(table, column);
                    }
                }
                _ => {}
            }
        }
        ControlFlow::Continue(())
    }
}
