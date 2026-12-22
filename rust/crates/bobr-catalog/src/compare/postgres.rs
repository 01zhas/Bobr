//! Reads a [`Schema`] from the rows of one catalog query.

use super::{Column, Constraint, Generation, Grant, Name, Schema, Sequence, Table, View};

/// Run before [`QUERY`] in the same session, so that the printed definitions qualify every name.
pub const SESSION: &str = "SET search_path = ''";

/// One query over the system catalogs of PostgreSQL 14 and later. Every row is [`COLUMNS`] text
/// values, `NULL` read as an empty string.
pub const QUERY: &str = include_str!("postgres.sql");

pub const COLUMNS: usize = 8;

fn optional(value: &str) -> Option<String> {
    (!value.is_empty()).then(|| value.to_owned())
}

/// `None` when a row is not one of [`QUERY`].
pub fn schema<S: AsRef<str>>(rows: &[Vec<S>]) -> Option<Schema> {
    let mut schema = Schema::default();
    // Relations first, so that their parts find them whatever the order of the rows.
    for row in rows {
        let [kind, namespace, name, a, b, c, d, e] = fields(row)?;
        let key = Name::new(namespace, name);
        match kind {
            "table" => {
                let table = Table {
                    partition_by: optional(a),
                    partition_of: optional(d).map(|bound| (Name::new(b, c), bound)),
                    ..Table::default()
                };
                schema.tables.insert(key, table);
            }
            "view" => {
                let view = View {
                    definition: a.to_owned(),
                    materialized: b == "t",
                    ..View::default()
                };
                schema.views.insert(key, view);
            }
            "sequence" => {
                let sequence = Sequence {
                    data_type: a.to_owned(),
                    options: b.to_owned(),
                    owned_by: optional(e).map(|column| (Name::new(c, d), column)),
                };
                schema.sequences.insert(key, sequence);
            }
            "namespace" => {
                schema.namespaces.insert(namespace.to_owned());
            }
            _ => {}
        }
    }
    for row in rows {
        let [kind, namespace, name, a, b, c, d, e] = fields(row)?;
        let key = Name::new(namespace, name);
        match kind {
            "namespace" | "table" | "view" | "sequence" => {}
            "column" => schema.tables.get_mut(&key)?.columns.push(Column {
                name: a.to_owned(),
                data_type: b.to_owned(),
                not_null: c == "t",
                default: optional(d),
                generation: match e {
                    "a" => Generation::IdentityAlways,
                    "d" => Generation::IdentityByDefault,
                    "s" => Generation::Stored,
                    _ => Generation::None,
                },
            }),
            "constraint" => {
                let constraint = Constraint {
                    definition: c.to_owned(),
                    references: optional(e).map(|table| Name::new(d, table)),
                    unique: matches!(b, "p" | "u"),
                };
                let table = schema.tables.get_mut(&key)?;
                table.constraints.insert(a.to_owned(), constraint);
            }
            "index" => {
                // `ON ONLY` would leave the partitions without the index.
                let definition = b.replacen(" ON ONLY ", " ON ", 1);
                let indexes = match schema.tables.get_mut(&key) {
                    Some(table) => &mut table.indexes,
                    None => &mut schema.views.get_mut(&key)?.indexes,
                };
                indexes.insert(a.to_owned(), definition);
            }
            "depends" => {
                let view = schema.views.get_mut(&key)?;
                view.depends_on.insert(Name::new(a, b));
            }
            "grant" => {
                let grant = Grant {
                    grantee: a.to_owned(),
                    privilege: b.to_owned(),
                    grantable: c == "t",
                };
                match schema.tables.get_mut(&key) {
                    Some(table) => table.grants.insert(grant),
                    None => schema.views.get_mut(&key)?.grants.insert(grant),
                };
            }
            "unsupported" => {
                schema.unsupported.insert(format!("{a} {}", key.sql()));
            }
            _ => return None,
        }
    }
    Some(schema)
}

fn fields<S: AsRef<str>>(row: &[S]) -> Option<[&str; COLUMNS]> {
    let row: &[S; COLUMNS] = row.try_into().ok()?;
    Some(std::array::from_fn(|i| row[i].as_ref()))
}
