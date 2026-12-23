//! Writing the edited rows of a result to its table. Only a result of one PostgreSQL table with
//! the plain names of its columns can be written: then a column of the result is a column of the
//! table. Rows are found by the primary key.

use bobr_data::changes::{self, ColumnTarget, Dialect, Target};
use bobr_data::{Table, Value};
use bobr_jdbc::apply::{Saved, save};
use bobr_jdbc::execution::Event;
use bobr_jdbc::script::Connection as Statements;
use bobr_sql::analysis::{Grammar, parse};
use bobr_sql::ast::{Expr, GroupByExpr, ObjectName, SelectItem, SetExpr, Statement, TableFactor};
use bobr_sql::script::Outcome;

/// The table of `sql` as written there, when its rows are rows of that table.
pub(crate) fn source_table(sql: &str) -> Option<String> {
    let statements = parse(Grammar::PostgreSql, sql).ok()??;
    let [Statement::Query(query)] = statements.as_slice() else {
        return None;
    };
    let SetExpr::Select(select) = query.body.as_ref() else {
        return None;
    };
    let plain = |item: &SelectItem| {
        matches!(
            item,
            SelectItem::Wildcard(_)
                | SelectItem::UnnamedExpr(Expr::Identifier(_) | Expr::CompoundIdentifier(_))
        )
    };
    let grouped = !matches!(&select.group_by, GroupByExpr::Expressions(by, _) if by.is_empty());
    if query.with.is_some() || select.distinct.is_some() || grouped {
        return None;
    }
    let [from] = select.from.as_slice() else {
        return None;
    };
    if !from.joins.is_empty() || !select.projection.iter().all(plain) {
        return None;
    }
    match &from.relation {
        TableFactor::Table {
            name, args: None, ..
        } => Some(written(name)),
        _ => None,
    }
}

fn written(name: &ObjectName) -> String {
    name.to_string()
}

/// Schema, name and the columns of the primary key, one row for each column. A view and a table
/// without a primary key give no rows.
fn key_query(table: &str) -> Option<String> {
    let table = changes::literal(&Value::Text(table.to_owned()), Dialect::Postgres)?;
    Some(format!(
        "SELECT n.nspname, c.relname, a.attname \
         FROM pg_catalog.pg_index i \
         JOIN pg_catalog.pg_class c ON c.oid = i.indrelid \
         JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
         JOIN pg_catalog.pg_attribute a ON a.attrelid = c.oid AND a.attnum = ANY (i.indkey) \
         WHERE i.indisprimary AND i.indrelid = pg_catalog.to_regclass({table})"
    ))
}

/// Asks the database for the table and its key. The error is for the user.
pub(super) fn target(
    connection: &mut Statements<'_>,
    table: &str,
    columns: &[(String, String)],
    cancelled: &dyn Fn() -> bool,
) -> Result<Option<Target>, String> {
    let Some(sql) = key_query(table) else {
        return Ok(None);
    };
    let mut rows = Vec::new();
    let outcome = connection.execute(&sql, cancelled, &mut |event| {
        if let Event::Rows(page) = event {
            rows.extend(page);
        }
    });
    match outcome {
        Outcome::Completed { .. } => {}
        Outcome::Failed(failure) => return Err(failure.message),
        Outcome::Unknown(message) => return Err(message),
        Outcome::Canceled => return Err(String::new()),
    }
    let text = |value: &Value| match value {
        Value::Text(text) => Some(text.clone()),
        _ => None,
    };
    let Some(first) = rows.first() else {
        return Ok(None);
    };
    let (Some(schema), Some(name)) = (text(&first[0]), text(&first[1])) else {
        return Ok(None);
    };
    let mut key = Vec::new();
    for row in &rows {
        // A part of the key which the result does not show leaves the rows unnamed
        let at = columns
            .iter()
            .position(|(column, _)| Some(column) == text(&row[2]).as_ref());
        let Some(at) = at else {
            return Ok(None);
        };
        key.push(at);
    }
    Ok(Some(Target {
        schema: Some(schema),
        table: name,
        columns: columns
            .iter()
            .map(|(name, type_name)| ColumnTarget {
                name: name.clone(),
                comparable: changes::comparable(type_name),
            })
            .collect(),
        key,
    }))
}

/// The statements of the changes, or why there are none.
pub(super) fn plan(table: &Table, target: &Target) -> Result<Vec<bobr_data::changes::Dml>, String> {
    changes::plan(table, target, Dialect::Postgres).map_err(|r| format!("{r:?}"))
}

/// Writes them and says why it did not.
pub(super) fn write(
    connection: &mut Statements<'_>,
    statements: &[bobr_data::changes::Dml],
    manual_commit: bool,
    cancelled: &dyn Fn() -> bool,
) -> Result<(), String> {
    match save(connection, statements, manual_commit, cancelled) {
        Saved::All => Ok(()),
        Saved::Nothing { index, reason } => Err(format!("{}: {reason:?}", index + 1)),
        Saved::Unknown(message) => Err(message),
    }
}

#[cfg(test)]
mod tests {
    use super::source_table;

    #[test]
    fn only_rows_of_one_table_can_be_written() {
        for (sql, table) in [
            ("select * from t", "t"),
            (
                "SELECT id, v FROM s.\"T\" WHERE id > 1 ORDER BY v LIMIT 5",
                "s.\"T\"",
            ),
        ] {
            assert_eq!(source_table(sql).as_deref(), Some(table), "{sql}");
        }
        for sql in [
            "select id as v, v as id from t",
            "select count(*) from t",
            "select * from t, u",
            "select * from t join u on true",
            "select distinct v from t",
            "select v from t group by v",
            "select * from t union select * from u",
            "with t as (select 1) select * from t",
            "select * from (select * from t) x",
            "select * from f()",
            "update t set v = 1",
        ] {
            assert_eq!(source_table(sql), None, "{sql}");
        }
    }
}
