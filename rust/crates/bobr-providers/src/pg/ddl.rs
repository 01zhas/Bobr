//! The statements which make a table, a view or a function again.
//!
//! The texts of the server (`pg_get_viewdef` and the like) qualify names only outside the search
//! path, so it is emptied while they are read, as `pg_dump` does. A long statement is read in
//! pieces, which the worker never cuts.

use std::time::Duration;

use bobr_catalog::ObjectKind;
use bobr_core::{Error, ErrorCode};
use bobr_data::Value;
use bobr_jdbc::supervisor::{Session, Supervisor};

use super::plan::error_of;
use super::{literal, rows};

/// Characters of one piece: below the preview of the worker even when each takes two units.
const PIECE: usize = 30_000;

/// `REVOKE` and `GRANT` which give the object `kind name` the rights of `acl`, or nothing when it
/// has the default ones. `ord` places them among the other statements.
fn grants(
    ord: u8,
    from: &str,
    only: &str,
    kind: &str,
    name: &str,
    acl: &str,
    owner: &str,
) -> String {
    format!(
        "select {ord}, '0', pg_catalog.format('REVOKE ALL ON %s %s FROM PUBLIC, %I', {kind}, \
         {name}, pg_catalog.pg_get_userbyid({owner})) from {from} where {only} and {acl} is not null \
         union all select {ord}, '1' || x.grantee, pg_catalog.format('GRANT %s ON %s %s TO %s%s', \
         x.privileges, x.kind, x.name, x.grantee, \
         case when x.grantable then ' WITH GRANT OPTION' end) from (\
         select {kind} as kind, {name} as name, \
         case when a.grantee = 0 then 'PUBLIC' else \
         pg_catalog.quote_ident(pg_catalog.pg_get_userbyid(a.grantee)) end as grantee, \
         a.is_grantable as grantable, \
         pg_catalog.string_agg(a.privilege_type, ', ' order by a.privilege_type) as privileges \
         from {from} cross join lateral pg_catalog.aclexplode({acl}) a where {only} \
         group by 1, 2, 3, 4) x"
    )
}

