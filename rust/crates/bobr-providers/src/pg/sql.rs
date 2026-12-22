//! Writing names and texts into SQL, and the search path. The worker binds no parameters.

use std::time::Duration;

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
