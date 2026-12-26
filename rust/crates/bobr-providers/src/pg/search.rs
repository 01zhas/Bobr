//! The two searches of `ui.search`: objects by name in the system catalogs, and a value in the
//! rows of tables.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use bobr_catalog::{Answer, ObjectKind};
use bobr_core::{Error, ErrorCode};
use bobr_jdbc::supervisor::{Session, Supervisor};

use super::{literal, quote_identifier, rows};

/// How the mask is compared with a name.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Match {
    StartsWith,
    #[default]
    Contains,
    /// The mask is a pattern of `LIKE`.
    Like,
}

/// The kinds of objects which [`objects`] can find.
pub const KINDS: [ObjectKind; 6] = [
    ObjectKind::Table,
    ObjectKind::Column,
    ObjectKind::Key,
    ObjectKind::Procedure,
    ObjectKind::Schema,
    ObjectKind::DataType,
];

#[derive(Clone, Debug)]
pub struct ObjectQuery {
    pub mask: String,
    pub matching: Match,
    pub case_sensitive: bool,
    /// Also find the mask in comments.
    pub comments: bool,
    /// Also find the mask in the source of views, functions and constraints.
    pub definitions: bool,
    pub kinds: Vec<ObjectKind>,
    /// Only this schema.
    pub schema: Option<String>,
    pub max: usize,
}

/// One object which was found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    pub kind: ObjectKind,
    /// Empty for a schema.
    pub schema: String,
    /// The table of a column or a constraint.
    pub parent: Option<(ObjectKind, String)>,
    pub name: String,
}

fn escaped(mask: &str) -> String {
    mask.replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
}

fn pattern(mask: &str, matching: Match) -> String {
    match matching {
        Match::StartsWith => format!("{}%", escaped(mask)),
        Match::Contains => format!("%{}%", escaped(mask)),
        Match::Like => mask.to_owned(),
    }
}

fn like(case_sensitive: bool) -> &'static str {
    if case_sensitive { "like" } else { "ilike" }
}

fn relation_kind(relkind: &str) -> ObjectKind {
    match relkind {
        "v" | "m" => ObjectKind::View,
        "f" => ObjectKind::ForeignTable,
        _ => ObjectKind::Table,
    }
}