/// A table, view or materialized view: rows of `(place, order within it, statement)`.
fn relation(schema: &str, name: &str, view: bool) -> String {
    let kinds = if view { "'v', 'm'" } else { "'r', 'p'" };
    // The relation itself, with its qualified name.
    let t = format!(
        "(select c.*, pg_catalog.format('%I.%I', n.nspname, c.relname) as q \
         from pg_catalog.pg_class c join pg_catalog.pg_namespace n on n.oid = c.relnamespace \
         where n.nspname = {} and c.relname = {} and c.relkind in ({kinds})) t",
        literal(schema),
        literal(name)
    );
    let word = "case t.relkind when 'v' then 'VIEW' when 'm' then 'MATERIALIZED VIEW' \
                else 'TABLE' end";
    let options = "case when t.reloptions is not null then \
                   ' WITH (' || pg_catalog.array_to_string(t.reloptions, ', ') || ')' \
                   else '' end";
    let space = "coalesce((select ' TABLESPACE ' || pg_catalog.quote_ident(s.spcname) \
                 from pg_catalog.pg_tablespace s where s.oid = t.reltablespace), '')";
    let mut parts = Vec::new();
    if view {
        parts.push(format!(
            "select 2, '', pg_catalog.format(E'CREATE %s %s%s%s AS\\n%s%s', {word}, t.q, \
             {options}, {space}, pg_catalog.rtrim(pg_catalog.pg_get_viewdef(t.oid, true), ';'), \
             case when t.relkind <> 'm' then '' when t.relispopulated then E'\\nWITH DATA' \
             else E'\\nWITH NO DATA' end) from {t}"
        ));
    } else {
        // Sequences of `serial` columns are made before the table and tied to it after.
        let serial = format!(
            "from {t} join pg_catalog.pg_depend d on d.refobjid = t.oid and d.deptype = 'a' \
             join pg_catalog.pg_class s on s.oid = d.objid and s.relkind = 'S' \
             join pg_catalog.pg_namespace sn on sn.oid = s.relnamespace \
             join pg_catalog.pg_sequence q on q.seqrelid = s.oid \
             join pg_catalog.pg_attribute a on a.attrelid = t.oid and a.attnum = d.refobjsubid"
        );
        let sequence = "' AS ' || pg_catalog.format_type(q.seqtypid, null) || \
                        pg_catalog.format(' INCREMENT BY %s MINVALUE %s MAXVALUE %s START WITH %s \
                        CACHE %s%s', q.seqincrement, q.seqmin, q.seqmax, q.seqstart, q.seqcache, \
                        case when q.seqcycle then ' CYCLE' end)";
        parts.push(format!(
            "select 1, s.relname::text, pg_catalog.format('CREATE SEQUENCE %I.%I', sn.nspname, \
             s.relname) || {sequence} {serial}"
        ));
        parts.push(format!(
            "select 3, s.relname::text, pg_catalog.format('ALTER SEQUENCE %I.%I OWNED BY %s.%I', \
             sn.nspname, s.relname, t.q, a.attname) {serial}"
        ));
        let identity = "coalesce((select pg_catalog.format(' GENERATED %s AS IDENTITY \
             (SEQUENCE NAME %I.%I INCREMENT BY %s MINVALUE %s MAXVALUE %s START WITH %s \
             CACHE %s%s)', case a.attidentity when 'a' then 'ALWAYS' else 'BY DEFAULT' end, \
             sn.nspname, s.relname, q.seqincrement, q.seqmin, q.seqmax, q.seqstart, q.seqcache, \
             case when q.seqcycle then ' CYCLE' end) \
             from pg_catalog.pg_depend d join pg_catalog.pg_class s on s.oid = d.objid \
             join pg_catalog.pg_namespace sn on sn.oid = s.relnamespace \
             join pg_catalog.pg_sequence q on q.seqrelid = s.oid \
             where d.refobjid = t.oid and d.refobjsubid = a.attnum and d.deptype = 'i'), '')";
        let columns = format!(
            "select 0 as part, a.attnum::text as key, a.attnum as place, \
             pg_catalog.format('%I %s', a.attname, \
             pg_catalog.format_type(a.atttypid, a.atttypmod)) \
             || coalesce((select pg_catalog.format(' COLLATE %I.%I', cn.nspname, co.collname) \
             from pg_catalog.pg_collation co \
             join pg_catalog.pg_namespace cn on cn.oid = co.collnamespace \
             join pg_catalog.pg_type y on y.oid = a.atttypid \
             where co.oid = a.attcollation and a.attcollation <> y.typcollation), '') \
             || {identity} \
             || coalesce((select case when a.attgenerated = '' then ' DEFAULT ' || e \
             else ' GENERATED ALWAYS AS (' || e || ')' || \
             case a.attgenerated when 's' then ' STORED' else ' VIRTUAL' end end \
             from (select pg_catalog.pg_get_expr(ad.adbin, ad.adrelid) as e \
             from pg_catalog.pg_attrdef ad \
             where ad.adrelid = t.oid and ad.adnum = a.attnum) z), '') \
             || case when a.attnotnull then ' NOT NULL' else '' end as line \
             from pg_catalog.pg_attribute a where a.attrelid = t.oid and a.attnum > 0 \
             and not a.attisdropped and a.attislocal and not t.relispartition"
        );
        let body = format!(
            "(select pg_catalog.string_agg(l.line, E',\\n    ' order by l.part, l.place, l.key) \
             from ({columns} union all select 1, k.conname::text, 0, \
             pg_catalog.format('CONSTRAINT %I %s', k.conname, \
             pg_catalog.pg_get_constraintdef(k.oid)) from pg_catalog.pg_constraint k \
             where k.conrelid = t.oid and k.contype in ('p', 'u', 'f', 'c', 'x') \
             and k.conislocal) l)"
        );
        let parents = "(select pg_catalog.string_agg(pg_catalog.format('%I.%I', pn.nspname, \
             p.relname), ', ' order by h.inhseqno) from pg_catalog.pg_inherits h \
             join pg_catalog.pg_class p on p.oid = h.inhparent \
             join pg_catalog.pg_namespace pn on pn.oid = p.relnamespace \
             where h.inhrelid = t.oid)";
        parts.push(format!(
            "select 2, '', case when t.relpersistence = 'u' then 'CREATE UNLOGGED TABLE ' \
             else 'CREATE TABLE ' end || t.q \
             || case when t.relispartition then ' PARTITION OF ' || {parents} \
             || coalesce(E' (\\n    ' || {body} || E'\\n)', '') || ' ' \
             || pg_catalog.pg_get_expr(t.relpartbound, t.oid) \
             else coalesce(E' (\\n    ' || {body} || E'\\n)', ' ()') \
             || coalesce(' INHERITS (' || {parents} || ')', '') end \
             || case when t.relkind = 'p' then \
             ' PARTITION BY ' || pg_catalog.pg_get_partkeydef(t.oid) else '' end \
             || {options} || {space} from {t}"
        ));
    }
    parts.push(format!(
        "select 4, '', pg_catalog.format('COMMENT ON %s %s IS %L', {word}, t.q, d.description) \
         from {t} join pg_catalog.pg_description d on d.objoid = t.oid and d.objsubid = 0 \
         and d.classoid = 'pg_catalog.pg_class'::pg_catalog.regclass"
    ));
    parts.push(format!(
        "select 5, pg_catalog.lpad(a.attnum::text, 5, '0'), \
         pg_catalog.format('COMMENT ON COLUMN %s.%I IS %L', t.q, a.attname, d.description) \
         from {t} join pg_catalog.pg_attribute a on a.attrelid = t.oid and a.attnum > 0 \
         join pg_catalog.pg_description d on d.objoid = t.oid and d.objsubid = a.attnum \
         and d.classoid = 'pg_catalog.pg_class'::pg_catalog.regclass"
    ));
    // Indexes of constraints and of the parent of a partition come with those.
    parts.push(format!(
        "select 6, i.indexrelid::pg_catalog.regclass::text, \
         pg_catalog.pg_get_indexdef(i.indexrelid) from {t} \
         join pg_catalog.pg_index i on i.indrelid = t.oid \
         where not exists (select 1 from pg_catalog.pg_constraint k \
         where k.conindid = i.indexrelid and k.conrelid = t.oid) \
         and not exists (select 1 from pg_catalog.pg_inherits h where h.inhrelid = i.indexrelid)"
    ));
    parts.push(format!(
        "select 7, i.indexrelid::pg_catalog.regclass::text, \
         pg_catalog.format('COMMENT ON INDEX %s IS %L', i.indexrelid::pg_catalog.regclass, \
         d.description) from {t} join pg_catalog.pg_index i on i.indrelid = t.oid \
         join pg_catalog.pg_description d on d.objoid = i.indexrelid \
         and d.classoid = 'pg_catalog.pg_class'::pg_catalog.regclass"
    ));
    parts.push(format!(
        "select 8, k.conname::text, pg_catalog.format('COMMENT ON CONSTRAINT %I ON %s IS %L', \
         k.conname, t.q, d.description) from {t} \
         join pg_catalog.pg_constraint k on k.conrelid = t.oid \
         join pg_catalog.pg_description d on d.objoid = k.oid \
         and d.classoid = 'pg_catalog.pg_constraint'::pg_catalog.regclass"
    ));
    let triggers = format!(
        "from {t} join pg_catalog.pg_trigger g on g.tgrelid = t.oid and not g.tgisinternal \
         and coalesce(pg_catalog.to_jsonb(g) ->> 'tgparentid', '0') = '0'"
    );
    parts.push(format!(
        "select 9, g.tgname::text, pg_catalog.pg_get_triggerdef(g.oid) {triggers}"
    ));
    parts.push(format!(
        "select 10, g.tgname::text, \
         pg_catalog.format('ALTER TABLE %s DISABLE TRIGGER %I', t.q, g.tgname) \
         {triggers} where g.tgenabled = 'D'"
    ));
    parts.push(format!(
        "select 11, '', pg_catalog.format('ALTER %s %s OWNER TO %I', {word}, t.q, \
         pg_catalog.pg_get_userbyid(t.relowner)) from {t}"
    ));
    parts.push(grants(
        12,
        &t,
        "true",
        "'TABLE'",
        "t.q",
        "t.relacl",
        "t.relowner",
    ));
    parts.push(format!(
        "select 13, pg_catalog.lpad(a.attnum::text, 5, '0') || x.grantee::text || x.privilege_type, \
         pg_catalog.format('GRANT %s (%I) ON TABLE %s TO %s%s', x.privilege_type, a.attname, t.q, \
         case when x.grantee = 0 then 'PUBLIC' else \
         pg_catalog.quote_ident(pg_catalog.pg_get_userbyid(x.grantee)) end, \
         case when x.is_grantable then ' WITH GRANT OPTION' end) from {t} \
         join pg_catalog.pg_attribute a on a.attrelid = t.oid and a.attacl is not null \
         cross join lateral pg_catalog.aclexplode(a.attacl) x"
    ));
    // What is left out is said in the text itself.
    parts.push(format!(
        "select 0, m.what, '-- Not included: ' || m.what from {t} cross join lateral (values \
         ('row level security and policies', t.relrowsecurity or exists (select 1 \
         from pg_catalog.pg_policy p where p.polrelid = t.oid)), \
         ('rules', t.relkind in ('r', 'p') and t.relhasrules), \
         ('extended statistics', exists (select 1 from pg_catalog.pg_statistic_ext e \
         where e.stxrelid = t.oid)), \
         ('replica identity', t.relreplident not in ('d', 'n'))) m(what, present) \
         where m.present"
    ));
    parts.join(" union all ")
}

