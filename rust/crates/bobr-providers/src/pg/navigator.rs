//! The navigator: `[schema, object, detail]`, and at the top also databases and roles. A
//! connection browses the database it was opened to. A path which starts with a database is
//! read on a session of that database, which the caller opens.

use std::time::Duration;

use bobr_catalog::{Answer, Key, Object, ObjectKind, Request, Segment};
use bobr_core::{Error, ErrorCode};
use bobr_data::Value;
use bobr_jdbc::protocol::Column;
use bobr_jdbc::supervisor::{Session, Supervisor};

use super::{literal, rows};

/// What the navigator may ask this provider for. Anything else is an error, not an empty list.
pub const KINDS: [ObjectKind; 29] = [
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
    ObjectKind::Database,
    ObjectKind::Role,
    ObjectKind::Privilege,
    ObjectKind::Tablespace,
    ObjectKind::Extension,
    ObjectKind::EventTrigger,
    ObjectKind::ForeignWrapper,
    ObjectKind::ForeignServer,
    ObjectKind::Publication,
    ObjectKind::Subscription,
    ObjectKind::ServerSession,
    ObjectKind::Lock,
    ObjectKind::Policy,
    ObjectKind::Rule,
    ObjectKind::Dependency,
    ObjectKind::Reference,
    ObjectKind::ForeignTable,
    ObjectKind::Aggregate,
];

/// The database a path is in, if it starts with one, and the path inside it.
pub fn within(path: &[Segment]) -> (Option<&str>, &[Segment]) {
    match path {
        [database, inside @ ..] if database.kind == ObjectKind::Database => {
            (Some(&database.name), inside)
        }
        _ => (None, path),
    }
}

pub fn children(path: &[Segment]) -> &'static [ObjectKind] {
    use ObjectKind::*;
    match within(path) {
        // what belongs to one database and not to the whole server
        (Some(_), []) => &[
            Schema,
            Extension,
            EventTrigger,
            ForeignWrapper,
            Publication,
            Subscription,
        ],
        (Some(_), [first, ..]) if !matches!(first.kind, Schema | ForeignWrapper) => &[],
        (_, inside) => children_inside(inside),
    }
}

fn children_inside(path: &[Segment]) -> &'static [ObjectKind] {
    use ObjectKind::*;
    match path {
        [] => &[
            Schema,
            Database,
            Role,
            Tablespace,
            Extension,
            EventTrigger,
            ForeignWrapper,
            Publication,
            Subscription,
            ServerSession,
            Lock,
        ],
        [wrapper] if wrapper.kind == ForeignWrapper => &[ForeignServer],
        [role] if role.kind == Role => &[Privilege],
        [schema] if schema.kind == Schema => &[
            Table,
            ForeignTable,
            View,
            Procedure,
            Aggregate,
            Sequence,
            DataType,
            Privilege,
        ],
        [_, relation] if matches!(relation.kind, Table | ForeignTable) => &[
            Column, Key, Index, Partition, Trigger, Policy, Rule, Dependency, Reference, Privilege,
        ],
        [_, relation] if relation.kind == View => &[Column, Trigger, Rule, Dependency, Privilege],
        [_, object] if matches!(object.kind, Sequence | Procedure | Aggregate) => &[Privilege],
        _ => &[],
    }
}

/// The rights listed in `acl` as rows of the alias `a`, the grantee first. `more` are further
/// columns, `from` is where `acl` comes from.
fn privileges(acl: &str, more: &str, from: &str) -> String {
    format!(
        "select coalesce((select r.rolname::text from pg_catalog.pg_roles r \
         where r.oid = a.grantee), 'PUBLIC') as grantee, a.privilege_type as privilege, \
         a.is_grantable as grantable, pg_catalog.pg_get_userbyid(a.grantor) as grantor{more} \
         from {from} cross join lateral pg_catalog.aclexplode({acl}) a"
    )
}

