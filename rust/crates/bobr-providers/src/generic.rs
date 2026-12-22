//! Browsing any database through `DatabaseMetaData`: schemas, tables, views and columns. A
//! provider for one database adds what JDBC cannot tell.

use std::time::Duration;

use bobr_catalog::{Answer, Key, Object, ObjectKind, Request, Segment};
use bobr_core::{Error, ErrorCode};
use bobr_data::Value;
use bobr_jdbc::protocol::{Column, ErrorKind, Failure, Message, Metadata};
use bobr_jdbc::supervisor::{Session, Supervisor};

pub const ID: &str = "generic";

/// What the navigator may ask this provider for. Anything else is an error, not an empty list.
pub const KINDS: [ObjectKind; 4] = [
    ObjectKind::Schema,
    ObjectKind::Table,
    ObjectKind::View,
    ObjectKind::Column,
];

const PAGE_ROWS: u64 = 1000;
const PAGE_BYTES: u64 = 4 << 20;
/// A longer list is returned as partial.
const MAX_OBJECTS: usize = 100_000;

/// The kinds listed under a path. A database without schemas has tables at the top, so there the
/// navigator asks for them when the list of schemas is empty.
pub fn children(path: &[Segment]) -> &'static [ObjectKind] {
    match path.last().map(|segment| segment.kind) {
        None => &[ObjectKind::Schema, ObjectKind::Table, ObjectKind::View],
        Some(ObjectKind::Schema) => &[ObjectKind::Table, ObjectKind::View],
        Some(ObjectKind::Table | ObjectKind::View) => &[ObjectKind::Column],
        Some(_) => &[],
    }
}

/// What one request of the catalog asks `DatabaseMetaData` for, and which rows of the reply are
/// the answer.
#[derive(Debug, PartialEq, Eq)]
struct Query {
    what: Metadata,
    schema: Option<String>,
    table: Option<String>,
    kind: ObjectKind,
    name: Option<String>,
}

fn unsupported(kind: ObjectKind) -> Error {
    Error::new(
        ErrorCode::InvalidArgument,
        format!("The generic provider cannot list {kind:?} objects here"),
    )
}

fn query(key: &Key) -> Result<Query, Error> {
    let (kind, name) = match &key.request {
        Request::List(kind) => (*kind, None),
        Request::Named(kind, name) => (*kind, Some(name.to_string())),
    };
    if !children(&key.path).contains(&kind) {
        return Err(unsupported(kind));
    }
    let part = |wanted: &[ObjectKind]| {
        key.path
            .iter()
            .find(|segment| wanted.contains(&segment.kind))
            .map(|segment| segment.name.to_string())
    };
    let schema = part(&[ObjectKind::Schema]);
    let table = part(&[ObjectKind::Table, ObjectKind::View]);
    let what = match kind {
        ObjectKind::Schema => Metadata::Schemas,
        ObjectKind::Table | ObjectKind::View => Metadata::Tables,
        ObjectKind::Column => Metadata::Columns,
        other => return Err(unsupported(other)),
    };
    Ok(Query {
        what,
        schema,
        table,
        kind,
        name,
    })
}

/// JDBC reads names as `LIKE` patterns, so a reply can hold more than was asked for and the rows
/// are compared again. A backslash is read differently by different drivers: then nothing is
/// narrowed on the database side.
fn pattern(name: Option<&String>) -> Option<String> {
    name.filter(|name| !name.contains('\\')).cloned()
}

/// The answer object of one row, or `None` when the row is about something else.
fn object(query: &Query, columns: &[Column], row: &[Value]) -> Option<Object> {
    let value = |label: &str| {
        let at = columns
            .iter()
            .position(|column| column.name.eq_ignore_ascii_case(label))?;
        match row.get(at)? {
            Value::Text(text) => Some(text.clone()),
            Value::Int(number) => Some(number.to_string()),
            Value::Decimal(number) => Some(number.to_string()),
            _ => None,
        }
    };
    let is = |label: &str, wanted: &Option<String>| {
        wanted
            .as_ref()
            .is_none_or(|wanted| value(label).as_ref() == Some(wanted))
    };
    let (label, properties): (&str, &[(&str, &str)]) = match query.kind {
        ObjectKind::Schema => ("TABLE_SCHEM", &[]),
        ObjectKind::Table | ObjectKind::View => {
            let table_type = value("TABLE_TYPE")?;
            // Drivers also report indexes, sequences and types here.
            let view = table_type.ends_with("VIEW");
            let table = table_type.ends_with("TABLE");
            if (query.kind == ObjectKind::View && !view)
                || (query.kind == ObjectKind::Table && !table)
                || !is("TABLE_SCHEM", &query.schema)
            {
                return None;
            }
            (
                "TABLE_NAME",
                &[("type", "TABLE_TYPE"), ("comment", "REMARKS")],
            )
        }
        ObjectKind::Column => {
            if !is("TABLE_SCHEM", &query.schema) || !is("TABLE_NAME", &query.table) {
                return None;
            }
            (
                "COLUMN_NAME",
                &[
                    ("type", "TYPE_NAME"),
                    ("jdbcType", "DATA_TYPE"),
                    ("position", "ORDINAL_POSITION"),
                    ("size", "COLUMN_SIZE"),
                    ("scale", "DECIMAL_DIGITS"),
                    ("nullable", "IS_NULLABLE"),
                    ("default", "COLUMN_DEF"),
                    ("comment", "REMARKS"),
                ],
            )
        }
        _ => return None,
    };
    let name = value(label)?;
    if query.name.as_ref().is_some_and(|wanted| wanted != &name) {
        return None;
    }
    Some(Object {
        kind: query.kind,
        name: name.into(),
        properties: properties
            .iter()
            .filter_map(|(property, label)| Some(((*property).into(), value(label)?.into())))
            .collect(),
    })
}