/// Every overload of a function or procedure.
fn function(schema: &str, name: &str) -> String {
    let p = format!(
        "(select p.*, pg_catalog.format('%I.%I(%s)', n.nspname, p.proname, \
         pg_catalog.pg_get_function_identity_arguments(p.oid)) as q, \
         case p.prokind when 'p' then 'PROCEDURE' else 'FUNCTION' end as word \
         from pg_catalog.pg_proc p join pg_catalog.pg_namespace n on n.oid = p.pronamespace \
         where n.nspname = {} and p.proname = {}) p",
        literal(schema),
        literal(name)
    );
    // The places of one overload follow each other: `q` leads the order within them.
    [
        format!(
            "select 1, p.q || '1', pg_catalog.rtrim(pg_catalog.pg_get_functiondef(p.oid), E'\\n') \
             from {p} where p.prokind <> 'a'"
        ),
        format!(
            "select 1, p.q || '2', pg_catalog.format('COMMENT ON %s %s IS %L', p.word, p.q, \
             d.description) from {p} join pg_catalog.pg_description d on d.objoid = p.oid \
             and d.classoid = 'pg_catalog.pg_proc'::pg_catalog.regclass where p.prokind <> 'a'"
        ),
        format!(
            "select 1, p.q || '3', pg_catalog.format('ALTER %s %s OWNER TO %I', p.word, p.q, \
             pg_catalog.pg_get_userbyid(p.proowner)) from {p} where p.prokind <> 'a'"
        ),
        grants(
            2,
            &p,
            "p.prokind <> 'a'",
            "p.word",
            "p.q",
            "p.proacl",
            "p.proowner",
        ),
    ]
    .join(" union all ")
}

