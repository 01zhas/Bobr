//! The statements which make again what belongs to no schema: a database, role, tablespace,
//! extension, event trigger, publication, subscription, foreign wrapper or foreign server. A
//! password is never read: a role is made without one, a subscription with an empty connection
//! text, and of the options of a user mapping only the name of the remote user is read.

use super::ddl::grants;
use super::literal;

/// `name=value` texts of the catalog as `name 'value'`, or nothing.
fn options(array: &str) -> String {
    format!(
        "coalesce(' OPTIONS (' || (select pg_catalog.string_agg(pg_catalog.format('%I %L', \
         pg_catalog.split_part(z.o, '=', 1), pg_catalog.substr(z.o, \
         pg_catalog.strpos(z.o, '=') + 1)), ', ') from pg_catalog.unnest({array}) z(o)) \
         || ')', '')"
    )
}

/// The one object `o`: the rows of the catalog `from` with the name in `column`, its quoted name
/// as `q`.
fn object(from: &str, column: &str, name: &str) -> String {
    format!(
        "(select c.*, pg_catalog.quote_ident(c.{column}) as q from pg_catalog.{from} c \
         where c.{column} = {}) o",
        literal(name)
    )
}

/// The comment of an object which all databases share.
fn shared_comment(o: &str, catalog: &str, word: &str) -> String {
    format!(
        "select 4, '', pg_catalog.format('COMMENT ON {word} %s IS %L', o.q, d.description) \
         from {o} join pg_catalog.pg_shdescription d on d.objoid = o.oid \
         and d.classoid = 'pg_catalog.{catalog}'::pg_catalog.regclass"
    )
}

/// The comment of an object of one database.
fn comment(o: &str, catalog: &str, word: &str) -> String {
    format!(
        "select 4, '', pg_catalog.format('COMMENT ON {word} %s IS %L', o.q, d.description) \
         from {o} join pg_catalog.pg_description d on d.objoid = o.oid and d.objsubid = 0 \
         and d.classoid = 'pg_catalog.{catalog}'::pg_catalog.regclass"
    )
}

fn owner(o: &str, word: &str, column: &str) -> String {
    format!(
        "select 5, '', pg_catalog.format('ALTER {word} %s OWNER TO %I', o.q, \
         pg_catalog.pg_get_userbyid(o.{column})) from {o}"
    )
}

pub(super) fn database(name: &str) -> String {
    let o = object("pg_database", "datname", name);
    // The locale provider and its locale are columns of newer servers only.
    let locale = "case pg_catalog.to_jsonb(o) ->> 'datlocprovider' \
                  when 'i' then ' LOCALE_PROVIDER = icu ICU_LOCALE = ' || pg_catalog.quote_literal(\
                  coalesce(pg_catalog.to_jsonb(o) ->> 'datlocale', \
                  pg_catalog.to_jsonb(o) ->> 'daticulocale')) else '' end";
    [
        format!(
            "select 1, '', pg_catalog.format('CREATE DATABASE %s WITH OWNER = %I ENCODING = %L \
             LC_COLLATE = %L LC_CTYPE = %L%s%s%s', o.q, pg_catalog.pg_get_userbyid(o.datdba), \
             pg_catalog.pg_encoding_to_char(o.encoding), o.datcollate, o.datctype, {locale}, \
             (select ' TABLESPACE = ' || pg_catalog.quote_ident(s.spcname) \
             from pg_catalog.pg_tablespace s where s.oid = o.dattablespace \
             and s.spcname <> 'pg_default'), \
             ' CONNECTION LIMIT = ' || nullif(o.datconnlimit, -1)) from {o}"
        ),
        shared_comment(&o, "pg_database", "DATABASE"),
        grants(6, &o, "true", "'DATABASE'", "o.q", "o.datacl", "o.datdba"),
    ]
    .join(" union all ")
}

