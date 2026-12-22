//! The navigator: `[schema, table or view, detail]`. Databases are not listed, a connection
//! browses the one it was opened to.

use std::time::Duration;

use bobr_catalog::{Answer, Key, Object, ObjectKind, Request, Segment};
use bobr_core::{Error, ErrorCode};
use bobr_data::Value;
use bobr_jdbc::protocol::Column;
use bobr_jdbc::supervisor::{Session, Supervisor};

use super::{literal, rows};

/// What the navigator may ask this provider for. Anything else is an error, not an empty list.
pub const KINDS: [ObjectKind; 11] = [
    ObjectKind::Schema,
    ObjectKind::Table,
    ObjectKind::View,
    ObjectKind::Column,
    ObjectKind::Key,
    ObjectKind::Index,
    ObjectKind::Partition,
    ObjectKind::Trigger,
    ObjectKind::Procedure,
    ObjectKind::Sequence,
    ObjectKind::DataType,
];

pub fn children(path: &[Segment]) -> &'static [ObjectKind] {
    use ObjectKind::*;
    match path {
        [] => &[Schema],
        [schema] if schema.kind == Schema => &[Table, View, Procedure, Sequence, DataType],
        [_, relation] if relation.kind == Table => &[Column, Key, Index, Partition, Trigger],
        [_, relation] if relation.kind == View => &[Column, Trigger],
        _ => &[],
    }
}

