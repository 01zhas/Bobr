WITH spaces AS (
    SELECT oid, nspname FROM pg_catalog.pg_namespace
    WHERE nspname <> 'information_schema' AND nspname NOT LIKE 'pg\_%'
), relations AS (
    SELECT c.*, s.nspname FROM pg_catalog.pg_class c JOIN spaces s ON s.oid = c.relnamespace
    WHERE NOT EXISTS (SELECT 1 FROM pg_catalog.pg_depend d
        WHERE d.classid = 'pg_catalog.pg_class'::regclass AND d.objid = c.oid AND d.deptype = 'e')
)
SELECT 'namespace'::text, nspname::text, ''::text, NULL::text, NULL::text, NULL::text, NULL::text,
    NULL::text
FROM spaces
UNION ALL
SELECT 'table'::text, r.nspname::text, r.relname::text,
    pg_catalog.pg_get_partkeydef(r.oid), ps.nspname::text, p.relname::text,
    CASE WHEN r.relispartition THEN pg_catalog.pg_get_expr(r.relpartbound, r.oid) END, NULL::text
FROM relations r
LEFT JOIN pg_catalog.pg_inherits i ON r.relispartition AND i.inhrelid = r.oid
LEFT JOIN pg_catalog.pg_class p ON p.oid = i.inhparent
LEFT JOIN pg_catalog.pg_namespace ps ON ps.oid = p.relnamespace
WHERE r.relkind IN ('r', 'p')
UNION ALL
(SELECT 'column', r.nspname, r.relname, a.attname,
    pg_catalog.format_type(a.atttypid, a.atttypmod) || CASE
        WHEN a.attcollation <> t.typcollation THEN ' COLLATE ' || a.attcollation::regcollation::text
        ELSE '' END,
    CASE WHEN a.attnotnull THEN 't' ELSE 'f' END,
    pg_catalog.pg_get_expr(d.adbin, d.adrelid),
    CASE WHEN a.attgenerated <> '' THEN 's' ELSE a.attidentity::text END
FROM relations r
JOIN pg_catalog.pg_attribute a ON a.attrelid = r.oid AND a.attnum > 0 AND NOT a.attisdropped
JOIN pg_catalog.pg_type t ON t.oid = a.atttypid
LEFT JOIN pg_catalog.pg_attrdef d ON d.adrelid = r.oid AND d.adnum = a.attnum
WHERE r.relkind IN ('r', 'p') AND NOT r.relispartition
ORDER BY r.oid, a.attnum)
UNION ALL
SELECT 'constraint', r.nspname, r.relname, c.conname, c.contype::text,
    pg_catalog.pg_get_constraintdef(c.oid), fs.nspname, f.relname
FROM relations r
JOIN pg_catalog.pg_constraint c ON c.conrelid = r.oid
LEFT JOIN pg_catalog.pg_class f ON f.oid = c.confrelid
LEFT JOIN pg_catalog.pg_namespace fs ON fs.oid = f.relnamespace
-- Constraints which a partition takes from its parent are not its own.
WHERE c.contype IN ('p', 'u', 'f', 'c', 'x') AND c.conislocal AND c.conparentid = 0
UNION ALL
SELECT 'index', r.nspname, r.relname, x.relname, pg_catalog.pg_get_indexdef(i.indexrelid),
    NULL, NULL, NULL
FROM relations r
JOIN pg_catalog.pg_index i ON i.indrelid = r.oid
JOIN pg_catalog.pg_class x ON x.oid = i.indexrelid
WHERE NOT x.relispartition
    AND NOT EXISTS (SELECT 1 FROM pg_catalog.pg_constraint c
        WHERE c.conindid = i.indexrelid AND c.contype IN ('p', 'u', 'x'))
UNION ALL
SELECT 'view', r.nspname, r.relname, pg_catalog.pg_get_viewdef(r.oid),
    CASE WHEN r.relkind = 'm' THEN 't' ELSE 'f' END, NULL, NULL, NULL
