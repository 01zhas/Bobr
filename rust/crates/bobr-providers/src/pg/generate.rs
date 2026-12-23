//! What "Generate SQL" needs to know of tables: columns, what identifies a row and the foreign
//! keys, read in one statement.

use bobr_sql::Dialect;
use bobr_sql::generate::{Column, ForeignKey, Kind, Table};

use super::literal;

fn quoted(name: &str) -> String {
    bobr_sql::quote(Dialect::PostgreSql, name)
}

/// Rows of `tag, schema, table, a, b, c, d, foreign key`. Tables are given as schema and name.
pub fn query(tables: &[(String, String)]) -> String {
    let wanted: Vec<String> = tables
        .iter()
        .map(|(schema, table)| format!("({}, {})", literal(schema), literal(table)))
        .collect();
    let wanted = wanted.join(", ");
    format!(
        "WITH w AS (SELECT c.oid, n.nspname, c.relname FROM pg_catalog.pg_class c \
         JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
         WHERE (n.nspname::text, c.relname::text) IN ({wanted})) \
         SELECT q.tag, q.s, q.t, q.a, q.b, q.c, q.d, q.g FROM (\
         SELECT 'c'::text AS tag, w.nspname::text AS s, w.relname::text AS t, \
         a.attname::text AS a, \
         CASE WHEN b.typtype = 'e' OR b.typcategory IN ('S', 'D') \
         OR b.typname IN ('json', 'jsonb', 'xml', 'interval') THEN 't' \
         WHEN b.typcategory = 'B' THEN 'b' \
         WHEN b.typcategory IN ('N', 'V') THEN 'n' ELSE 'o' END AS b, \
         CASE WHEN a.attgenerated = '' \
         THEN COALESCE(pg_catalog.pg_get_expr(d.adbin, d.adrelid), '') ELSE '' END AS c, \
         (a.attidentity <> '' OR a.attgenerated <> '' \
         OR COALESCE(pg_catalog.pg_get_expr(d.adbin, d.adrelid), '') \
         LIKE '%nextval(%')::text AS d, \
         a.attnum::int AS n, ''::text AS g \
         FROM w JOIN pg_catalog.pg_attribute a \
         ON a.attrelid = w.oid AND a.attnum > 0 AND NOT a.attisdropped \
         JOIN pg_catalog.pg_type y ON y.oid = a.atttypid \
         JOIN pg_catalog.pg_type b \
         ON b.oid = CASE WHEN y.typtype = 'd' THEN y.typbasetype ELSE y.oid END \
         LEFT JOIN pg_catalog.pg_attrdef d ON d.adrelid = a.attrelid AND d.adnum = a.attnum \
         UNION ALL \
         SELECT 'k', w.nspname::text, w.relname::text, a.attname::text, '', '', '', \
         p.n::int, '' \
         FROM w CROSS JOIN LATERAL (\
         SELECT i.indkey::int2[] AS keys, i.indnkeyatts AS count \
         FROM pg_catalog.pg_index i \
         JOIN pg_catalog.pg_class x ON x.oid = i.indexrelid \
         WHERE i.indrelid = w.oid AND i.indisunique AND i.indpred IS NULL \
         AND i.indexprs IS NULL \
         AND NOT EXISTS (SELECT 1 FROM pg_catalog.pg_attribute m \
         WHERE m.attrelid = w.oid AND m.attnum = ANY (i.indkey::int2[]) \
         AND NOT m.attnotnull) \
         ORDER BY i.indisprimary DESC, x.relname DESC LIMIT 1) i \
         CROSS JOIN LATERAL unnest(i.keys) WITH ORDINALITY AS p(attnum, n) \
         JOIN pg_catalog.pg_attribute a ON a.attrelid = w.oid AND a.attnum = p.attnum \
         WHERE p.n <= i.count \
         UNION ALL \
         SELECT 'f', w.nspname::text, w.relname::text, a.attname::text, tn.nspname::text, \
         t.relname::text, ta.attname::text, p.n::int, k.conname::text \
         FROM w JOIN pg_catalog.pg_constraint k ON k.conrelid = w.oid AND k.contype = 'f' \
         JOIN pg_catalog.pg_class t ON t.oid = k.confrelid \
         JOIN pg_catalog.pg_namespace tn ON tn.oid = t.relnamespace \
         CROSS JOIN LATERAL unnest(k.conkey, k.confkey) \
         WITH ORDINALITY AS p(attnum, target, n) \
         JOIN pg_catalog.pg_attribute a ON a.attrelid = w.oid AND a.attnum = p.attnum \
         JOIN pg_catalog.pg_attribute ta ON ta.attrelid = t.oid AND ta.attnum = p.target \
         ) q ORDER BY q.s, q.t, q.tag, q.g, q.n"
    )
}

