//! Two schemas of one database compared by `bobr-catalog`. Nothing is run: the result is a text.
//!
//! Each snapshot is read with the search path on its own schema, so that PostgreSQL writes the
//! names of that schema without it and equal definitions read the same.

use bobr_catalog::compare::{Name, Schema, plan};
use bobr_providers::pg::quote_identifier as quote;

/// The objects of `from` as if they were in the schema `to`.
fn moved(snapshot: Schema, from: &str, to: &str) -> Schema {
    let name = |mut name: Name| {
        if name.schema == from {
            name.schema = to.to_owned();
        }
        name
    };
    // an index definition always names the schema of its table
    let index = |definition: String| {
        let mut definition = definition;
        for schema in [from.to_owned(), quote(from)] {
            for on in [" ON ", " ON ONLY "] {
                definition = definition.replacen(&format!("{on}{schema}."), on, 1);
            }
        }
        definition
    };
    let mut result = Schema {
        namespaces: [to.to_owned()]
            .into_iter()
            .filter(|_| snapshot.namespaces.contains(from))
            .collect(),
        unsupported: snapshot.unsupported,
        incomplete: snapshot.incomplete,
        ..Schema::default()
    };
    for (key, mut table) in snapshot.tables {
        if key.schema != from {
            continue;
        }
        for constraint in table.constraints.values_mut() {
            constraint.references = constraint.references.take().map(name);
        }
        for definition in table.indexes.values_mut() {
            *definition = index(std::mem::take(definition));
        }
        table.partition_of = table.partition_of.take().map(|(p, bound)| (name(p), bound));
        result.tables.insert(name(key), table);
    }
    for (key, mut view) in snapshot.views {
        if key.schema != from {
            continue;
        }
        view.depends_on = view.depends_on.into_iter().map(name).collect();
        for definition in view.indexes.values_mut() {
            *definition = index(std::mem::take(definition));
        }
        result.views.insert(name(key), view);
    }
    for (key, mut sequence) in snapshot.sequences {
        if key.schema != from {
            continue;
        }
        sequence.owned_by = sequence.owned_by.take().map(|(t, c)| (name(t), c));
        result.sequences.insert(name(key), sequence);
    }
    result
}

/// The statements which would make the schema `other` the same as `this`, with what is left out.
pub fn compare(this: Schema, this_name: &str, other: Schema, other_name: &str) -> String {
    let wanted = moved(this, this_name, other_name);
    let current = moved(other, other_name, other_name);
    let plan = plan(&current, &wanted);
    let mut text = format!(
        "-- What would make schema {} the same as {}. Nothing is run from here.\n\
         -- Functions, types, triggers and policies are not compared.\n",
        quote(other_name),
        quote(this_name)
    );
    for warning in &plan.warnings {
        text.push_str(&format!("-- {}\n", warning.replace('\n', " ")));
    }
    if plan.operations.is_empty() {
        text.push_str("-- No differences.\n");
        return text;
    }
    text.push_str(&format!("\nSET search_path = {};\n", quote(other_name)));
    for operation in &plan.operations {
        if operation.destructive {
            text.push_str("-- destroys data\n");
        }
        text.push_str(&format!("{};\n", operation.sql));
    }
    text
}
