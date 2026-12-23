//! Compares two schema snapshots and writes the PostgreSQL script which turns one into the other.
//!
//! Nothing here talks to a database: the preview cannot execute SQL. Expressions and definitions
//! are kept as the database prints them and are compared as text.

pub mod objects;
mod plan;
pub mod postgres;

use std::collections::{BTreeMap, BTreeSet};

pub use plan::{Operation, Plan, plan};

/// A schema-qualified name, exactly as the database returned it.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Name {
    pub schema: String,
    pub name: String,
}

impl Name {
    pub fn new(schema: impl Into<String>, name: impl Into<String>) -> Self {
        Name {
            schema: schema.into(),
            name: name.into(),
        }
    }

    /// The name as written in SQL.
    pub fn sql(&self) -> String {
        format!("{}.{}", quote(&self.schema), quote(&self.name))
    }
}

pub(crate) fn quote(identifier: &str) -> String {
    format!("\"{}\"", identifier.replace('"', "\"\""))
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Generation {
    #[default]
    None,
    IdentityAlways,
    IdentityByDefault,
    /// Computed from the other columns; the expression is the column's `default`.
    Stored,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Column {
    pub name: String,
    /// With the collation, when it is not the default one.
    pub data_type: String,
    pub not_null: bool,
    pub default: Option<String>,
    pub generation: Generation,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Constraint {
    /// As `pg_get_constraintdef` prints it.
    pub definition: String,
    /// The table of a foreign key.
    pub references: Option<Name>,
    /// A primary key or unique constraint, which foreign keys may rely on.
    pub unique: bool,
}

/// `grantee` is empty for `PUBLIC`.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Grant {
    pub grantee: String,
    pub privilege: String,
    pub grantable: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Table {
    pub columns: Vec<Column>,
    pub constraints: BTreeMap<String, Constraint>,
    /// `CREATE INDEX` statements of the indexes which no constraint owns.
    pub indexes: BTreeMap<String, String>,
    /// The partition key, such as `RANGE (day)`.
    pub partition_by: Option<String>,
    /// The parent and the bound of a partition. Its columns come from the parent.
    pub partition_of: Option<(Name, String)>,
    pub grants: BTreeSet<Grant>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct View {
    pub definition: String,
    pub materialized: bool,
    /// Tables and views the view reads.
    pub depends_on: BTreeSet<Name>,
    pub indexes: BTreeMap<String, String>,
    pub grants: BTreeSet<Grant>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Sequence {
    pub data_type: String,
    /// `INCREMENT BY ... MINVALUE ...`, without the current value.
    pub options: String,
    pub owned_by: Option<(Name, String)>,
}

/// What was read from one database.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Schema {
    /// The schemas themselves, without the system ones.
    pub namespaces: BTreeSet<String>,
    pub tables: BTreeMap<Name, Table>,
    pub views: BTreeMap<Name, View>,
    pub sequences: BTreeMap<Name, Sequence>,
    /// Objects which exist but are not compared, as `kind name`.
    pub unsupported: BTreeSet<String>,
    /// The load stopped early or was refused in part. A missing object then proves nothing,
    /// so a plan from such a snapshot drops nothing.
    pub incomplete: bool,
}

impl Schema {
    /// The objects which need `name`: views reading it and tables with foreign keys to it.
    pub fn dependents(&self, name: &Name) -> BTreeSet<&Name> {
        let views = self
            .views
            .iter()
            .filter(|(_, view)| view.depends_on.contains(name))
            .map(|(dependent, _)| dependent);
        let tables = self
            .tables
            .iter()
            .filter(|(_, table)| {
                table
                    .constraints
                    .values()
                    .any(|c| c.references.as_ref() == Some(name))
                    || table.partition_of.as_ref().is_some_and(|p| &p.0 == name)
            })
            .map(|(dependent, _)| dependent);
        views.chain(tables).collect()
    }
}
