-- One row per object for `Snapshot::parse`: kind, schema, table, name, then property names and values.
-- Run with an empty search_path so that the server qualifies every name in a definition:
--   psql -X -q -At -R $'\x1e' -v ON_ERROR_STOP=1 -f postgresql_snapshot.sql
SET search_path = '';
WITH ns AS (
    SELECT oid, nspname, has_schema_privilege(oid, 'USAGE') AS readable
    FROM pg_catalog.pg_namespace
    WHERE nspname !~ '^pg_' AND nspname <> 'information_schema'
), ext AS (
    SELECT classid, objid FROM pg_catalog.pg_depend WHERE deptype = 'e'
), rel AS (
    SELECT c.*, n.nspname FROM pg_catalog.pg_class c JOIN ns n ON n.oid = c.relnamespace
    WHERE n.readable AND NOT EXISTS (SELECT 1 FROM ext WHERE ext.classid = 'pg_catalog.pg_class'::regclass AND ext.objid = c.oid)
)
SELECT concat_ws(chr(31), 'unreadable', nspname, '', nspname) FROM ns WHERE NOT readable
UNION ALL
SELECT concat_ws(chr(31), 'schema', nspname, '', nspname) FROM ns WHERE readable
UNION ALL
SELECT concat_ws(chr(31), 'table', r.nspname, '', r.relname,
    'persistence', r.relpersistence,
    'partition_by', coalesce(pg_catalog.pg_get_partkeydef(r.oid), ''),
    'partition_of', coalesce((SELECT pg_catalog.format('%I.%I', pn.nspname, p.relname) || ' ' || pg_catalog.pg_get_expr(r.relpartbound, r.oid)
        FROM pg_catalog.pg_inherits i JOIN pg_catalog.pg_class p ON p.oid = i.inhparent
        JOIN pg_catalog.pg_namespace pn ON pn.oid = p.relnamespace
        WHERE i.inhrelid = r.oid AND r.relispartition), ''),
    'inherits', coalesce((SELECT string_agg(i.inhparent::regclass::text, ', ' ORDER BY i.inhseqno)
        FROM pg_catalog.pg_inherits i WHERE i.inhrelid = r.oid AND NOT r.relispartition), ''))
FROM rel r WHERE r.relkind IN ('r', 'p')
UNION ALL
SELECT concat_ws(chr(31), 'column', r.nspname, r.relname, a.attname,
    'type', pg_catalog.format_type(a.atttypid, a.atttypmod)
        || coalesce((SELECT ' COLLATE ' || pg_catalog.format('%I.%I', cn.nspname, co.collname)
            FROM pg_catalog.pg_collation co JOIN pg_catalog.pg_namespace cn ON cn.oid = co.collnamespace
            JOIN pg_catalog.pg_type t ON t.oid = a.atttypid
            WHERE co.oid = a.attcollation AND a.attcollation <> t.typcollation), ''),
    'not_null', a.attnotnull::text,
    'default', CASE WHEN a.attgenerated = '' THEN coalesce(pg_catalog.pg_get_expr(d.adbin, d.adrelid), '') ELSE '' END,
    'generated', CASE WHEN a.attgenerated = '' THEN '' ELSE pg_catalog.pg_get_expr(d.adbin, d.adrelid) END,
    'identity', a.attidentity,
    'uses', coalesce((SELECT string_agg(u.attname, chr(29) ORDER BY u.attnum)
        FROM pg_catalog.pg_depend p JOIN pg_catalog.pg_attribute u ON u.attrelid = r.oid AND u.attnum = p.refobjsubid
        WHERE a.attgenerated <> '' AND p.classid = 'pg_catalog.pg_attrdef'::regclass AND p.objid = d.oid
            AND p.refclassid = 'pg_catalog.pg_class'::regclass AND p.refobjid = r.oid AND u.attnum <> a.attnum), ''),
    'position', a.attnum::text)
FROM rel r
JOIN pg_catalog.pg_attribute a ON a.attrelid = r.oid AND a.attnum > 0 AND NOT a.attisdropped AND a.attislocal
LEFT JOIN pg_catalog.pg_attrdef d ON d.adrelid = r.oid AND d.adnum = a.attnum
WHERE r.relkind IN ('r', 'p')
UNION ALL
SELECT concat_ws(chr(31), 'constraint', r.nspname, r.relname, c.conname,
    'type', c.contype, 'definition', pg_catalog.pg_get_constraintdef(c.oid))
FROM rel r JOIN pg_catalog.pg_constraint c ON c.conrelid = r.oid
WHERE c.conislocal AND c.conparentid = 0 AND c.contype IN ('p', 'u', 'c', 'f', 'x')
UNION ALL
SELECT concat_ws(chr(31), 'index', r.nspname, t.relname, r.relname, 'definition', pg_catalog.pg_get_indexdef(r.oid))
FROM rel r
JOIN pg_catalog.pg_index i ON i.indexrelid = r.oid
JOIN pg_catalog.pg_class t ON t.oid = i.indrelid
WHERE NOT EXISTS (SELECT 1 FROM pg_catalog.pg_constraint c WHERE c.conindid = r.oid AND c.contype IN ('p', 'u', 'x'))
    AND NOT EXISTS (SELECT 1 FROM pg_catalog.pg_inherits h WHERE h.inhrelid = r.oid)