/// The rights which were granted to a role itself, on schemas, relations, columns and functions.
/// What it has as the owner of an object or through another role is not repeated here.
fn role_privileges(role: &str) -> String {
    let row = |name: &str, object: &str, more: &str, acl: &str, from: &str| {
        format!(
            "select {name} as name, a.privilege_type as privilege, a.is_grantable as grantable, \
             {object} as object, {more} as \"column\" from {from} \
             cross join lateral pg_catalog.aclexplode({acl}) a where a.grantee = \
             (select r.oid from pg_catalog.pg_roles r where r.rolname = {role})"
        )
    };
    let relations = "pg_catalog.pg_class c \
                     join pg_catalog.pg_namespace n on n.oid = c.relnamespace";
    let name = "pg_catalog.format('%I.%I', n.nspname, c.relname)";
    let kind = "case when c.relkind = 'S' then 'SEQUENCE' else 'TABLE' end";
    [
        row(
            "pg_catalog.quote_ident(n.nspname)",
            "'SCHEMA'",
            "null::text",
            "n.nspacl",
            "pg_catalog.pg_namespace n",
        ),
        row(name, kind, "null", "c.relacl", relations),
        row(
            name,
            "'COLUMN'",
            "t.attname::text",
            "t.attacl",
            &format!("{relations} join pg_catalog.pg_attribute t on t.attrelid = c.oid"),
        ),
        row(
            "pg_catalog.format('%I.%I(%s)', n.nspname, p.proname, \
             pg_catalog.pg_get_function_identity_arguments(p.oid))",
            "'FUNCTION'",
            "null",
            "p.proacl",
            "pg_catalog.pg_proc p join pg_catalog.pg_namespace n on n.oid = p.pronamespace",
        ),
    ]
    .join(" union all ")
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
    let (_, path) = within(&key.path);
    let schema = path.first().map(|segment| literal(&segment.name));
    let schema = schema.unwrap_or_default();
    let relation = path.get(1).map(|segment| literal(&segment.name));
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
    let parent = path.last().map(|segment| segment.kind);
    let (mut sql, name_column, order) = match kind {
        ObjectKind::Database => (
            "select d.datname, pg_catalog.pg_get_userbyid(d.datdba) as owner, \
             pg_catalog.pg_encoding_to_char(d.encoding) as encoding, \
             d.datcollate as collation, d.datname = pg_catalog.current_database() as current, \
             d.datallowconn as connectable, \
             case when pg_catalog.current_setting('bobr.database_statistics', true) = 'on' \
             and pg_catalog.has_database_privilege(d.oid, 'CONNECT') then \
             pg_catalog.pg_size_pretty(pg_catalog.pg_database_size(d.oid)) end as size, \
             pg_catalog.shobj_description(d.oid, 'pg_database') as comment \
             from pg_catalog.pg_database d where not d.datistemplate \
             or pg_catalog.current_setting('bobr.show_templates', true) = 'on'"
                .to_owned(),
            "d.datname",
            "1",
        ),
        ObjectKind::Role => (
            "select r.rolname, r.rolsuper as superuser, r.rolcreatedb as createdb, \
             r.rolcreaterole as createrole, r.rolcanlogin as login, r.rolinherit as inherit, \
             r.rolreplication as replication, r.rolbypassrls as bypass_rls, \
             r.rolconnlimit as connection_limit, r.rolvaliduntil::text as valid_until, \
             (select pg_catalog.array_to_json(pg_catalog.array_agg(g.rolname order by g.rolname))\
             ::text from pg_catalog.pg_auth_members m join pg_catalog.pg_roles g \
             on g.oid = m.roleid where m.member = r.oid) as member_of, \
             pg_catalog.shobj_description(r.oid, 'pg_authid') as comment, \
             r.rolname like E'pg\\\\_%' as system from pg_catalog.pg_roles r where true"
                .to_owned(),
            "r.rolname",
            "1",
        ),
        ObjectKind::Privilege => {
            let of = path.last().map(|segment| literal(&segment.name));
            let of = of.unwrap_or_default();
            let rows = match parent {
                Some(ObjectKind::Role) => role_privileges(&of),
                Some(ObjectKind::Schema) => privileges(
                    "coalesce(n.nspacl, pg_catalog.acldefault('n', n.nspowner))",
                    "",
                    &format!("(select * from pg_catalog.pg_namespace where nspname = {of}) n"),
                ),
                Some(ObjectKind::Procedure | ObjectKind::Aggregate) => privileges(
                    "coalesce(p.proacl, pg_catalog.acldefault('f', p.proowner))",
                    ", pg_catalog.pg_get_function_identity_arguments(p.oid) as signature",
                    &format!(
                        "(select p.* from pg_catalog.pg_proc p join pg_catalog.pg_namespace n \
                         on n.oid = p.pronamespace where {in_schema} and p.proname = {of}) p"
                    ),
                ),
                _ => {
                    // The relation itself, then the rights on single columns.
                    let whole = privileges(
                        "coalesce(c.relacl, pg_catalog.acldefault(case when c.relkind = 'S' \
                         then 's'::\"char\" else 'r'::\"char\" end, c.relowner))",
                        ", null::text as \"column\"",
                        &format!("(select * from pg_catalog.pg_class where oid = {owner}) c"),
                    );
                    let columns = privileges(
                        "t.attacl",
                        ", t.attname::text",
                        &format!(
                            "(select * from pg_catalog.pg_attribute where attrelid = {owner} \
                             and attacl is not null) t"
                        ),
                    );
                    format!("{whole} union all {columns}")
                }
            };
            (
                format!("select * from ({rows}) x where true"),
                if parent == Some(ObjectKind::Role) {
                    "x.name"
                } else {
                    "x.grantee"
                },
                "1, 2",
            )
        }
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
            // the size needs a lock of the table, so one which is being changed has none
            relations(
                "'r', 'p'",
                ", case when not exists (select from pg_catalog.pg_locks l \
                 where l.relation = c.oid and l.mode = 'AccessExclusiveLock' and l.granted) \
                 then pg_catalog.pg_size_pretty(pg_catalog.pg_total_relation_size(c.oid)) \
                 end as size",
            ) + " and not c.relispartition",
            "c.relname",
            "1",
        ),
        ObjectKind::ForeignTable => (
            relations("'f'", "") + " and not c.relispartition",
            "c.relname",
            "1",
        ),
        ObjectKind::View => (
            relations(
                "'v', 'm'",
                &(source("definition", "pg_catalog.pg_get_viewdef(c.oid, true)")
                    + &source("options", "pg_catalog.array_to_string(c.reloptions, ', ')")),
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
        ObjectKind::Procedure | ObjectKind::Aggregate => (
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
                 join pg_catalog.pg_language l on l.oid = p.prolang where {in_schema} \
                 and p.prokind {} 'a'",
                source(
                    "definition",
                    "case when p.prokind <> 'a' then pg_catalog.pg_get_functiondef(p.oid) end"
                ),
                if kind == ObjectKind::Aggregate {
                    "="
                } else {
                    "<>"
                }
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
        // The connection text of a subscription may hold a password and is never read.
        ObjectKind::Subscription => (
            "select s.subname, pg_catalog.pg_get_userbyid(s.subowner) as owner, \
             s.subenabled as enabled, pg_catalog.array_to_json(s.subpublications)::text \
             as publications from pg_catalog.pg_subscription s where s.subdbid = \
             (select d.oid from pg_catalog.pg_database d \
             where d.datname = pg_catalog.current_database())"
                .to_owned(),
            "s.subname",
            "1",
        ),
        ObjectKind::Publication => (
            "select p.pubname, pg_catalog.pg_get_userbyid(p.pubowner) as owner, \
             p.puballtables as all_tables, p.pubinsert as \"insert\", \
             p.pubupdate as \"update\", p.pubdelete as \"delete\", \
             (select pg_catalog.array_to_json(pg_catalog.array_agg(\
             pg_catalog.format('%I.%I', t.schemaname, t.tablename) order by 1))::text \
             from pg_catalog.pg_publication_tables t where t.pubname = p.pubname) as tables \
             from pg_catalog.pg_publication p where true"
                .to_owned(),
            "p.pubname",
            "1",
        ),
        ObjectKind::Tablespace => (
            "select t.spcname, pg_catalog.pg_get_userbyid(t.spcowner) as owner, \
             pg_catalog.pg_tablespace_location(t.oid) as location, \
             t.spcoptions::text as options, \
             pg_catalog.shobj_description(t.oid, 'pg_tablespace') as comment \
             from pg_catalog.pg_tablespace t where true"
                .to_owned(),
            "t.spcname",
            "1",
        ),
        ObjectKind::Extension => (
            "select e.extname, e.extversion as version, n.nspname as schema, \
             pg_catalog.obj_description(e.oid, 'pg_extension') as comment \
             from pg_catalog.pg_extension e join pg_catalog.pg_namespace n \
             on n.oid = e.extnamespace where true"
                .to_owned(),
            "e.extname",
            "1",
        ),
        ObjectKind::EventTrigger => (
            "select t.evtname, t.evtevent as event, t.evtenabled <> 'D' as enabled, \
             t.evtfoid::regproc::text as function, \
             pg_catalog.array_to_json(t.evttags)::text as tags, \
             pg_catalog.pg_get_userbyid(t.evtowner) as owner \
             from pg_catalog.pg_event_trigger t where true"
                .to_owned(),
            "t.evtname",
            "1",
        ),
        ObjectKind::ForeignWrapper => (
            "select w.fdwname, pg_catalog.pg_get_userbyid(w.fdwowner) as owner, \
             w.fdwoptions::text as options \
             from pg_catalog.pg_foreign_data_wrapper w where true"
                .to_owned(),
            "w.fdwname",
            "1",
        ),
        ObjectKind::ForeignServer => (
            format!(
                "select s.srvname, pg_catalog.pg_get_userbyid(s.srvowner) as owner, \
                 s.srvtype as type, s.srvversion as version, s.srvoptions::text as options \
                 from pg_catalog.pg_foreign_server s \
                 join pg_catalog.pg_foreign_data_wrapper w on w.oid = s.srvfdw \
                 where w.fdwname = {schema}"
            ),
            "s.srvname",
            "1",
        ),
        ObjectKind::ServerSession => (
            "select a.pid::text, a.datname as database, a.usename as \"user\", \
             a.application_name as application, a.client_addr::text as client, a.state, \
             a.backend_start::text as started, a.wait_event as waiting, a.query \
             from pg_catalog.pg_stat_activity a where a.backend_type = 'client backend'"
                .to_owned(),
            "a.pid::text",
            "1",
        ),
        ObjectKind::Lock => (
            "select x.name, x.pid, x.mode, x.type, x.relation, x.granted from (select distinct \
             pg_catalog.format('%s: %s %s', l.pid, l.mode, \
             coalesce(l.relation::regclass::text, l.locktype)) as name, l.pid, l.mode, \
             l.locktype as type, l.relation::regclass::text as relation, l.granted \
             from pg_catalog.pg_locks l where l.pid <> pg_catalog.pg_backend_pid()) x \
             where true"
                .to_owned(),
            "x.name",
            "1",
        ),
        ObjectKind::Policy => (
            format!(
                "select p.polname, case p.polcmd when 'r' then 'SELECT' when 'a' then \
                 'INSERT' when 'w' then 'UPDATE' when 'd' then 'DELETE' else 'ALL' end \
                 as command, p.polpermissive as permissive, \
                 (select pg_catalog.array_to_json(pg_catalog.array_agg(r.rolname \
                 order by r.rolname))::text from pg_catalog.pg_roles r \
                 where r.oid = any(p.polroles)) as roles, \
                 pg_catalog.pg_get_expr(p.polqual, p.polrelid) as using, \
                 pg_catalog.pg_get_expr(p.polwithcheck, p.polrelid) as \"check\" \
                 from pg_catalog.pg_policy p where p.polrelid = {owner}"
            ),
            "p.polname",
            "1",
        ),
        // The rule which makes a view a view is its definition, not a rule of the user.
        ObjectKind::Rule => (
            format!(
                "select r.rulename, pg_catalog.pg_get_ruledef(r.oid, true) as definition \
                 from pg_catalog.pg_rewrite r where r.ev_class = {owner} \
                 and r.rulename <> '_RETURN'"
            ),
            "r.rulename",
            "1",
        ),
        // Its own parts, such as the rule of a view or the type of its rows, are not listed.
        ObjectKind::Dependency => (
            format!(
                "select x.name, x.type from (select distinct \
                 pg_catalog.pg_describe_object(d.classid, d.objid, d.objsubid) as name, \
                 (pg_catalog.pg_identify_object(d.classid, d.objid, d.objsubid)).type \
                 from pg_catalog.pg_depend d where d.refclassid = \
                 'pg_catalog.pg_class'::regclass and d.refobjid = {owner} \
                 and d.deptype in ('n', 'a') and not (d.classid = \
                 'pg_catalog.pg_rewrite'::regclass and d.objid in (select r.oid \
                 from pg_catalog.pg_rewrite r where r.ev_class = d.refobjid))) x where true"
            ),
            "x.name",
            "1",
        ),
        // Foreign keys of other tables which point here; those of its partitions come with it.
        ObjectKind::Reference => (
            format!(
                "select k.conname, n.nspname as schema, c.relname as \"table\", \
                 pg_catalog.pg_get_constraintdef(k.oid, true) as definition \
                 from pg_catalog.pg_constraint k \
                 join pg_catalog.pg_class c on c.oid = k.conrelid \
                 join pg_catalog.pg_namespace n on n.oid = c.relnamespace \
                 where k.confrelid = {owner} and k.contype = 'f' and not c.relispartition"
            ),
            "k.conname",
            "2, 3, 1",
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
    fn a_path_in_a_database_reads_as_one_without_it() {
        let inside = [(ObjectKind::Schema, "s"), (ObjectKind::Table, "t")];
        let mut outside = vec![(ObjectKind::Database, "d")];
        outside.extend(inside);
        let request = Request::List(ObjectKind::Column);
        assert_eq!(
            statement(&key(&inside, request.clone())).unwrap().1,
            statement(&key(&outside, request)).unwrap().1
        );
        let role = [(ObjectKind::Database, "d"), (ObjectKind::Role, "r")];
        assert!(statement(&key(&role, Request::List(ObjectKind::Privilege))).is_err());
    }

    #[test]
    fn every_listed_kind_has_a_statement() {
        let paths: [&[(ObjectKind, &str)]; 10] = [
            &[],
            &[(ObjectKind::ForeignWrapper, "w")],
            &[(ObjectKind::Role, "r")],
            &[(ObjectKind::Schema, "s"), (ObjectKind::Sequence, "q")],
            &[(ObjectKind::Schema, "s"), (ObjectKind::Procedure, "f")],
            &[(ObjectKind::Schema, "s")],
            &[(ObjectKind::Schema, "s"), (ObjectKind::Table, "t")],
            &[(ObjectKind::Schema, "s"), (ObjectKind::View, "v")],
            &[(ObjectKind::Database, "d")],
            &[(ObjectKind::Database, "d"), (ObjectKind::Schema, "s")],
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