pub(super) fn role(name: &str) -> String {
    let o = object("pg_roles", "rolname", name);
    [
        format!("select 1, '', '-- The password of the role is not read.' from {o}"),
        format!(
            "select 2, '', pg_catalog.format('CREATE ROLE %s WITH %s %s %s %s %s %s %s%s%s', o.q, \
             case when o.rolcanlogin then 'LOGIN' else 'NOLOGIN' end, \
             case when o.rolsuper then 'SUPERUSER' else 'NOSUPERUSER' end, \
             case when o.rolcreatedb then 'CREATEDB' else 'NOCREATEDB' end, \
             case when o.rolcreaterole then 'CREATEROLE' else 'NOCREATEROLE' end, \
             case when o.rolinherit then 'INHERIT' else 'NOINHERIT' end, \
             case when o.rolreplication then 'REPLICATION' else 'NOREPLICATION' end, \
             case when o.rolbypassrls then 'BYPASSRLS' else 'NOBYPASSRLS' end, \
             ' CONNECTION LIMIT ' || nullif(o.rolconnlimit, -1), \
             ' VALID UNTIL ' || pg_catalog.quote_literal(o.rolvaliduntil::text)) from {o}"
        ),
        format!(
            "select 3, g.rolname::text, pg_catalog.format('GRANT %I TO %s%s', g.rolname, o.q, \
             case when m.admin_option then ' WITH ADMIN OPTION' end) from {o} \
             join pg_catalog.pg_auth_members m on m.member = o.oid \
             join pg_catalog.pg_roles g on g.oid = m.roleid"
        ),
        // Settings of the role in every database. A list such as `search_path` keeps its quotes.
        format!(
            "select 3, c.setting, pg_catalog.format('ALTER ROLE %s SET %s TO %s', o.q, \
             pg_catalog.split_part(c.setting, '=', 1), case when \
             pg_catalog.split_part(c.setting, '=', 1) in ('search_path', 'DateStyle') \
             then pg_catalog.substr(c.setting, pg_catalog.strpos(c.setting, '=') + 1) \
             else pg_catalog.quote_literal(pg_catalog.substr(c.setting, \
             pg_catalog.strpos(c.setting, '=') + 1)) end) from {o} \
             join pg_catalog.pg_db_role_setting s on s.setrole = o.oid and s.setdatabase = 0 \
             cross join lateral pg_catalog.unnest(s.setconfig) c(setting)"
        ),
        shared_comment(&o, "pg_authid", "ROLE"),
    ]
    .join(" union all ")
}

pub(super) fn tablespace(name: &str) -> String {
    let o = object("pg_tablespace", "spcname", name);
    [
        format!(
            "select 1, '', pg_catalog.format('CREATE TABLESPACE %s OWNER %I LOCATION %L%s', o.q, \
             pg_catalog.pg_get_userbyid(o.spcowner), pg_catalog.pg_tablespace_location(o.oid), \
             ' WITH (' || pg_catalog.array_to_string(o.spcoptions, ', ') || ')') from {o} \
             where pg_catalog.pg_tablespace_location(o.oid) <> ''"
        ),
        shared_comment(&o, "pg_tablespace", "TABLESPACE"),
        grants(
            6,
            &o,
            "true",
            "'TABLESPACE'",
            "o.q",
            "o.spcacl",
            "o.spcowner",
        ),
    ]
    .join(" union all ")
}

pub(super) fn extension(name: &str) -> String {
    let o = object("pg_extension", "extname", name);
    [
        format!(
            "select 1, '', pg_catalog.format('CREATE EXTENSION IF NOT EXISTS %s WITH SCHEMA %I \
             VERSION %L', o.q, n.nspname, o.extversion) from {o} \
             join pg_catalog.pg_namespace n on n.oid = o.extnamespace"
        ),
        comment(&o, "pg_extension", "EXTENSION"),
    ]
    .join(" union all ")
}

pub(super) fn event_trigger(name: &str) -> String {
    let o = object("pg_event_trigger", "evtname", name);
    [
        format!(
            "select 1, '', pg_catalog.format('CREATE EVENT TRIGGER %s ON %s%s EXECUTE FUNCTION \
             %s()', o.q, o.evtevent, ' WHEN TAG IN (' || (select pg_catalog.string_agg(\
             pg_catalog.quote_literal(t.tag), ', ') from pg_catalog.unnest(o.evttags) t(tag)) \
             || ')', (select pg_catalog.format('%I.%I', n.nspname, p.proname) \
             from pg_catalog.pg_proc p join pg_catalog.pg_namespace n on n.oid = p.pronamespace \
             where p.oid = o.evtfoid)) from {o}"
        ),
        format!(
            "select 2, '', pg_catalog.format('ALTER EVENT TRIGGER %s %s', o.q, \
             case o.evtenabled when 'D' then 'DISABLE' when 'R' then 'ENABLE REPLICA' \
             else 'ENABLE ALWAYS' end) from {o} where o.evtenabled <> 'O'"
        ),
        comment(&o, "pg_event_trigger", "EVENT TRIGGER"),
        owner(&o, "EVENT TRIGGER", "evtowner"),
    ]
    .join(" union all ")
}

pub(super) fn publication(name: &str) -> String {
    let o = object("pg_publication", "pubname", name);
    // Column lists and row filters of newer servers are not repeated, so such a publication
    // has no script rather than a wider one.
    let narrowed = "exists (select 1 from pg_catalog.pg_publication_rel r \
                    where r.prpubid = o.oid and (pg_catalog.to_jsonb(r) ->> 'prattrs' is not null \
                    or pg_catalog.to_jsonb(r) ->> 'prqual' is not null))";
    let schemas = "pg_catalog.to_regclass('pg_catalog.pg_publication_namespace')";
    [
        format!(
            "select 1, '', pg_catalog.format('CREATE PUBLICATION %s%s WITH (publish = %L%s)', \
             o.q, case when o.puballtables then ' FOR ALL TABLES' else \
             ' FOR TABLE ' || (select pg_catalog.string_agg(pg_catalog.format('%I.%I', \
             n.nspname, c.relname), ', ' order by n.nspname, c.relname) \
             from pg_catalog.pg_publication_rel r \
             join pg_catalog.pg_class c on c.oid = r.prrelid \
             join pg_catalog.pg_namespace n on n.oid = c.relnamespace where r.prpubid = o.oid) \
             end, pg_catalog.concat_ws(', ', case when o.pubinsert then 'insert' end, \
             case when o.pubupdate then 'update' end, case when o.pubdelete then 'delete' end, \
             case when (pg_catalog.to_jsonb(o) ->> 'pubtruncate')::boolean then 'truncate' end), \
             case when (pg_catalog.to_jsonb(o) ->> 'pubviaroot')::boolean \
             then ', publish_via_partition_root = true' end) from {o} where not {narrowed} \
             and ({schemas} is null or not exists (select 1 from pg_catalog.pg_depend d \
             where d.refclassid = 'pg_catalog.pg_publication'::pg_catalog.regclass \
             and d.refobjid = o.oid and d.classid = {schemas}))"
        ),
        comment(&o, "pg_publication", "PUBLICATION"),
        owner(&o, "PUBLICATION", "pubowner"),
    ]
    .join(" union all ")
}