/// The tables of the answer of [`query`], in the order they were asked for. A table which is
/// not there any more is left out.
pub fn read(tables: &[(String, String)], rows: &[Vec<String>]) -> Vec<Table> {
    tables
        .iter()
        .filter_map(|(schema, name)| {
            let own = rows.iter().filter_map(|row| match row.as_slice() {
                [tag, s, t, a, b, c, d, g] if s == schema && t == name => {
                    Some((tag.as_str(), [a, b, c, d, g]))
                }
                _ => None,
            });
            let mut table = Table {
                name: format!("{}.{}", quoted(schema), quoted(name)),
                bare: name.clone(),
                columns: Vec::new(),
                key: Vec::new(),
                foreign_keys: Vec::new(),
            };
            let mut reference = String::new();
            for (tag, [a, b, c, d, g]) in own {
                match tag {
                    "c" => table.columns.push(Column {
                        name: quoted(a),
                        kind: match b.as_str() {
                            "b" => Kind::Boolean,
                            "n" => Kind::Number,
                            "t" => Kind::Text,
                            _ => Kind::Other,
                        },
                        default: (!c.is_empty()).then(|| c.clone()),
                        auto: d == "true" || d == "t",
                    }),
                    // Columns come before the keys, as the tags are sorted
                    "k" => {
                        let at = table.columns.iter().position(|x| x.name == quoted(a));
                        table.key.extend(at);
                    }
                    "f" => {
                        // Sorted by name, so the columns of one key follow each other
                        if reference != *g {
                            reference.clone_from(g);
                            table.foreign_keys.push(ForeignKey {
                                columns: Vec::new(),
                                table: format!("{}.{}", quoted(b), quoted(c)),
                                referred: Vec::new(),
                            });
                        }
                        if let Some(key) = table.foreign_keys.last_mut() {
                            key.columns.push(quoted(a));
                            key.referred.push(quoted(d));
                        }
                    }
                    _ => {}
                }
            }
            (!table.columns.is_empty()).then_some(table)
        })
        .collect()
}

/// One row for each overload of a routine: the statement which checks it with the extension
/// plpgsql_check, its optional parameters in a comment.
pub fn check_query(schema: &str, name: &str) -> String {
    let (schema, name) = (literal(schema), literal(name));
    format!(
        "SELECT 'SELECT * FROM plpgsql_check_function(' \
         || pg_catalog.quote_literal(pg_catalog.quote_ident(n.nspname) || '.' \
         || pg_catalog.quote_ident(p.proname) || '(' \
         || pg_catalog.oidvectortypes(p.proargtypes) || ')') \
         || E'\\n/* , fatal_errors => true, other_warnings => true, extra_warnings => true, ' \
         || E'performance_warnings => false, security_warnings => false, ' \
         || E'relid => 0 (of a trigger function) */\\n);' \
         FROM pg_catalog.pg_proc p JOIN pg_catalog.pg_namespace n ON n.oid = p.pronamespace \
         WHERE n.nspname = {schema} AND p.proname = {name} ORDER BY p.oid"
    )
}

/// One row for each overload of a routine: the statement which calls it, its parameters as
/// named ones. A procedure is given `NULL` for an `OUT` parameter, a function none.
pub fn call_query(schema: &str, name: &str) -> String {
    let (schema, name) = (literal(schema), literal(name));
    format!(
        "SELECT CASE p.prokind WHEN 'p' THEN 'CALL ' ELSE 'SELECT ' END \
         || pg_catalog.quote_ident(n.nspname) || '.' || pg_catalog.quote_ident(p.proname) \
         || '(' || COALESCE((SELECT pg_catalog.string_agg(\
         CASE WHEN a.mode = 'o' THEN 'NULL' \
         ELSE ':' || COALESCE(NULLIF(a.name, ''), 'p' || a.n) END, ', ' ORDER BY a.n) \
         FROM (SELECT g.n, p.proargnames[g.n] AS name, \
         COALESCE(p.proargmodes[g.n], 'i') AS mode \
         FROM pg_catalog.generate_series(1, COALESCE(\
         pg_catalog.array_length(p.proargmodes, 1), p.pronargs::int)) AS g(n)) a \
         WHERE a.mode IN ('i', 'b', 'v') OR (a.mode = 'o' AND p.prokind = 'p')), '') \
         || ');' \
         FROM pg_catalog.pg_proc p JOIN pg_catalog.pg_namespace n ON n.oid = p.pronamespace \
         WHERE n.nspname = {schema} AND p.proname = {name} ORDER BY p.oid"
    )
}