fn statement(kind: ObjectKind, schema: &str, name: &str) -> Result<String, Error> {
    let parts = match kind {
        ObjectKind::Table => relation(schema, name, false),
        ObjectKind::View => relation(schema, name, true),
        ObjectKind::Procedure => function(schema, name),
        other => {
            return Err(Error::new(
                ErrorCode::InvalidArgument,
                format!("No DDL is made for {other:?} objects"),
            ));
        }
    };
    Ok(format!(
        "select g.at = 1, pg_catalog.substr(s.sql, g.at, {PIECE}) \
         from ({parts}) s(place, key, sql) cross join lateral \
         pg_catalog.generate_series(1, pg_catalog.length(s.sql), {PIECE}) g(at) \
         order by s.place, s.key, s.sql, g.at"
    ))
}

/// The pieces joined into a script: a comment ends with its line, a statement with `;`.
fn script(rows: &[Vec<Value>]) -> Option<String> {
    let mut statements: Vec<String> = Vec::new();
    for row in rows {
        let [first, Value::Text(piece)] = row.as_slice() else {
            return None;
        };
        match statements.last_mut() {
            Some(last) if *first != Value::Bool(true) => last.push_str(piece),
            _ => statements.push(piece.clone()),
        }
    }
    let mut script = String::new();
    let mut made = false;
    for statement in statements {
        script.push_str(&statement);
        if statement.starts_with("-- ") {
            script.push('\n');
        } else {
            script.push_str(";\n\n");
            made = true;
        }
    }
    made.then(|| script.trim_end().to_owned() + "\n")
}

/// The script of the table, view or functions called `name` in `schema`. The session's search
/// path is empty while it is read and then put back.
pub fn ddl(
    worker: &Supervisor,
    session: Session,
    kind: ObjectKind,
    schema: &str,
    name: &str,
    timeout: Duration,
) -> Result<String, Error> {
    let sql = statement(kind, schema, name)?;
    let run = |sql: String| rows::run(worker, session, sql, timeout).map_err(error_of);
    let path = run("select pg_catalog.current_setting('search_path')".to_owned())?;
    let path = path
        .rows
        .first()
        .and_then(|row| rows::text(row.first()?))
        .unwrap_or_default();
    let set = |path: &str| {
        run(format!(
            "select pg_catalog.set_config('search_path', {}, false)",
            literal(path)
        ))
    };
    set("")?;
    let found = run(sql);
    let back = set(&path);
    let found = found?;
    back?;
    if found.partial {
        return Err(Error::new(ErrorCode::Database, "The DDL is too long"));
    }
    script(&found.rows).ok_or_else(|| {
        Error::new(
            ErrorCode::Database,
            "No DDL: there is no such object, or it is a foreign table or an aggregate",
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn piece(first: bool, text: &str) -> Vec<Value> {
        vec![Value::Bool(first), Value::Text(text.to_owned())]
    }

    #[test]
    fn pieces_become_statements() {
        let rows = [
            piece(true, "-- Not included: rules"),
            piece(true, "CREATE "),
            piece(false, "VIEW v"),
            piece(true, "ALTER VIEW v"),
        ];
        assert_eq!(
            script(&rows).unwrap(),
            "-- Not included: rules\nCREATE VIEW v;\n\nALTER VIEW v;\n"
        );
        assert_eq!(script(&rows[..1]), None);
    }

    #[test]
    fn only_tables_views_and_functions_have_ddl() {
        assert!(statement(ObjectKind::Schema, "s", "n").is_err());
        let sql = statement(ObjectKind::Table, "a'b", "t").unwrap();
        assert!(sql.contains("n.nspname = E'a''b'"));
    }
}
