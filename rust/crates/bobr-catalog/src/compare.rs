//! Differences between two snapshots of a database structure.

use std::collections::{BTreeMap, BTreeSet};

use bobr_core::{Error, ErrorCode};

/// The order is the order of creation: what stands earlier never needs what stands later, except
/// through the dependencies that [`crate::ddl`] sorts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Schema,
    Sequence,
    Function,
    Table,
    Column,
    Constraint,
    Index,
    View,
    Grant,
}

impl Kind {
    fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "schema" => Self::Schema,
            "sequence" => Self::Sequence,
            "function" => Self::Function,
            "table" => Self::Table,
            "column" => Self::Column,
            "constraint" => Self::Constraint,
            "index" => Self::Index,
            "view" => Self::View,
            "grant" => Self::Grant,
            _ => return None,
        })
    }
}

/// The full name of an object, with the case the database has.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Id {
    pub kind: Kind,
    pub schema: String,
    /// The table of a column, constraint, index or grant; empty otherwise.
    pub table: String,
    pub name: String,
}

/// A dozen at most per object, so a list is searched; a map would take several times the memory.
#[derive(Debug, Clone, Default)]
pub struct Properties(Vec<(Box<str>, Box<str>)>);

impl Properties {
    pub fn get(&self, name: &str) -> Option<&str> {
        self.0
            .iter()
            .find(|(key, _)| &**key == name)
            .map(|(_, value)| &**value)
    }

    fn names(&self) -> impl Iterator<Item = &str> {
        self.0.iter().map(|(key, _)| &**key)
    }
}

#[derive(Debug, Clone, Default)]
pub struct Snapshot {
    pub objects: BTreeMap<Id, Properties>,
    /// Schemas the session may not look into. Nothing there counts as absent.
    pub unreadable: BTreeSet<String>,
    /// Objects that exist but that the comparison does not cover.
    pub unsupported: BTreeSet<String>,
}

impl Snapshot {
    /// Reads the output of [`crate::ddl::POSTGRESQL_SNAPSHOT`]: records end with U+001E,
    /// fields with U+001F.
    pub fn parse(rows: &str) -> Result<Self, Error> {
        let mut snapshot = Self::default();
        for row in rows.split('\u{1e}') {
            let row = row.strip_suffix('\n').unwrap_or(row);
            if row.is_empty() {
                continue;
            }
            let mut fields = row.split('\u{1f}');
            let (Some(kind), Some(schema), Some(table), Some(name)) =
                (fields.next(), fields.next(), fields.next(), fields.next())
            else {
                return Err(invalid("a snapshot row is too short"));
            };
            match kind {
                "unreadable" => {
                    snapshot.unreadable.insert(schema.to_owned());
                }
                "unsupported" => {
                    snapshot.unsupported.insert(format!("{schema}: {name}"));
                }
                kind => {
                    let Some(kind) = Kind::parse(kind) else {
                        return Err(invalid("a snapshot row has an unknown kind"));
                    };
                    let mut properties = Properties::default();
                    while let Some(key) = fields.next() {
                        let Some(value) = fields.next() else {
                            return Err(invalid("a snapshot property has no value"));
                        };
                        properties.0.push((key.into(), value.into()));
                    }
                    let id = Id {
                        kind,
                        schema: schema.to_owned(),
                        table: table.to_owned(),
                        name: name.to_owned(),
                    };
                    snapshot.objects.insert(id, properties);
                }
            }
        }
        Ok(snapshot)
    }
}

fn invalid(message: &str) -> Error {
    Error::new(ErrorCode::InvalidArgument, message)
}

/// What differs, seen from the target: `added` is in the source only.
#[derive(Debug, Default)]
pub struct Diff {
    pub added: Vec<Id>,
    pub removed: Vec<Id>,
    /// Objects on both sides and the names of the properties that differ.
    pub changed: Vec<(Id, Vec<String>)>,
    /// A removed and an added object that differ only in their name. Only the user knows whether
    /// this is a rename, so the script still drops and creates.
    pub possible_renames: Vec<(Id, Id)>,
    /// What was left out and why. An empty diff means equal only when this is empty too.
    pub not_compared: Vec<String>,
}

