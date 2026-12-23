//! Writing names and texts into SQL, and the search path. The worker binds no parameters.

use std::time::Duration;

use bobr_catalog::ObjectKind;
use bobr_core::{Error, ErrorCode};
use bobr_jdbc::supervisor::{Session, Supervisor};

use super::rows;

/// A string literal. The `E` form reads the same whatever `standard_conforming_strings` says.
/// PostgreSQL has no NUL in texts; one is dropped.
pub fn literal(text: &str) -> String {
    let escaped = text
        .replace('\0', "")
        .replace('\\', "\\\\")
        .replace('\'', "''");
    format!("E'{escaped}'")
}

/// A name which keeps its case and may be a reserved word.
pub fn quote_identifier(name: &str) -> String {
    format!("\"{}\"", name.replace('\0', "").replace('"', "\"\""))
}

fn run(
    worker: &Supervisor,
    session: Session,
    sql: String,
    timeout: Duration,
) -> Result<rows::Rows, Error> {
    rows::run(worker, session, sql, timeout).map_err(super::plan::error_of)
}

/// The schemas in which the session looks up unqualified names, first one first.
pub fn search_path(
    worker: &Supervisor,
    session: Session,
    timeout: Duration,
) -> Result<Vec<String>, Error> {
    let sql = "select s from unnest(current_schemas(false)) with ordinality as t(s, n) order by n";
    let found = run(worker, session, sql.to_owned(), timeout)?;
    Ok(found
        .rows
        .iter()
        .filter_map(|row| rows::text(row.first()?))
        .collect())
}

/// The object which a name written in a statement means to the session: a relation, a function
/// or a schema. `parts` are as written, up to the one which was asked about.
pub fn find_object(
    worker: &Supervisor,
    session: Session,
    parts: &[String],
    timeout: Duration,
) -> Result<Option<(ObjectKind, String, String)>, Error> {
    // A name may end with a column, and no server takes a name with a database before it
    let end = parts.len();
    let windows = [
        (end.saturating_sub(2), end),
        (end.saturating_sub(3), end.saturating_sub(1)),
    ];
    for (from, to) in windows {
        if from == to {
            continue;
        }
        let name = literal(&parts[from..to].join("."));
        let sql = format!(
            "select c.relkind::text, n.nspname, c.relname from pg_catalog.pg_class c \
             join pg_catalog.pg_namespace n on n.oid = c.relnamespace \
             where c.oid = pg_catalog.to_regclass({name}) \
             union all select case p.prokind when 'a' then 'a' else 'F' end, n.nspname, \
             p.proname from pg_catalog.pg_proc p \
             join pg_catalog.pg_namespace n on n.oid = p.pronamespace, \
             pg_catalog.parse_ident({name}) i where p.proname = i[pg_catalog.array_length(i, 1)] \
             and case pg_catalog.array_length(i, 1) when 1 then \
             pg_catalog.pg_function_is_visible(p.oid) else n.nspname = i[1] end \
             union all select 's', '', nspname from pg_catalog.pg_namespace \
             where oid = pg_catalog.to_regnamespace(case \
             pg_catalog.array_length(pg_catalog.parse_ident({name}), 1) when 1 then {name} end) \
             limit 1"
        );
        let found = run(worker, session, sql, timeout)?;
        let Some(row) = found.rows.first() else {
            continue;
        };
        let text = |at: usize| row.get(at).and_then(rows::text);
        let (Some(kind), Some(schema), Some(name)) = (text(0), text(1), text(2)) else {
            continue;
        };
        let kind = match kind.as_str() {
            "r" | "p" => ObjectKind::Table,
            "f" => ObjectKind::ForeignTable,
            "v" | "m" => ObjectKind::View,
            "S" => ObjectKind::Sequence,
            "F" => ObjectKind::Procedure,
            "a" => ObjectKind::Aggregate,
            "s" => ObjectKind::Schema,
            // indexes and composite types have no window of their own here
            _ => continue,
        };
        return Ok(Some((kind, schema, name)));
    }
    Ok(None)
}

pub fn set_search_path(
    worker: &Supervisor,
    session: Session,
    schemas: &[&str],
    timeout: Duration,
) -> Result<(), Error> {
    if schemas.is_empty() {
        return Err(Error::new(
            ErrorCode::InvalidArgument,
            "The search path needs a schema",
        ));
    }
    let list: Vec<String> = schemas.iter().map(|name| quote_identifier(name)).collect();
    let sql = format!("set search_path to {}", list.join(", "));
    run(worker, session, sql, timeout).map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quotes_hold_what_would_end_them() {
        assert_eq!(literal("a'b\\c"), "E'a''b\\\\c'");
        assert_eq!(quote_identifier("A\"b"), "\"A\"\"b\"");
    }
}