/// The statement which finds objects of one kind: relkind or prokind, schema, parent, its
/// relkind and name.
fn statement(query: &ObjectQuery, kind: ObjectKind, limit: usize) -> Option<String> {
    let test = |column: &str| {
        let mask = literal(&pattern(&query.mask, query.matching));
        format!("{column} {} {mask}", like(query.case_sensitive))
    };
    // The source is searched for the text anywhere, whatever the match of names says
    let source = |column: &str| {
        let mask = literal(&pattern(&query.mask, Match::Contains));
        format!("{column} {} {mask}", like(query.case_sensitive))
    };
    let matches = |name: &str, comment: &str, definition: Option<&str>| {
        let mut any = vec![test(name)];
        if query.comments {
            any.push(source(comment));
        }
        if let Some(definition) = definition.filter(|_| query.definitions) {
            any.push(source(definition));
        }
        any.join(" or ")
    };
    let schema = |column: &str| {
        let chosen = query
            .schema
            .as_ref()
            .map(|schema| format!(" and {column} = {}", literal(schema)));
        format!(
            "{column} !~ '^pg_(toast|temp)'{}",
            chosen.unwrap_or_default()
        )
    };
    let relations = "('r','p','v','m','f')";
    let (select, from, filter) = match kind {
        ObjectKind::Table => (
            "c.relkind::text, n.nspname, '', '', c.relname",
            "pg_catalog.pg_class c join pg_catalog.pg_namespace n on n.oid = c.relnamespace",
            format!(
                "c.relkind in {relations} and {} and ({})",
                schema("n.nspname"),
                matches(
                    "c.relname",
                    "pg_catalog.obj_description(c.oid, 'pg_class')",
                    Some(
                        "case when c.relkind in ('v','m') then pg_catalog.pg_get_viewdef(c.oid) end"
                    ),
                ),
            ),
        ),
        ObjectKind::Column => (
            "'', n.nspname, c.relname, c.relkind::text, a.attname",
            "pg_catalog.pg_attribute a join pg_catalog.pg_class c on c.oid = a.attrelid \
             join pg_catalog.pg_namespace n on n.oid = c.relnamespace",
            format!(
                "c.relkind in {relations} and a.attnum > 0 and not a.attisdropped and {} and ({})",
                schema("n.nspname"),
                matches(
                    "a.attname",
                    "pg_catalog.col_description(c.oid, a.attnum)",
                    None
                ),
            ),
        ),
        ObjectKind::Key => (
            "'', n.nspname, c.relname, c.relkind::text, o.conname",
            "pg_catalog.pg_constraint o join pg_catalog.pg_class c on c.oid = o.conrelid \
             join pg_catalog.pg_namespace n on n.oid = c.relnamespace",
            format!(
                "{} and ({})",
                schema("n.nspname"),
                matches(
                    "o.conname",
                    "pg_catalog.obj_description(o.oid, 'pg_constraint')",
                    Some("pg_catalog.pg_get_constraintdef(o.oid)"),
                ),
            ),
        ),
        ObjectKind::Procedure => (
            "p.prokind::text, n.nspname, '', '', p.proname",
            "pg_catalog.pg_proc p join pg_catalog.pg_namespace n on n.oid = p.pronamespace",
            format!(
                "{} and ({})",
                schema("n.nspname"),
                matches(
                    "p.proname",
                    "pg_catalog.obj_description(p.oid, 'pg_proc')",
                    Some("p.prosrc"),
                ),
            ),
        ),
        ObjectKind::Schema => (
            "'', '', '', '', n.nspname",
            "pg_catalog.pg_namespace n",
            format!(
                "{} and ({})",
                schema("n.nspname"),
                matches(
                    "n.nspname",
                    "pg_catalog.obj_description(n.oid, 'pg_namespace')",
                    None
                ),
            ),
        ),
        ObjectKind::DataType => (
            "'', n.nspname, '', '', t.typname",
            "pg_catalog.pg_type t join pg_catalog.pg_namespace n on n.oid = t.typnamespace",
            // neither the arrays of other types nor the row types of tables
            format!(
                "t.typelem = 0 and (t.typrelid = 0 or (select c.relkind from \
                 pg_catalog.pg_class c where c.oid = t.typrelid) = 'c') and {} and ({})",
                schema("n.nspname"),
                matches(
                    "t.typname",
                    "pg_catalog.obj_description(t.oid, 'pg_type')",
                    None
                ),
            ),
        ),
        _ => return None,
    };
    Some(format!(
        "select {select} from {from} where {filter} order by 5, 2, 3 limit {limit}"
    ))
}

fn error(answer: Answer) -> Error {
    match answer {
        Answer::Failed(error) | Answer::Denied(error) => error,
        _ => Error::new(ErrorCode::Database, "The search failed"),
    }
}

/// The objects of the database of the session whose name matches, at most `query.max`, kind
/// after kind.
pub fn objects(
    worker: &Supervisor,
    session: Session,
    query: &ObjectQuery,
    cancel: &AtomicBool,
    timeout: Duration,
) -> Result<Vec<Found>, Error> {
    let mut found = Vec::new();
    for &kind in &query.kinds {
        let left = query.max.saturating_sub(found.len());
        if left == 0 || cancel.load(Ordering::Relaxed) {
            break;
        }
        let Some(sql) = statement(query, kind, left) else {
            continue;
        };
        let read = rows::run_until(worker, session, sql, timeout, cancel).map_err(error)?;
        for row in &read.rows {
            let text = |at: usize| row.get(at).and_then(rows::text).unwrap_or_default();
            let kind = match (kind, text(0).as_str()) {
                (ObjectKind::Table, relkind) => relation_kind(relkind),
                (ObjectKind::Procedure, "a") => ObjectKind::Aggregate,
                _ => kind,
            };
            let parent = text(2);
            found.push(Found {
                kind,
                schema: text(1),
                parent: (!parent.is_empty()).then(|| (relation_kind(&text(3)), parent)),
                name: text(4),
            });
        }
    }
    Ok(found)
}

/// What a search can be narrowed to: the schemas of the database of the session and the other
/// databases of the server.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Sources {
    pub schemas: Vec<String>,
    pub databases: Vec<String>,
}

