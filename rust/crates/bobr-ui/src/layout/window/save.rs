//! Writing the edited rows of a result to its table. Only a result of one PostgreSQL table with
//! the plain names of its columns can be written: then a column of the result is a column of the
//! table. Rows are found by the primary key.

use super::virtual_table::VirtualModel;
use crate::i18n::tr;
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

/// Schema, name and the columns of the primary key, one row for each column. A table without a
/// primary key gives one row with no column, a view none.
fn key_query(table: &str) -> Option<String> {
    let table = changes::literal(&Value::Text(table.to_owned()), Dialect::Postgres)?;
    Some(format!(
        "SELECT n.nspname, c.relname, a.attname \
         FROM pg_catalog.pg_class c \
         JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
         LEFT JOIN pg_catalog.pg_index i ON i.indrelid = c.oid AND i.indisprimary \
         LEFT JOIN pg_catalog.pg_attribute a \
         ON a.attrelid = c.oid AND a.attnum = ANY (i.indkey) \
         WHERE c.relkind IN ('r', 'p', 'f') AND c.oid = pg_catalog.to_regclass({table})"
    ))
}

/// Asks the database for the table and its key. The error is for the user.
pub(super) fn target(
    connection: &mut Statements<'_>,
    table: &str,
    columns: &[(String, String)],
    model: Option<&VirtualModel>,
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
    let mut names: Vec<String> = rows.iter().filter_map(|row| text(&row[2])).collect();
    if names.is_empty()
        && let Some(model) = model
    {
        let virtual_table = model.table(table);
        names = if virtual_table.all_columns {
            let comparable = columns.iter().filter(|(_, kind)| changes::comparable(kind));
            comparable.map(|(name, _)| name.clone()).collect()
        } else {
            virtual_table.key
        };
    }
    // A part of the key which the result does not show leaves the rows unnamed
    let at = |name: &String| columns.iter().position(|(column, _)| column == name);
    let Some(key) = names.iter().map(at).collect::<Option<Vec<usize>>>() else {
        return Ok(None);
    };
    if key.is_empty() {
        return Ok(None);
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

/// How much of a value one query brings: in UTF-8 it stays below what the worker sends whole.
const CHUNK: usize = 512 * 1024;
/// The longest value which is read; a longer one could not be written back in one message.
const LONGEST: usize = 15 << 20;

/// Reads the whole value of a cell of `row`, a row of `target`, by its primary key, a part
/// at a time.
pub(super) fn whole_value(
    connection: &mut Statements<'_>,
    target: &Target,
    row: &[Value],
    column: usize,
    binary: bool,
    cancelled: &dyn Fn() -> bool,
) -> Result<Value, String> {
    let name = |name: &str| format!("\"{}\"", name.replace('"', "\"\""));
    let key = target.key.iter().map(|&at| {
        let value = changes::literal(&row[at], Dialect::Postgres)
            .ok_or_else(|| tr("console.no_key").to_string())?;
        Ok(format!("{} = {value}", name(&target.columns[at].name)))
    });
    let key = key.collect::<Result<Vec<_>, String>>()?.join(" AND ");
    let schema = target.schema.as_deref().map(|s| format!("{}.", name(s)));
    let from = format!("{}{}", schema.unwrap_or_default(), name(&target.table));
    // `substring` takes text and bytes; other types are read as their text
    let cast = if binary { "" } else { "::text" };
    let value = format!("{}{cast}", name(&target.columns[column].name));
    let (mut text, mut bytes) = (String::new(), Vec::new());
    let mut start = 1;
    loop {
        let sql =
            format!("SELECT substring({value} FROM {start} FOR {CHUNK}) FROM {from} WHERE {key}");
        let mut rows = Vec::new();
        let (outcome, open) = connection.execute_whole(&sql, cancelled, &mut |event| {
            if let Event::Rows(page) = event {
                rows.extend(page);
            }
        });
        if let Some(mut open) = open {
            open.close();
        }
        match outcome {
            Outcome::Completed { .. } => {}
            Outcome::Failed(failure) => return Err(failure.message),
            Outcome::Unknown(message) => return Err(message),
            Outcome::Canceled => return Err(String::new()),
        }
        let got = match rows.pop().and_then(|mut row| row.pop()) {
            Some(Value::Text(part)) => {
                let characters = part.chars().count();
                text.push_str(&part);
                characters
            }
            Some(Value::Bytes(part)) => {
                bytes.extend_from_slice(&part);
                part.len()
            }
            Some(Value::Null) => return Ok(Value::Null),
            _ => return Err(tr("console.row_gone").to_string()),
        };
        if text.len() + bytes.len() > LONGEST {
            return Err(tr("viewer.too_large").to_string());
        }
        if got < CHUNK {
            break;
        }
        start += CHUNK;
    }
    Ok(if binary {
        Value::Bytes(bytes)
    } else {
        Value::Text(text)
    })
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