pub(super) fn foreign_wrapper(name: &str) -> String {
    let o = object("pg_foreign_data_wrapper", "fdwname", name);
    let function = |column: &str, word: &str| {
        format!(
            "(select ' {word} ' || pg_catalog.format('%I.%I', n.nspname, p.proname) \
             from pg_catalog.pg_proc p join pg_catalog.pg_namespace n on n.oid = p.pronamespace \
             where p.oid = o.{column})"
        )
    };
    [
        format!(
            "select 1, '', pg_catalog.format('CREATE FOREIGN DATA WRAPPER %s%s%s%s', o.q, {}, {}, \
             {}) from {o}",
            function("fdwhandler", "HANDLER"),
            function("fdwvalidator", "VALIDATOR"),
            options("o.fdwoptions"),
        ),
        comment(&o, "pg_foreign_data_wrapper", "FOREIGN DATA WRAPPER"),
        owner(&o, "FOREIGN DATA WRAPPER", "fdwowner"),
        grants(
            6,
            &o,
            "true",
            "'FOREIGN DATA WRAPPER'",
            "o.q",
            "o.fdwacl",
            "o.fdwowner",
        ),
    ]
    .join(" union all ")
}

/// The connection text is not selected. With `connect = false` the server takes the empty one.
pub(super) fn subscription(name: &str) -> String {
    let o = format!(
        "(select c.oid, c.subname, c.subowner, c.subslotname, c.subpublications, \
         pg_catalog.quote_ident(c.subname) as q from pg_catalog.pg_subscription c \
         where c.subname = {} and c.subdbid = (select d.oid from pg_catalog.pg_database d \
         where d.datname = pg_catalog.current_database())) o",
        literal(name)
    );
    [
        format!(
            "select 1, '', '-- The connection text is not read: it may hold a password.' from {o}"
        ),
        format!(
            "select 2, '', pg_catalog.format('CREATE SUBSCRIPTION %s CONNECTION %L \
             PUBLICATION %s WITH (connect = false, slot_name = %s)', o.q, '', \
             (select pg_catalog.string_agg(pg_catalog.quote_ident(p.name), ', ') \
             from pg_catalog.unnest(o.subpublications) p(name)), \
             coalesce(pg_catalog.quote_literal(o.subslotname::text), 'NONE')) from {o}"
        ),
        shared_comment(&o, "pg_subscription", "SUBSCRIPTION"),
        owner(&o, "SUBSCRIPTION", "subowner"),
    ]
    .join(" union all ")
}

/// Of the options of a user mapping only `user` leaves the server: the others hold passwords.
pub(super) fn foreign_server(name: &str) -> String {
    let o = object("pg_foreign_server", "srvname", name);
    [
        format!(
            "select 1, '', pg_catalog.format('CREATE SERVER %s%s%s FOREIGN DATA WRAPPER %I%s', \
             o.q, ' TYPE ' || pg_catalog.quote_literal(o.srvtype), \
             ' VERSION ' || pg_catalog.quote_literal(o.srvversion), w.fdwname, {}) from {o} \
             join pg_catalog.pg_foreign_data_wrapper w on w.oid = o.srvfdw",
            options("o.srvoptions"),
        ),
        format!(
            "select 2, m.usename::text, pg_catalog.format('CREATE USER MAPPING FOR %s SERVER \
             %s%s', case when m.umuser = 0 then 'PUBLIC' else \
             pg_catalog.quote_ident(m.usename) end, o.q, (select pg_catalog.format(\
             ' OPTIONS (\"user\" %L)', pg_catalog.substr(z.o, 6)) \
             from pg_catalog.unnest(m.umoptions) z(o) \
             where pg_catalog.starts_with(z.o, 'user='))) from {o} \
             join pg_catalog.pg_user_mappings m on m.srvid = o.oid"
        ),
        comment(&o, "pg_foreign_server", "SERVER"),
        owner(&o, "SERVER", "srvowner"),
        grants(
            6,
            &o,
            "true",
            "'FOREIGN SERVER'",
            "o.q",
            "o.srvacl",
            "o.srvowner",
        ),
    ]
    .join(" union all ")
}