pub fn sources(worker: &Supervisor, session: Session, timeout: Duration) -> Result<Sources, Error> {
    let sql = "select 's', nspname from pg_catalog.pg_namespace \
               where nspname <> 'information_schema' and nspname !~ '^pg_' \
               union all select 'd', datname from pg_catalog.pg_database \
               where datallowconn and not datistemplate \
               and datname <> pg_catalog.current_database() order by 1, 2";
    let never = AtomicBool::new(false);
    let read = rows::run_until(worker, session, sql.to_owned(), timeout, &never).map_err(error)?;
    let mut found = Sources::default();
    for row in &read.rows {
        let text = |at: usize| row.get(at).and_then(rows::text).unwrap_or_default();
        match text(0).as_str() {
            "d" => found.databases.push(text(1)),
            _ => found.schemas.push(text(1)),
        }
    }
    Ok(found)
}

/// A search for a value in the rows of the tables of one schema.
#[derive(Clone, Debug)]
pub struct DataQuery {
    pub text: String,
    /// Empty for every schema but those of the system.
    pub schema: String,
    /// Only these tables of the schema; all when empty.
    pub tables: Vec<String>,
    pub case_sensitive: bool,
    /// Only columns which an index starts with or holds.
    pub indexed_only: bool,
    pub numbers: bool,
    /// JSON, XML and binary columns.
    pub lobs: bool,
    pub foreign: bool,
    /// The rows of one table are counted up to this many.
    pub max_rows: u64,
}

/// The rows of one table which hold the value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TableHits {
    pub schema: String,
    pub table: String,
    pub kind: ObjectKind,
    pub rows: u64,
    /// The statement which shows them.
    pub sql: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DataOutcome {
    pub searched: usize,
    /// Tables which could not be searched, with the reason; the others still were.
    pub failed: Vec<(String, String)>,
}

fn is_number(text: &str) -> bool {
    text.bytes()
        .all(|b| b.is_ascii_digit() || b"+-.eE".contains(&b))
        && text.parse::<f64>().is_ok_and(f64::is_finite)
}