UNION ALL
SELECT concat_ws(chr(31), 'view', r.nspname, '', r.relname,
    'definition', pg_catalog.pg_get_viewdef(r.oid),
    'options', coalesce(array_to_string(r.reloptions, ', '), ''),
    'depends', coalesce((SELECT string_agg(DISTINCT dn.nspname || chr(28) || dc.relname, chr(29))
        FROM pg_catalog.pg_rewrite w
        JOIN pg_catalog.pg_depend p ON p.classid = 'pg_catalog.pg_rewrite'::regclass AND p.objid = w.oid
            AND p.refclassid = 'pg_catalog.pg_class'::regclass AND p.refobjid <> r.oid
        JOIN pg_catalog.pg_class dc ON dc.oid = p.refobjid
        JOIN pg_catalog.pg_namespace dn ON dn.oid = dc.relnamespace
        WHERE w.ev_class = r.oid AND dn.nspname !~ '^pg_' AND dn.nspname <> 'information_schema'), ''))
FROM rel r WHERE r.relkind = 'v'
UNION ALL
SELECT concat_ws(chr(31), 'sequence', r.nspname, '', r.relname,
    'type', pg_catalog.format_type(s.seqtypid, NULL), 'start', s.seqstart::text, 'increment', s.seqincrement::text,
    'min', s.seqmin::text, 'max', s.seqmax::text, 'cycle', s.seqcycle::text,
    'owned_by', coalesce((SELECT pg_catalog.format('%I.%I.%I', tn.nspname, t.relname, a.attname)
        FROM pg_catalog.pg_depend p
        JOIN pg_catalog.pg_class t ON t.oid = p.refobjid
        JOIN pg_catalog.pg_namespace tn ON tn.oid = t.relnamespace
        JOIN pg_catalog.pg_attribute a ON a.attrelid = t.oid AND a.attnum = p.refobjsubid
        WHERE p.classid = 'pg_catalog.pg_class'::regclass AND p.objid = r.oid AND p.deptype = 'a'), ''))
FROM rel r JOIN pg_catalog.pg_sequence s ON s.seqrelid = r.oid
WHERE NOT EXISTS (SELECT 1 FROM pg_catalog.pg_depend p
    WHERE p.classid = 'pg_catalog.pg_class'::regclass AND p.objid = r.oid AND p.deptype = 'i')
UNION ALL
SELECT concat_ws(chr(31), 'function', n.nspname, '',
    p.proname || '(' || pg_catalog.pg_get_function_identity_arguments(p.oid) || ')',
    'routine', CASE p.prokind WHEN 'p' THEN 'PROCEDURE' ELSE 'FUNCTION' END,
    'signature', pg_catalog.format('%I.%I(%s)', n.nspname, p.proname, pg_catalog.pg_get_function_identity_arguments(p.oid)),
    'result', coalesce(pg_catalog.pg_get_function_result(p.oid), ''),
    'definition', pg_catalog.pg_get_functiondef(p.oid))
FROM pg_catalog.pg_proc p JOIN ns n ON n.oid = p.pronamespace
WHERE n.readable AND p.prokind IN ('f', 'p')
    AND NOT EXISTS (SELECT 1 FROM ext WHERE ext.classid = 'pg_catalog.pg_proc'::regclass AND ext.objid = p.oid)
UNION ALL
SELECT concat_ws(chr(31), 'grant', r.nspname, r.relname, coalesce(g.rolname, 'PUBLIC') || ' ' || x.privilege_type,
    'grantee', CASE WHEN x.grantee = 0 THEN 'PUBLIC' ELSE pg_catalog.quote_ident(g.rolname) END,
    'privilege', x.privilege_type, 'grantable', x.is_grantable::text)
FROM rel r
CROSS JOIN LATERAL pg_catalog.aclexplode(r.relacl) x
LEFT JOIN pg_catalog.pg_roles g ON g.oid = x.grantee
WHERE r.relkind IN ('r', 'p', 'v') AND x.grantee <> r.relowner
UNION ALL
SELECT concat_ws(chr(31), 'unsupported', n.nspname, '', 'type ' || t.typname)
FROM pg_catalog.pg_type t JOIN ns n ON n.oid = t.typnamespace
WHERE t.typtype IN ('e', 'd', 'r') OR (t.typtype = 'c' AND EXISTS (SELECT 1 FROM pg_catalog.pg_class c WHERE c.oid = t.typrelid AND c.relkind = 'c'))
UNION ALL
SELECT concat_ws(chr(31), 'unsupported', r.nspname, '', 'trigger ' || t.tgname || ' on ' || r.relname)
FROM rel r JOIN pg_catalog.pg_trigger t ON t.tgrelid = r.oid WHERE NOT t.tgisinternal
UNION ALL
SELECT concat_ws(chr(31), 'unsupported', r.nspname, '', 'policy ' || p.polname || ' on ' || r.relname)
FROM rel r JOIN pg_catalog.pg_policy p ON p.polrelid = r.oid
UNION ALL
SELECT concat_ws(chr(31), 'unsupported', r.nspname, '', CASE r.relkind WHEN 'm' THEN 'materialized view ' ELSE 'foreign table ' END || r.relname)
FROM rel r WHERE r.relkind IN ('m', 'f');