/// A refusal of the database for lack of rights stays apart from other failures: it is cached.
pub(crate) fn refused(failure: &Failure) -> Answer {
    let state = failure.sql_state.as_deref().unwrap_or("-----");
    // The text of the database may quote data; the state says enough.
    let error = Error::new(
        ErrorCode::Database,
        format!("Metadata could not be read (SQLSTATE {state})"),
    );
    // 42501 insufficient privilege, 28000 invalid authorization.
    if failure.kind == ErrorKind::QueryFailed && matches!(state, "42501" | "28000") {
        Answer::Denied(error)
    } else {
        Answer::Failed(error)
    }
}

pub(crate) fn failed(message: &str) -> Answer {
    Answer::Failed(Error::new(ErrorCode::Database, message))
}

/// Does one load of the catalog on a connection of the worker. Blocks; each reply may take
/// `timeout`.
pub fn load(worker: &Supervisor, session: Session, key: &Key, timeout: Duration) -> Answer {
    let query = match query(key) {
        Ok(query) => query,
        Err(error) => return Answer::Failed(error),
    };
    let lost = "The connection to the database driver is gone";
    let request = worker.on(session, |request, session| Message::Metadata {
        request,
        session,
        what: query.what,
        catalog: None,
        schema: pattern(query.schema.as_ref()),
        table: pattern(match query.kind {
            ObjectKind::Column => query.table.as_ref(),
            _ => query.name.as_ref(),
        }),
        max_rows: PAGE_ROWS,
        max_bytes: PAGE_BYTES,
    });
    let Ok(mut request) = request else {
        return failed(lost);
    };
    let mut columns = Vec::new();
    let mut objects = Vec::new();
    loop {
        let reply = match request.next_timeout(timeout) {
            Some(Ok(reply)) => reply,
            Some(Err(_)) => return failed(lost),
            // Dropping the request cancels it.
            None => return failed("The database did not answer in time"),
        };
        match reply {
            Message::Columns { columns: sent, .. } => columns = sent,
            Message::Page { more, rows, .. } => {
                objects.extend(
                    rows.0
                        .iter()
                        .filter_map(|row| object(&query, &columns, row)),
                );
                if !more {
                    return Answer::Complete(objects);
                }
                if objects.len() >= MAX_OBJECTS || request.fetch(PAGE_ROWS, PAGE_BYTES).is_err() {
                    return Answer::Partial(objects);
                }
            }
            // Notices of the driver say nothing about the list.
            Message::Warnings { .. } => {}
            Message::Failed(failure) => return refused(&failure),
            Message::Cancelled { .. } => return failed("Reading metadata was canceled"),
            _ => return failed("The driver process sent an unexpected reply"),
        }
    }
}

/// One property of the connection form.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Property {
    pub name: String,
    pub value: Option<String>,
    pub required: bool,
    pub description: Option<String>,
    /// The form hides the value and the profile keeps it in the credential store.
    pub secret: bool,
}