fn is_uuid(text: &str) -> bool {
    let groups: Vec<&str> = text.split('-').collect();
    groups.iter().map(|g| g.len()).eq([8, 4, 4, 4, 12])
        && groups
            .iter()
            .all(|g| g.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// The condition for one column, by the category and the name of its base type; `None` when
/// the column is not searched for this text.
fn condition(query: &DataQuery, column: &str, category: &str, name: &str) -> Option<String> {
    let column = quote_identifier(column);
    let text = &query.text;
    // As in DBeaver the text goes into the pattern as it is, so its own wildcards work
    let pattern = || {
        let mask = literal(&format!("%{text}%"));
        format!("{} {mask}", like(query.case_sensitive))
    };
    match (category, name) {
        ("B", _) => None,
        (_, "int2" | "int4" | "int8" | "float4" | "float8" | "numeric") => {
            // The digits are checked, so they stand in the statement as a number
            (query.numbers && is_number(text)).then(|| format!("{column} = {text}"))
        }
        (_, "json" | "jsonb" | "xml" | "bytea") => {
            query.lobs.then(|| format!("{column}::text {}", pattern()))
        }
        ("S", _) => Some(format!("{column} {}", pattern())),
        ("E", _) => Some(format!("{column}::text {}", pattern())),
        (_, "uuid") => is_uuid(text).then(|| format!("{column} = {}", literal(text))),
        _ => None,
    }
}

/// Looks through one table after the other; each which holds the value goes to `hit`. A table
/// which fails is reported and the search goes on.
pub fn data(
    worker: &Supervisor,
    session: Session,
    query: &DataQuery,
    cancel: &AtomicBool,
    timeout: Duration,
    hit: &mut dyn FnMut(TableHits),
) -> Result<DataOutcome, Error> {
    let foreign = if query.foreign { ",'f'" } else { "" };
    let schemas = match query.schema.as_str() {
        "" => "n.nspname <> 'information_schema' and n.nspname !~ '^pg_'".to_owned(),
        schema => format!("n.nspname = {}", literal(schema)),
    };
    let columns = format!(
        "select c.relname, c.relkind::text, a.attname, t.typcategory::text, t.typname, \
         exists(select from pg_catalog.pg_index i where i.indrelid = c.oid \
         and a.attnum = any(i.indkey)), n.nspname \
         from pg_catalog.pg_class c \
         join pg_catalog.pg_namespace n on n.oid = c.relnamespace \
         join pg_catalog.pg_attribute a on a.attrelid = c.oid and a.attnum > 0 \
         and not a.attisdropped \
         join pg_catalog.pg_type d on d.oid = a.atttypid \
         join pg_catalog.pg_type t on t.oid = \
         case when d.typbasetype = 0 then d.oid else d.typbasetype end \
         where {schemas} and c.relkind in ('r','p','v','m'{foreign}) \
         order by n.nspname, c.relname, a.attnum"
    );
    let read = rows::run_until(worker, session, columns, timeout, cancel).map_err(error)?;
    let mut tables: Vec<(String, String, ObjectKind, Vec<String>)> = Vec::new();
    for row in &read.rows {
        let text = |at: usize| row.get(at).and_then(rows::text).unwrap_or_default();
        let (schema, table) = (text(6), text(0));
        if !query.tables.is_empty() && !query.tables.contains(&table) {
            continue;
        }
        if tables
            .last()
            .is_none_or(|(of, last, ..)| (of, last) != (&schema, &table))
        {
            tables.push((schema, table, relation_kind(&text(1)), Vec::new()));
        }
        if query.indexed_only && text(5) != "true" {
            continue;
        }
        let test = condition(query, &text(2), &text(3), &text(4));
        if let (Some(test), Some((.., tests))) = (test, tables.last_mut()) {
            tests.push(test);
        }
    }
    let mut outcome = DataOutcome::default();
    for (schema, table, kind, tests) in tables {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        if tests.is_empty() {
            continue;
        }
        let name = format!("{}.{}", quote_identifier(&schema), quote_identifier(&table));
        let filter = tests.join("\n   or ");
        let max = query.max_rows.max(1);
        let count = format!(
            "select count(*) from (select 1 from {name} where {filter} limit {max}) as found"
        );
        match rows::run_until(worker, session, count, timeout, cancel) {
            Ok(read) => {
                outcome.searched += 1;
                let cell = read.rows.first().and_then(|row| row.first());
                let rows = cell.and_then(rows::text).and_then(|n| n.parse().ok());
                if let Some(rows @ 1..) = rows {
                    let sql = format!("select * from {name}\nwhere {filter};\n");
                    hit(TableHits {
                        schema,
                        table,
                        kind,
                        rows,
                        sql,
                    });
                }
            }
            // a canceled statement is the end of the search and no fault of the table
            Err(_) if cancel.load(Ordering::Relaxed) => break,
            Err(answer) => {
                let name = format!("{schema}.{table}");
                outcome.failed.push((name, error(answer).report()));
            }
        }
    }
    Ok(outcome)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn query(text: &str) -> DataQuery {
        DataQuery {
            text: text.into(),
            schema: "s".into(),
            tables: Vec::new(),
            case_sensitive: false,
            indexed_only: false,
            numbers: true,
            lobs: false,
            foreign: false,
            max_rows: 10,
        }
    }

    #[test]
    fn a_text_is_compared_only_with_columns_which_can_hold_it() {
        let test =
            |text: &str, category: &str, name: &str| condition(&query(text), "c", category, name);
        assert_eq!(
            test("a'b", "S", "text"),
            Some("\"c\" ilike E'%a''b%'".into())
        );
        assert_eq!(test("12", "N", "int4"), Some("\"c\" = 12".into()));
        assert_eq!(test("1; drop", "N", "int4"), None);
        assert_eq!(test("nan", "N", "float8"), None);
        assert_eq!(test("x", "U", "uuid"), None);
        assert_eq!(test("x", "U", "json"), None);
        assert_eq!(test("true", "B", "bool"), None);
    }

    #[test]
    fn a_mask_keeps_its_wildcards_only_as_a_pattern() {
        assert_eq!(pattern("a_%", Match::StartsWith), "a\\_\\%%");
        assert_eq!(pattern("a_%", Match::Like), "a_%");
    }
}
