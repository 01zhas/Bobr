//! "Generate SQL": the statements `org.jkiss.dbeaver.model.sql.generator` writes, for the
//! objects chosen in the navigator.

use std::time::Duration;

use bobr_data::changes::Target;
use bobr_jdbc::supervisor::{Session, Supervisor};
use bobr_providers::pg;
use bobr_sql::generate as sql;

use crate::objects::ObjectRef;
use crate::objects::pg::PgSource;

const TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Generate {
    Select,
    /// One `SELECT` with `IN` for several rows of a result.
    SelectIn,
    Insert,
    Update,
    Delete,
    Merge,
    Join,
    InnerJoin,
    Call,
    /// `CHECK` with the extension plpgsql_check.
    Check,
    Ddl,
}

/// The script for the objects, which all belong to the database of `session`.
pub(crate) fn script(
    what: Generate,
    objects: &[ObjectRef],
    worker: &std::sync::Arc<Supervisor>,
    session: Session,
) -> Result<String, String> {
    let failed = |error: bobr_core::Error| error.to_string();
    let source = PgSource::new(worker.clone(), session, TIMEOUT);
    match what {
        Generate::Ddl => {
            let scripts: Result<Vec<String>, String> = objects
                .iter()
                .map(|o| {
                    pg::ddl(worker, session, o.kind, &o.schema, &o.name, TIMEOUT).map_err(failed)
                })
                .collect();
            Ok(scripts?.join("\n"))
        }
        Generate::Call | Generate::Check => {
            let query = match what {
                Generate::Call => pg::generate::call_query,
                _ => pg::generate::check_query,
            };
            let mut calls = Vec::new();
            for o in objects {
                let rows = source.rows(query(&o.schema, &o.name)).map_err(failed)?;
                calls.extend(rows.into_iter().filter_map(|row| row.into_iter().next()));
            }
            Ok(calls.join("\n"))
        }
        _ => {
            let wanted: Vec<(String, String)> = objects
                .iter()
                .map(|o| (o.schema.clone(), o.name.clone()))
                .collect();
            let rows = source.rows(pg::generate::query(&wanted)).map_err(failed)?;
            let tables = pg::generate::read(&wanted, &rows);
            let reserved = |word: &str| {
                let quoted = bobr_sql::quote(bobr_sql::Dialect::PostgreSql, word);
                quoted != word
            };
            Ok(match what {
                Generate::Select => sql::select(&tables),
                Generate::Insert => sql::insert(&tables),
                Generate::Update => sql::update(&tables),
                Generate::Delete => sql::delete(&tables),
                Generate::Merge => sql::merge(&tables),
                Generate::Join => sql::join(&tables, false, reserved),
                _ => sql::join(&tables, true, reserved),
            })
        }
    }
}

/// The script for rows of a result of `written`, a table as the query names it. `target` is
/// that table as the database has it, when it has a primary key which the result shows.
/// `values` hold a literal for each of the `shown` columns.
pub(crate) fn rows(
    what: Generate,
    written: &str,
    target: Option<&Target>,
    columns: &[(String, String)],
    shown: &[usize],
    values: Vec<Vec<Option<String>>>,
) -> String {
    let quote = |name: &str| bobr_sql::quote(bobr_sql::Dialect::PostgreSql, name);
    let table = match target {
        Some(target) => match &target.schema {
            Some(schema) => format!("{}.{}", quote(schema), quote(&target.table)),
            None => quote(&target.table),
        },
        None => written.to_owned(),
    };
    // A key with a hidden column does not identify the rows shown
    let key: Option<Vec<usize>> = target.and_then(|target| {
        target
            .key
            .iter()
            .map(|column| shown.iter().position(|shown| shown == column))
            .collect()
    });
    let rows = sql::Rows {
        table,
        columns: shown.iter().map(|&i| quote(&columns[i].0)).collect(),
        key: key.unwrap_or_default(),
        rows: values,
    };
    match what {
        Generate::Select => rows.select(),
        Generate::SelectIn => rows.select_many(),
        Generate::Insert => rows.insert(),
        Generate::Update => rows.update(),
        _ => rows.delete(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_are_named_by_the_shown_key() {
        let columns = [
            ("id".to_owned(), String::new()),
            ("A b".to_owned(), String::new()),
        ];
        let target = Target {
            schema: Some("public".to_owned()),
            table: "t".to_owned(),
            columns: Vec::new(),
            key: vec![0],
        };
        let values = vec![vec![Some("'x'".to_owned()), Some("1".to_owned())]];
        assert_eq!(
            rows(
                Generate::Delete,
                "t",
                Some(&target),
                &columns,
                &[1, 0],
                values.clone()
            ),
            "DELETE FROM public.t\nWHERE id=1;"
        );
        assert_eq!(
            rows(
                Generate::Delete,
                "t",
                Some(&target),
                &columns,
                &[1],
                vec![vec![None]]
            ),
            "DELETE FROM public.t\nWHERE \"A b\" IS NULL;"
        );
    }
}
