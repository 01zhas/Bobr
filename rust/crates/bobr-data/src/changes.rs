//! The statements which write the pending changes of a [`Table`], one row each.
//!
//! The JDBC worker binds no parameters, so values are written into the text. A value which cannot
//! be written exactly refuses the whole plan, and so does a row which no key identifies.

use bobr_core::{Error, ErrorCode};

use crate::{Change, RowId, Table, Value};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dialect {
    Postgres,
    Sqlite,
}

#[derive(Debug, Clone)]
pub struct ColumnTarget {
    pub name: String,
    /// The column type has an exact `=`, so that the old value can be checked. See
    /// [`comparable`].
    pub comparable: bool,
}

/// The table behind the result.
#[derive(Debug, Clone)]
pub struct Target {
    pub schema: Option<String>,
    pub table: String,
    /// One for each column of the result.
    pub columns: Vec<ColumnTarget>,
    /// The columns of the primary or a unique key. Without one, rows are only inserted.
    pub key: Vec<usize>,
}

/// Whether values of a type of this name can be compared with `=`. Types like `json`, `xml` or
/// `point` of PostgreSQL cannot, and floating point is left out as its text may not round trip.
pub fn comparable(type_name: &str) -> bool {
    [
        "int2",
        "int4",
        "int8",
        "integer",
        "bigint",
        "smallint",
        "serial",
        "bigserial",
        "numeric",
        "decimal",
        "text",
        "varchar",
        "bpchar",
        "char",
        "name",
        "bool",
        "boolean",
        "date",
        "time",
        "timestamp",
        "timestamptz",
        "uuid",
    ]
    .iter()
    .any(|known| type_name.eq_ignore_ascii_case(known))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Delete,
    Update,
    Insert,
}

/// A statement which must change exactly one row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dml {
    pub kind: Kind,
    pub row: RowId,
    pub sql: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// There is no key, so an update or delete could hit other rows.
    NoKey,
    /// A part of the key of this row is NULL.
    NullKey(RowId),
    /// The page of the row has to be read again.
    Unloaded(RowId),
    /// The database changed the cell after the user did; they have to choose.
    Conflict(RowId, usize),
    /// The value cannot be written into SQL without changing it.
    Unwritable(RowId, usize),
    /// A name of the table or of a column holds a NUL.
    Name,
}

impl From<Refusal> for Error {
    fn from(refusal: Refusal) -> Self {
        Error::new(
            ErrorCode::InvalidArgument,
            format!("The changes cannot be written: {refusal:?}"),
        )
    }
}

fn name(name: &str) -> Result<String, Refusal> {
    if name.contains('\0') {
        return Err(Refusal::Name);
    }
    Ok(format!("\"{}\"", name.replace('"', "\"\"")))
}

/// The value as a literal. `None` when there is no exact one.
pub fn literal(value: &Value, dialect: Dialect) -> Option<String> {
    let postgres = dialect == Dialect::Postgres;
    let text = |text: &str| match dialect {
        _ if text.contains('\0') => None,
        // The E form reads the same whatever `standard_conforming_strings` says
        Dialect::Postgres if text.contains('\\') => Some(format!(
            "E'{}'",
            text.replace('\\', "\\\\").replace('\'', "''")
        )),
        _ => Some(format!("'{}'", text.replace('\'', "''"))),
    };
    // Years before the common era are written differently by every database
    let dated = |shown: String| (!shown.starts_with('-')).then(|| format!("'{shown}'"));
    Some(match value {
        Value::Null => "NULL".to_owned(),
        Value::Bool(true) => "TRUE".to_owned(),
        Value::Bool(false) => "FALSE".to_owned(),
        Value::Int(v) => v.to_string(),
        Value::Decimal(v) => v.to_string(),
        Value::Float(v) if v.is_finite() => v.to_string(),
        Value::Double(v) if v.is_finite() => v.to_string(),
        Value::Float(_) | Value::Double(_) if postgres => format!("'{}'", value.text()?),
        Value::Text(v) => text(v)?,
        Value::Bytes(v) if postgres => format!("'\\x{}'::bytea", const_hex::encode(v)),
        Value::Bytes(v) => format!("X'{}'", const_hex::encode(v)),
        Value::Uuid(_) | Value::Time(_) | Value::TimeTz(..) => format!("'{}'", value.text()?),
        Value::Date(_) | Value::Timestamp(_) => dated(value.text()?)?,
        // The offset names the instant; the zone name is not part of the literal
        Value::TimestampTz { local, offset, .. } => dated(format!("{local}{offset}"))?,
        _ => return None,
    })
}

