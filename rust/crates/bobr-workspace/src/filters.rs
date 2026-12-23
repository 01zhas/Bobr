//! Object filters of a connection: which schemas, tables and so on are shown. Ported from
//! `DBSObjectFilter`, `FilterMapping` and `FilterSerializer`.

use std::collections::BTreeMap;

use serde_json::{Value, json};

/// Masks which names have to match, and masks which they must not.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ObjectFilter {
    pub name: String,
    pub description: String,
    pub enabled: bool,
    pub include: Vec<String>,
    pub exclude: Vec<String>,
    pub case_sensitive: bool,
}

impl ObjectFilter {
    /// A switched off or empty filter hides nothing; the caller checks this.
    pub fn is_applicable(&self) -> bool {
        self.enabled && !(self.include.is_empty() && self.exclude.is_empty())
    }

    /// One include mask has to match, when there are any, and no exclude mask.
    pub fn matches(&self, name: &str) -> bool {
        let any = |masks: &[String]| {
            masks
                .iter()
                .any(|mask| !mask.is_empty() && matches_mask(mask, name, self.case_sensitive))
        };
        (self.include.is_empty() || any(&self.include)) && !any(&self.exclude)
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Part {
    /// `*` or `%`.
    Any,
    /// `?` or `_`.
    One,
    Char(char),
}

/// A mask without wildcards is a whole name, compared without case even for a case sensitive
/// filter, as DBeaver does. In a mask with wildcards case is ignored for ASCII letters only.
fn matches_mask(mask: &str, name: &str, case_sensitive: bool) -> bool {
    if !mask.contains(['%', '*', '_', '?']) {
        return equals_ignore_case(mask, name);
    }
    let parts = parts(mask);
    let name: Vec<char> = name.chars().collect();
    let (mut part, mut at) = (0, 0);
    // where to go on from when the text after the last `*` stops matching
    let mut retry = None;
    while at < name.len() {
        let same = |c: char| {
            if case_sensitive {
                c == name[at]
            } else {
                c.eq_ignore_ascii_case(&name[at])
            }
        };
        match parts.get(part) {
            Some(Part::Any) => {
                retry = Some((part + 1, at));
                part += 1;
            }
            Some(Part::One) => (part, at) = (part + 1, at + 1),
            Some(&Part::Char(c)) if same(c) => (part, at) = (part + 1, at + 1),
            _ => match retry {
                Some((after, from)) => {
                    (part, at) = (after, from + 1);
                    retry = Some((after, from + 1));
                }
                None => return false,
            },
        }
    }
    parts[part..].iter().all(|part| *part == Part::Any)
}

/// `\` makes `_ * ? . %` themselves; before anything else it is itself.
fn parts(mask: &str) -> Vec<Part> {
    let mut chars = mask.chars().peekable();
    let mut parts = Vec::new();
    while let Some(c) = chars.next() {
        parts.push(match c {
            '*' | '%' => Part::Any,
            '?' | '_' => Part::One,
            '\\' => Part::Char(
                chars
                    .next_if(|next| "_*?.%".contains(*next))
                    .unwrap_or('\\'),
            ),
            c => Part::Char(c),
        });
    }
    parts
}

/// Java `String.equalsIgnoreCase`: character by character, by upper and then lower case.
fn equals_ignore_case(a: &str, b: &str) -> bool {
    let upper = |c: char| {
        let mut upper = c.to_uppercase();
        match (upper.next(), upper.next()) {
            (Some(upper), None) => upper,
            _ => c,
        }
    };
    let lower = |c: char| upper(c).to_lowercase().next().unwrap_or(c);
    a.chars().count() == b.chars().count()
        && a.chars()
            .zip(b.chars())
            .all(|(a, b)| upper(a) == upper(b) || lower(a) == lower(b))
}

/// The filters of one kind of objects in a connection.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Filters {
    pub global: Option<ObjectFilter>,
    /// By the object which contains the filtered ones: its full name, with `database:` before it
    /// for a database other than the main one.
    pub custom: BTreeMap<String, ObjectFilter>,
}

impl Filters {
    /// The filter for the children of `parent`: its own one when that hides something, else the
    /// global one.
    pub fn of(&self, parent: Option<&str>) -> Option<&ObjectFilter> {
        parent
            .and_then(|parent| self.custom.get(parent))
            .filter(|filter| filter.is_applicable())
            .or(self.global.as_ref())
    }
}

/// The `filters` of an entry of `connections` of a `data-sources.json`, by the Java class of the
/// filtered objects.
pub fn filters(profile: &Value) -> BTreeMap<String, Filters> {
    let mut all: BTreeMap<String, Filters> = BTreeMap::new();
    for entry in profile["filters"].as_array().into_iter().flatten() {
        let text = |key: &str| entry[key].as_str().unwrap_or_default().to_owned();
        let masks = |key: &str| {
            entry[key]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|mask| mask.as_str().map(str::to_owned))
                .collect()
        };
        let filter = ObjectFilter {
            name: text("name"),
            description: text("description"),
            enabled: match &entry["enabled"] {
                Value::Bool(enabled) => *enabled,
                Value::String(text) => text.eq_ignore_ascii_case("true"),
                _ => false,
            },
            include: masks("include"),
            exclude: masks("exclude"),
            case_sensitive: false,
        };
        let kind = all.entry(text("type")).or_default();
        match text("id") {
            id if id.is_empty() => kind.global = Some(filter),
            id => {
                kind.custom.insert(id, filter);
            }
        }
    }
    all
}

/// Puts, replaces or, with `None`, removes one filter in the `filters` of a connection. The other
/// filters stay as they are.
pub fn set(profile: &mut Value, class: &str, parent: Option<&str>, filter: Option<&ObjectFilter>) {
    let mut all = profile["filters"].as_array().cloned().unwrap_or_default();
    all.retain(|entry| {
        entry["type"].as_str() != Some(class)
            || entry["id"].as_str().filter(|id| !id.is_empty()) != parent
    });
    if let Some(filter) = filter {
        let mut entry = json!({"type": class, "enabled": filter.enabled});
        if let Some(parent) = parent {
            entry["id"] = parent.into();
        }
        for (key, text) in [("name", &filter.name), ("description", &filter.description)] {
            if !text.is_empty() {
                entry[key] = text.as_str().into();
            }
        }
        for (key, masks) in [("include", &filter.include), ("exclude", &filter.exclude)] {
            if !masks.is_empty() {
                entry[key] = masks.clone().into();
            }
        }
        all.push(entry);
    }
    if !profile.is_object() {
        *profile = json!({});
    }
    profile["filters"] = all.into();
}