impl Diff {
    pub fn is_empty(&self) -> bool {
        self.added.is_empty() && self.removed.is_empty() && self.changed.is_empty()
    }
}

/// The position of a column cannot be changed, so it is not a difference.
const NOT_COMPARED_PROPERTIES: [&str; 3] = ["position", "depends", "uses"];

pub fn diff(source: &Snapshot, target: &Snapshot) -> Diff {
    let mut diff = Diff::default();
    let unreadable: BTreeSet<&String> = source.unreadable.union(&target.unreadable).collect();
    for schema in &unreadable {
        diff.not_compared
            .push(format!("schema {schema}: no privilege to read it"));
    }
    for object in source.unsupported.union(&target.unsupported) {
        diff.not_compared.push(format!("{object}: not supported"));
    }
    let readable = |id: &&Id| !unreadable.contains(&id.schema);
    for (id, wanted) in &source.objects {
        if !readable(&id) {
            continue;
        }
        let Some(actual) = target.objects.get(id) else {
            diff.added.push(id.clone());
            continue;
        };
        let mut changed = Vec::new();
        let names: BTreeSet<&str> = wanted.names().chain(actual.names()).collect();
        for name in names {
            if NOT_COMPARED_PROPERTIES.contains(&name) {
                continue;
            }
            match (wanted.get(name), actual.get(name)) {
                (Some(wanted), Some(actual)) if wanted != actual => changed.push(name.to_owned()),
                (Some(_), Some(_)) => {}
                // Read on one side only: unknown, never a reason to change the object.
                _ => diff
                    .not_compared
                    .push(format!("{}.{}: {name} is unknown", id.schema, id.name)),
            }
        }
        if !changed.is_empty() {
            diff.changed.push((id.clone(), changed));
        }
    }
    diff.removed = target
        .objects
        .keys()
        .filter(readable)
        .filter(|id| !source.objects.contains_key(id))
        .cloned()
        .collect();
    for removed in &diff.removed {
        if !matches!(removed.kind, Kind::Table | Kind::Column) {
            continue;
        }
        for added in &diff.added {
            let same_place = added.kind == removed.kind
                && added.schema == removed.schema
                && added.table == removed.table;
            if same_place && shape(source, added) == shape(target, removed) {
                diff.possible_renames.push((removed.clone(), added.clone()));
            }
        }
    }
    diff
}

/// What an object is made of, without its own name.
fn shape<'a>(snapshot: &'a Snapshot, id: &Id) -> Vec<(&'a str, Vec<(&'a str, &'a str)>)> {
    let comparable = |properties: &'a Properties| {
        let mut list: Vec<(&str, &str)> = properties
            .0
            .iter()
            .filter(|(name, _)| !NOT_COMPARED_PROPERTIES.contains(&&**name))
            .map(|(name, value)| (&**name, &**value))
            .collect();
        list.sort_unstable();
        list
    };
    let mut shape: Vec<_> = snapshot
        .objects
        .get(id)
        .map(|properties| ("", comparable(properties)))
        .into_iter()
        .collect();
    if id.kind == Kind::Table {
        // The columns of one table stand together in the map.
        let first = Id {
            kind: Kind::Column,
            schema: id.schema.clone(),
            table: id.name.clone(),
            name: String::new(),
        };
        shape.extend(
            snapshot
                .objects
                .range(first..)
                .take_while(|(column, _)| {
                    column.kind == Kind::Column
                        && column.schema == id.schema
                        && column.table == id.name
                })
                .map(|(column, properties)| (column.name.as_str(), comparable(properties))),
        );
    }
    shape
}