/// The properties of a row of the driver-info reply: name, value, required, description.
pub fn property(row: &[Value]) -> Option<Property> {
    let text = |value: &Value| match value {
        Value::Text(text) => Some(text.clone()),
        _ => None,
    };
    let [name, value, required, description] = row else {
        return None;
    };
    let name = text(name)?;
    let lower = name.to_ascii_lowercase();
    let secret = ["password", "secret", "token", "passphrase"]
        .iter()
        .any(|word| lower.contains(word));
    Some(Property {
        value: text(value).filter(|_| !secret),
        required: *required == Value::Bool(true),
        description: text(description),
        secret,
        name,
    })
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use bobr_catalog::ConnectionId;
    use bobr_jdbc::protocol::{Hidden, Outcome};

    use super::*;

    fn key(path: &[(ObjectKind, &str)], request: Request) -> Key {
        Key {
            connection: ConnectionId(1),
            access: Arc::from("user"),
            path: path
                .iter()
                .map(|(kind, name)| Segment::new(*kind, *name))
                .collect(),
            request,
        }
    }

    fn columns(names: &[&str]) -> Vec<Column> {
        names
            .iter()
            .map(|name| Column {
                name: (*name).to_owned(),
                jdbc_type: 12,
                type_name: "text".to_owned(),
                precision: 0,
                scale: 0,
            })
            .collect()
    }

    fn row(values: &[&str]) -> Vec<Value> {
        values
            .iter()
            .map(|v| {
                if v.is_empty() {
                    Value::Null
                } else {
                    Value::Text((*v).to_owned())
                }
            })
            .collect()
    }

    fn names(query: &Query, columns: &[Column], rows: &[Vec<Value>]) -> Vec<String> {
        rows.iter()
            .filter_map(|row| object(query, columns, row))
            .map(|o| o.name.to_string())
            .collect()
    }

    #[test]
    fn separates_tables_and_views_of_the_asked_schema() {
        // Lower-case labels, as PostgreSQL sends them.
        let columns = columns(&["table_cat", "table_schem", "table_name", "table_type"]);
        let rows = [
            row(&["", "a_b", "t", "TABLE"]),
            row(&["", "axb", "other", "TABLE"]),
            row(&["", "a_b", "v", "VIEW"]),
            row(&["", "a_b", "m", "MATERIALIZED VIEW"]),
            row(&["", "a_b", "p", "PARTITIONED TABLE"]),
            row(&["", "a_b", "i", "INDEX"]),
            row(&["", "a_b", "s", "SEQUENCE"]),
        ];
        let list = |kind| {
            let query = query(&key(&[(ObjectKind::Schema, "a_b")], Request::List(kind))).unwrap();
            names(&query, &columns, &rows)
        };
        assert_eq!(list(ObjectKind::Table), ["t", "p"]);
        assert_eq!(list(ObjectKind::View), ["v", "m"]);
    }

    #[test]
    fn reads_columns_of_one_table_with_their_types() {
        let columns = columns(&["TABLE_SCHEM", "TABLE_NAME", "COLUMN_NAME", "TYPE_NAME"]);
        let rows = [
            row(&["s", "a%", "id", "int4"]),
            row(&["s", "ab", "no", "text"]),
        ];
        let path = [(ObjectKind::Schema, "s"), (ObjectKind::Table, "a%")];
        let query = query(&key(&path, Request::List(ObjectKind::Column))).unwrap();
        let found: Vec<Object> = rows
            .iter()
            .filter_map(|row| object(&query, &columns, row))
            .collect();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].properties, [("type".into(), "int4".into())]);
    }

    #[test]
    fn names_with_a_backslash_are_not_narrowed_by_the_database() {
        assert_eq!(pattern(Some(&"a\\b".to_owned())), None);
        assert_eq!(pattern(Some(&"a_b".to_owned())), Some("a_b".to_owned()));
    }

    #[test]
    fn what_it_cannot_list_is_an_error_and_not_an_empty_list() {
        for (path, kind) in [
            (&[][..], ObjectKind::Procedure),
            (&[][..], ObjectKind::Database),
            (&[(ObjectKind::Table, "t")][..], ObjectKind::Index),
            (&[][..], ObjectKind::Column),
        ] {
            assert!(query(&key(path, Request::List(kind))).is_err(), "{kind:?}");
        }
    }

    #[test]
    fn a_missing_right_is_a_refusal() {
        let failure = |sql_state: &str| Failure {
            request: 1,
            kind: ErrorKind::QueryFailed,
            outcome: Outcome::NotApplied,
            sql_state: Some(sql_state.to_owned()),
            vendor_code: 0,
            message: Hidden("secret row".to_owned()),
            position: None,
        };
        let Answer::Denied(error) = refused(&failure("42501")) else {
            panic!("denied");
        };
        assert!(!error.report().contains("secret row"));
        assert!(matches!(refused(&failure("08006")), Answer::Failed(_)));
    }

    #[test]
    fn a_secret_property_has_no_value_in_the_form() {
        let row = [
            Value::Text("sslPassword".to_owned()),
            Value::Text("x".to_owned()),
            Value::Bool(true),
            Value::Null,
        ];
        let found = property(&row).unwrap();
        assert!(found.secret && found.required);
        assert_eq!(found.value, None);
    }
}