/// The statements for [`Table::changes`], in their order: deletes, updates, inserts.
pub fn plan(table: &Table, target: &Target, dialect: Dialect) -> Result<Vec<Dml>, Refusal> {
    let full = match &target.schema {
        Some(schema) => format!("{}.{}", name(schema)?, name(&target.table)?),
        None => name(&target.table)?,
    };
    let write = |row, column: usize, value: &Value| {
        literal(value, dialect).ok_or(Refusal::Unwritable(row, column))
    };
    // ` = value`, or `IS NULL`
    let equals = |row, column: usize, value: &Value| -> Result<String, Refusal> {
        let column_name = name(&target.columns[column].name)?;
        Ok(if value.is_null() {
            format!("{column_name} IS NULL")
        } else {
            format!("{column_name} = {}", write(row, column, value)?)
        })
    };
    // Finds the row by the values it had when it was read
    let by_key = |row: RowId| -> Result<(Vec<Value>, Vec<String>), Refusal> {
        if target.key.is_empty() {
            return Err(Refusal::NoKey);
        }
        let original = table.original(row).ok_or(Refusal::Unloaded(row))?;
        let conditions = target
            .key
            .iter()
            .map(|&column| {
                if original[column].is_null() {
                    return Err(Refusal::NullKey(row));
                }
                equals(row, column, &original[column])
            })
            .collect::<Result<_, _>>()?;
        Ok((original, conditions))
    };
    let mut statements = Vec::new();
    for change in table.changes() {
        let (kind, row, sql) = match change {
            Change::Removed(row) => {
                let (_, conditions) = by_key(row)?;
                let sql = format!("DELETE FROM {full} WHERE {}", conditions.join(" AND "));
                (Kind::Delete, row, sql)
            }
            Change::Edited(row, cells) => {
                let (_, mut conditions) = by_key(row)?;
                let mut set = Vec::new();
                for cell in cells {
                    if cell.conflict {
                        return Err(Refusal::Conflict(row, cell.column));
                    }
                    set.push(format!(
                        "{} = {}",
                        name(&target.columns[cell.column].name)?,
                        write(row, cell.column, cell.value)?
                    ));
                    // Somebody else's change makes the statement touch no row
                    if target.columns[cell.column].comparable && !target.key.contains(&cell.column)
                    {
                        conditions.push(equals(row, cell.column, cell.base)?);
                    }
                }
                let sql = format!(
                    "UPDATE {full} SET {} WHERE {}",
                    set.join(", "),
                    conditions.join(" AND ")
                );
                (Kind::Update, row, sql)
            }
            Change::Added(row, values) => {
                let mut columns = Vec::new();
                let mut written = Vec::new();
                // A NULL is left out, so that defaults and sequences apply
                for (column, value) in values.iter().enumerate().filter(|(_, v)| !v.is_null()) {
                    columns.push(name(&target.columns[column].name)?);
                    written.push(write(row, column, value)?);
                }
                let sql = if columns.is_empty() {
                    format!("INSERT INTO {full} DEFAULT VALUES")
                } else {
                    format!(
                        "INSERT INTO {full} ({}) VALUES ({})",
                        columns.join(", "),
                        written.join(", ")
                    )
                };
                (Kind::Insert, row, sql)
            }
        };
        statements.push(Dml { kind, row, sql });
    }
    Ok(statements)
}