/// The statement of one request. Its first column is the name of the object, the others are its
/// properties under their aliases. Source texts are read only for one object asked by name.
fn statement(key: &Key) -> Result<(ObjectKind, String), Error> {
    let (kind, name) = match &key.request {
        Request::List(kind) => (*kind, None),
        Request::Named(kind, name) => (*kind, Some(name.as_ref())),
    };
    let unsupported = || {
        Error::new(
            ErrorCode::InvalidArgument,
            format!("The PostgreSQL provider cannot list {kind:?} objects here"),
        )
    };
    if !children(&key.path).contains(&kind) {
        return Err(unsupported());
    }
    let schema = key.path.first().map(|segment| literal(&segment.name));
    let schema = schema.unwrap_or_default();
    let relation = key.path.get(1).map(|segment| literal(&segment.name));
    // The relation of the path, by its exact names.
    let owner = format!(
        "(select c.oid from pg_catalog.pg_class c join pg_catalog.pg_namespace n \
         on n.oid = c.relnamespace where n.nspname = {schema} and c.relname = {})",
        relation.unwrap_or_default()
    );
    let in_schema = format!("n.nspname = {schema}");
    let source = |column: &str, sql: &str| match name {
        Some(_) => format!(", {sql} as {column}"),
        None => String::new(),
    };
    let relations = |kinds: &str, more: &str| {
        format!(
            "select c.relname, case c.relkind when 'r' then 'TABLE' when 'p' then \
             'PARTITIONED TABLE' when 'f' then 'FOREIGN TABLE' when 'v' then 'VIEW' \
             else 'MATERIALIZED VIEW' end as type, \
             pg_catalog.pg_get_userbyid(c.relowner) as owner, \
             pg_catalog.obj_description(c.oid, 'pg_class') as comment{more} \
             from pg_catalog.pg_class c join pg_catalog.pg_namespace n on n.oid = c.relnamespace \
             where {in_schema} and c.relkind in ({kinds})"
        )
    };
    let (mut sql, name_column, order) = match kind {
        ObjectKind::Schema => (
            "select n.nspname, pg_catalog.pg_get_userbyid(n.nspowner) as owner, \
             pg_catalog.obj_description(n.oid, 'pg_namespace') as comment, \
             (n.nspname = 'information_schema' or n.nspname like E'pg\\\\_%') as system \
             from pg_catalog.pg_namespace n where n.nspname !~ E'^pg_(toast|temp)'"
                .to_owned(),
            "n.nspname",
            "1",
        ),
        // Partitions are listed under their table.
        ObjectKind::Table => (
            relations("'r', 'p', 'f'", "") + " and not c.relispartition",
            "c.relname",
            "1",
        ),
        ObjectKind::View => (
            relations(
                "'v', 'm'",
                &source("definition", "pg_catalog.pg_get_viewdef(c.oid, true)"),
            ),
            "c.relname",
            "1",
        ),
        ObjectKind::Column => (
            format!(
                "select a.attname, pg_catalog.format_type(a.atttypid, a.atttypmod) as type, \
                 a.attnum as position, \
                 case when a.attnotnull then 'NO' else 'YES' end as nullable, \
                 pg_catalog.pg_get_expr(d.adbin, d.adrelid) as \"default\", \
                 case a.attidentity when 'a' then 'ALWAYS' when 'd' then 'BY DEFAULT' end \
                 as identity, \
                 case when a.attgenerated <> '' then 'STORED' end as generated, \
                 pg_catalog.col_description(a.attrelid, a.attnum) as comment \
                 from pg_catalog.pg_attribute a left join pg_catalog.pg_attrdef d \
                 on d.adrelid = a.attrelid and d.adnum = a.attnum \
                 where a.attrelid = {owner} and a.attnum > 0 and not a.attisdropped"
            ),
            "a.attname",
            "3",
        ),
        ObjectKind::Key => (
            format!(
                "select k.conname, case k.contype when 'p' then 'PRIMARY KEY' when 'u' then \
                 'UNIQUE' when 'f' then 'FOREIGN KEY' when 'c' then 'CHECK' when 'x' then \
                 'EXCLUDE' else 'CONSTRAINT' end as type, \
                 pg_catalog.pg_get_constraintdef(k.oid, true) as definition \
                 from pg_catalog.pg_constraint k where k.conrelid = {owner} \
                 and k.contype <> 't'"
            ),
            "k.conname",
            "1",
        ),
        ObjectKind::Index => (
            format!(
                "select c.relname, i.indisunique as \"unique\", i.indisprimary as \"primary\", \
                 i.indisvalid as valid, \
                 pg_catalog.pg_get_indexdef(i.indexrelid) as definition \
                 from pg_catalog.pg_index i join pg_catalog.pg_class c on c.oid = i.indexrelid \
                 where i.indrelid = {owner}"
            ),
            "c.relname",
            "1",
        ),
        ObjectKind::Partition => (
            format!(
                "select c.relname, n.nspname as schema, \
                 pg_catalog.pg_get_expr(c.relpartbound, c.oid) as bound \
                 from pg_catalog.pg_inherits h join pg_catalog.pg_class c on c.oid = h.inhrelid \
                 join pg_catalog.pg_namespace n on n.oid = c.relnamespace \
                 where h.inhparent = {owner} and c.relispartition"
            ),
            "c.relname",
            "1",
        ),
        ObjectKind::Trigger => (
            format!(
                "select t.tgname, t.tgenabled <> 'D' as enabled, \
                 pg_catalog.pg_get_triggerdef(t.oid, true) as definition \
                 from pg_catalog.pg_trigger t where t.tgrelid = {owner} and not t.tgisinternal"
            ),
            "t.tgname",
            "1",
        ),
        // Overloads share a name and differ in `signature`.
        ObjectKind::Procedure => (
            format!(
                "select p.proname, case p.prokind when 'p' then 'PROCEDURE' when 'a' then \
                 'AGGREGATE' when 'w' then 'WINDOW' else 'FUNCTION' end as kind, \
                 pg_catalog.pg_get_function_result(p.oid) as type, \
                 pg_catalog.pg_get_function_arguments(p.oid) as arguments, \
                 pg_catalog.pg_get_function_identity_arguments(p.oid) as signature, \
                 l.lanname as language, \
                 pg_catalog.obj_description(p.oid, 'pg_proc') as comment{} \
                 from pg_catalog.pg_proc p \
                 join pg_catalog.pg_namespace n on n.oid = p.pronamespace \
                 join pg_catalog.pg_language l on l.oid = p.prolang where {in_schema}",
                source(
                    "definition",
                    "case when p.prokind <> 'a' then pg_catalog.pg_get_functiondef(p.oid) end"
                )
            ),
            "p.proname",
            "1, 5",
        ),
        ObjectKind::Sequence => (
            format!(
                "select c.relname, pg_catalog.format_type(s.seqtypid, null) as type, \
                 s.seqstart as start, s.seqincrement as increment, s.seqmin as minimum, \
                 s.seqmax as maximum, s.seqcache as cache, s.seqcycle as cycle, \
                 case when pg_catalog.has_sequence_privilege(c.oid, 'SELECT,USAGE') \
                 then pg_catalog.pg_sequence_last_value(c.oid) end as last_value, \
                 pg_catalog.obj_description(c.oid, 'pg_class') as comment \
                 from pg_catalog.pg_sequence s join pg_catalog.pg_class c on c.oid = s.seqrelid \
                 join pg_catalog.pg_namespace n on n.oid = c.relnamespace where {in_schema}"
            ),
            "c.relname",
            "1",
        ),
        // Row types of tables and array types are not listed.
        ObjectKind::DataType => (
            format!(
                "select t.typname, case t.typtype when 'e' then 'ENUM' when 'd' then 'DOMAIN' \
                 when 'c' then 'COMPOSITE' when 'r' then 'RANGE' when 'm' then 'MULTIRANGE' \
                 else 'BASE' end as kind, \
                 case when t.typtype = 'e' then (select \
                 pg_catalog.array_to_json(pg_catalog.array_agg(e.enumlabel \
                 order by e.enumsortorder))::text from pg_catalog.pg_enum e \
                 where e.enumtypid = t.oid) end as \"values\", \
                 case when t.typtype = 'd' then \
                 pg_catalog.format_type(t.typbasetype, t.typtypmod) end as base, \
                 case when t.typtype = 'c' then (select pg_catalog.string_agg(\
                 pg_catalog.quote_ident(a.attname) || ' ' || \
                 pg_catalog.format_type(a.atttypid, a.atttypmod), ', ' order by a.attnum) \
                 from pg_catalog.pg_attribute a where a.attrelid = t.typrelid \
                 and a.attnum > 0 and not a.attisdropped) end as attributes, \
                 pg_catalog.obj_description(t.oid, 'pg_type') as comment \
                 from pg_catalog.pg_type t \
                 join pg_catalog.pg_namespace n on n.oid = t.typnamespace \
                 left join pg_catalog.pg_class c on c.oid = t.typrelid where {in_schema} \
                 and t.typcategory <> 'A' and (t.typtype <> 'c' or c.relkind = 'c')"
            ),
            "t.typname",
            "1",
        ),
        _ => return Err(unsupported()),
    };
    if let Some(name) = name {
        sql.push_str(&format!(" and {name_column} = {}", literal(name)));
    }
    sql.push_str(&format!(" order by {order}"));
    Ok((kind, sql))
}