FROM relations r WHERE r.relkind IN ('v', 'm')
UNION ALL
SELECT DISTINCT 'depends', r.nspname, r.relname, t.nspname, t.relname, NULL, NULL, NULL
FROM relations r
JOIN pg_catalog.pg_rewrite w ON w.ev_class = r.oid
JOIN pg_catalog.pg_depend d ON d.classid = 'pg_catalog.pg_rewrite'::regclass AND d.objid = w.oid
    AND d.refclassid = 'pg_catalog.pg_class'::regclass AND d.refobjid <> r.oid
JOIN relations t ON t.oid = d.refobjid AND t.relkind IN ('r', 'p', 'v', 'm')
WHERE r.relkind IN ('v', 'm')
UNION ALL
SELECT 'grant', r.nspname, r.relname,
    CASE WHEN a.grantee = 0 THEN '' ELSE pg_catalog.pg_get_userbyid(a.grantee) END,
    a.privilege_type, CASE WHEN a.is_grantable THEN 't' ELSE 'f' END, NULL, NULL
FROM relations r CROSS JOIN LATERAL pg_catalog.aclexplode(r.relacl) a
WHERE r.relkind IN ('r', 'p', 'v', 'm') AND a.grantee <> r.relowner
UNION ALL
SELECT 'sequence', r.nspname, r.relname, pg_catalog.format_type(s.seqtypid, NULL),
    'INCREMENT BY ' || s.seqincrement || ' MINVALUE ' || s.seqmin || ' MAXVALUE ' || s.seqmax
        || ' START WITH ' || s.seqstart || ' CACHE ' || s.seqcache
        || CASE WHEN s.seqcycle THEN ' CYCLE' ELSE ' NO CYCLE' END,
    os.nspname, o.relname, a.attname
FROM relations r
JOIN pg_catalog.pg_sequence s ON s.seqrelid = r.oid
LEFT JOIN pg_catalog.pg_depend d ON d.classid = 'pg_catalog.pg_class'::regclass AND d.objid = r.oid
    AND d.refclassid = 'pg_catalog.pg_class'::regclass AND d.deptype = 'a'
LEFT JOIN pg_catalog.pg_class o ON o.oid = d.refobjid
LEFT JOIN pg_catalog.pg_namespace os ON os.oid = o.relnamespace
LEFT JOIN pg_catalog.pg_attribute a ON a.attrelid = o.oid AND a.attnum = d.refobjsubid
-- The sequence of an identity column belongs to the column.
WHERE NOT EXISTS (SELECT 1 FROM pg_catalog.pg_depend i
    WHERE i.classid = 'pg_catalog.pg_class'::regclass AND i.objid = r.oid AND i.deptype = 'i')
UNION ALL
SELECT 'unsupported', s.nspname, p.proname, 'function', NULL, NULL, NULL, NULL
FROM pg_catalog.pg_proc p JOIN spaces s ON s.oid = p.pronamespace
UNION ALL
SELECT 'unsupported', s.nspname, t.typname, 'type', NULL, NULL, NULL, NULL
FROM pg_catalog.pg_type t JOIN spaces s ON s.oid = t.typnamespace
WHERE t.typtype IN ('d', 'e', 'r')
UNION ALL
SELECT 'unsupported', r.nspname, t.tgname || ' on ' || r.relname, 'trigger', NULL, NULL, NULL, NULL
FROM relations r JOIN pg_catalog.pg_trigger t ON t.tgrelid = r.oid AND NOT t.tgisinternal
UNION ALL
SELECT 'unsupported', r.nspname, p.polname || ' on ' || r.relname, 'policy', NULL, NULL, NULL, NULL
FROM relations r JOIN pg_catalog.pg_policy p ON p.polrelid = r.oid
UNION ALL
SELECT 'unsupported', r.nspname, r.relname, 'foreign table', NULL, NULL, NULL, NULL
FROM relations r WHERE r.relkind = 'f'
UNION ALL
SELECT 'unsupported', r.nspname, r.relname || '.' || a.attname, 'column privileges',
    NULL, NULL, NULL, NULL
FROM relations r JOIN pg_catalog.pg_attribute a ON a.attrelid = r.oid AND a.attacl IS NOT NULL
