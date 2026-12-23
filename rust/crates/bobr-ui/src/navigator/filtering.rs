//! The object filters of a connection in the navigator. `data-sources.json` names the filtered
//! objects by their Java classes and the containing object by its full name, as
//! `DataSourceDescriptor.getFilterMapping` and `FilterMapping` of DBeaver do.

use bobr_catalog::{ObjectKind, Segment};
use bobr_providers::pg;
use bobr_workspace::filters::{Filters, ObjectFilter};
use std::collections::BTreeMap;

/// The classes under which DBeaver keeps a filter of this kind of objects, the one it writes
/// first.
fn classes(provider: &str, kind: ObjectKind) -> &'static [&'static str] {
    macro_rules! model {
        ($name:literal) => {
            concat!("org.jkiss.dbeaver.ext.postgresql.model.", $name)
        };
    }
    macro_rules! generic {
        ($name:literal) => {
            concat!("org.jkiss.dbeaver.ext.generic.model.", $name)
        };
    }
    macro_rules! dbs {
        ($name:literal) => {
            concat!("org.jkiss.dbeaver.model.struct.", $name)
        };
    }
    if provider == pg::ID {
        match kind {
            ObjectKind::Database => &[model!("PostgreDatabase"), dbs!("rdb.DBSCatalog")],
            ObjectKind::Schema => &[model!("PostgreSchema"), dbs!("rdb.DBSSchema")],
            ObjectKind::Table | ObjectKind::ForeignTable => &[
                model!("PostgreTable"),
                model!("PostgreTableBase"),
                dbs!("rdb.DBSTable"),
                dbs!("DBSEntity"),
            ],
            ObjectKind::View => &[model!("PostgreView"), dbs!("rdb.DBSView")],
            ObjectKind::Procedure => &[model!("PostgreProcedure"), dbs!("rdb.DBSProcedure")],
            ObjectKind::Sequence => &[model!("PostgreSequence"), dbs!("rdb.DBSSequence")],
            _ => &[],
        }
    } else {
        match kind {
            ObjectKind::Database => &[generic!("GenericCatalog"), dbs!("rdb.DBSCatalog")],
            ObjectKind::Schema => &[generic!("GenericSchema"), dbs!("rdb.DBSSchema")],
            ObjectKind::Table => &[generic!("GenericTable"), dbs!("rdb.DBSTable")],
            ObjectKind::View => &[generic!("GenericView"), dbs!("rdb.DBSView")],
            _ => &[],
        }
    }
}

/// The names under which the object that holds a list may be written. `database` is the one of
/// the connection, for lists of the main database. `None`: the filter of the whole connection.
fn parents(database: Option<&str>, path: &[Segment]) -> Vec<String> {
    let (other, inside) = pg::within(path);
    let Some(last) = inside.last().map(|s| &*s.name).or(other) else {
        return Vec::new();
    };
    let names: Vec<&str> = inside.iter().map(|s| &*s.name).collect();
    let full = if names.is_empty() {
        last.to_owned()
    } else {
        names.join(".")
    };
    let mut all = Vec::new();
    if let Some(database) = other.or(database) {
        all.push(format!("{database}:{full}"));
    }
    all.push(full);
    all
}

/// The filter which hides objects of the list of `kind` under `path`, if one does.
pub fn of<'a>(
    filters: &'a BTreeMap<String, Filters>,
    provider: &str,
    database: Option<&str>,
    path: &[Segment],
    kind: ObjectKind,
) -> Option<&'a ObjectFilter> {
    let parents = parents(database, path);
    classes(provider, kind).iter().find_map(|class| {
        let filters = filters.get(*class)?;
        parents
            .iter()
            .filter_map(|parent| filters.custom.get(parent))
            .find(|filter| filter.is_applicable())
            .or_else(|| filters.of(None).filter(|filter| filter.is_applicable()))
    })
}

/// Where the filter of a list is written: the class, and the containing object.
pub fn key(
    filters: &BTreeMap<String, Filters>,
    provider: &str,
    database: Option<&str>,
    path: &[Segment],
    kind: ObjectKind,
) -> Option<(String, Option<String>)> {
    let classes = classes(provider, kind);
    let parents = parents(database, path);
    // one which exists already is changed where it is
    let existing = classes.iter().find_map(|class| {
        let filters = filters.get(*class)?;
        match parents.first() {
            None => filters.global.as_ref().map(|_| (class.to_string(), None)),
            Some(_) => parents
                .iter()
                .find(|parent| filters.custom.contains_key(*parent))
                .map(|parent| (class.to_string(), Some(parent.clone()))),
        }
    });
    existing.or_else(|| Some((classes.first()?.to_string(), parents.first().cloned())))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_filter_of_a_schema_wins_over_the_one_of_the_connection() {
        let filters = bobr_workspace::filters::filters(&json!({"filters": [
            {"type": "org.jkiss.dbeaver.ext.postgresql.model.PostgreTable",
             "enabled": true, "exclude": ["a"]},
            {"type": "org.jkiss.dbeaver.ext.postgresql.model.PostgreTable",
             "id": "db:public", "enabled": true, "exclude": ["b"]}
        ]}));
        let public = [Segment::new(ObjectKind::Schema, "public")];
        let other = [Segment::new(ObjectKind::Schema, "other")];
        let exclude = |path: &[Segment]| {
            of(&filters, pg::ID, Some("db"), path, ObjectKind::Table)
                .map(|filter| filter.exclude.clone())
        };
        assert_eq!(exclude(&public), Some(vec!["b".to_owned()]));
        assert_eq!(exclude(&other), Some(vec!["a".to_owned()]));
        assert_eq!(
            key(&filters, pg::ID, Some("db"), &other, ObjectKind::Table),
            Some((
                "org.jkiss.dbeaver.ext.postgresql.model.PostgreTable".to_owned(),
                Some("db:other".to_owned())
            ))
        );
    }
}