/// The answer object of one row. A `NULL` is a property which the object does not have.
fn object(kind: ObjectKind, columns: &[Column], row: &[Value]) -> Option<Object> {
    let name = rows::text(row.first()?)?;
    let properties = columns
        .iter()
        .zip(row)
        .skip(1)
        .filter_map(|(column, value)| {
            let text = match value {
                Value::Null => return None,
                // A source text longer than a preview stays with the driver: better none
                // than a part of it.
                Value::Lob(_) => return Some(("truncated".into(), column.name.as_str().into())),
                value => rows::text(value)?,
            };
            Some((column.name.as_str().into(), text.into()))
        })
        .collect();
    Some(Object {
        kind,
        name: name.into(),
        properties,
    })
}

/// Does one load of the catalog on a connection of the worker. Blocks; each reply may take
/// `timeout`.
pub fn load(worker: &Supervisor, session: Session, key: &Key, timeout: Duration) -> Answer {
    let (kind, sql) = match statement(key) {
        Ok(statement) => statement,
        Err(error) => return Answer::Failed(error),
    };
    match rows::run(worker, session, sql, timeout) {
        Ok(found) => {
            let objects = found
                .rows
                .iter()
                .filter_map(|row| object(kind, &found.columns, row))
                .collect();
            if found.partial {
                Answer::Partial(objects)
            } else {
                Answer::Complete(objects)
            }
        }
        Err(answer) => answer,
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use bobr_catalog::ConnectionId;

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

    #[test]
    fn names_of_the_path_and_of_the_request_are_literals() {
        let path = [(ObjectKind::Schema, "a'b"), (ObjectKind::Table, "t\\")];
        let request = Request::Named(ObjectKind::Column, "x' or true --".into());
        let (_, sql) = statement(&key(&path, request)).unwrap();
        assert!(sql.contains("n.nspname = E'a''b' and c.relname = E't\\\\'"));
        assert!(sql.ends_with("and a.attname = E'x'' or true --' order by 3"));
    }

    #[test]
    fn source_texts_are_read_only_for_a_named_object() {
        let path = [(ObjectKind::Schema, "s")];
        let list = statement(&key(&path, Request::List(ObjectKind::Procedure))).unwrap();
        assert!(!list.1.contains("pg_get_functiondef"));
        let named = Request::Named(ObjectKind::Procedure, "f".into());
        assert!(
            statement(&key(&path, named))
                .unwrap()
                .1
                .contains("pg_get_functiondef")
        );
    }

    #[test]
    fn every_listed_kind_has_a_statement() {
        let paths: [&[(ObjectKind, &str)]; 4] = [
            &[],
            &[(ObjectKind::Schema, "s")],
            &[(ObjectKind::Schema, "s"), (ObjectKind::Table, "t")],
            &[(ObjectKind::Schema, "s"), (ObjectKind::View, "v")],
        ];
        let mut listed = Vec::new();
        for path in paths {
            let segments = key(path, Request::List(ObjectKind::Schema)).path;
            for kind in children(&segments) {
                assert!(statement(&key(path, Request::List(*kind))).is_ok());
                listed.push(*kind);
            }
        }
        assert!(KINDS.iter().all(|kind| listed.contains(kind)));
        assert!(statement(&key(&[], Request::List(ObjectKind::Table))).is_err());
    }
}
