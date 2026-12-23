//! What the pages of an object show, without a window.

use std::collections::BTreeMap;

use bobr_catalog::{Answer, Object, ObjectKind, Request, Segment};
use bobr_providers::pg::quote_identifier;

/// An object of the server, by the exact names of the database. What belongs to no schema has
/// an empty one; a foreign server has the name of its wrapper there.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ObjectRef {
    pub schema: String,
    pub name: String,
    pub kind: ObjectKind,
    /// The database it was found in, when that is not the one of the connection.
    pub database: Option<String>,
    /// The table or view of a column, constraint, index, trigger, rule or policy.
    pub under: Option<Segment>,
}

impl ObjectRef {
    pub fn new(kind: ObjectKind, schema: impl Into<String>, name: impl Into<String>) -> Self {
        Self {
            schema: schema.into(),
            name: name.into(),
            kind,
            database: None,
            under: None,
        }
    }

    pub fn under(mut self, relation: Segment) -> Self {
        self.under = Some(relation);
        self
    }

    pub fn in_database(mut self, database: Option<&str>) -> Self {
        self.database = database.map(str::to_owned);
        self
    }

    /// The path of what the object is listed under: nothing, a schema or a wrapper.
    fn parent(&self) -> Vec<Segment> {
        if let Some(relation) = &self.under {
            let schema = Segment::new(ObjectKind::Schema, self.schema.as_str());
            return vec![schema, relation.clone()];
        }
        let above = match self.kind {
            ObjectKind::Schema
            | ObjectKind::Database
            | ObjectKind::Role
            | ObjectKind::Tablespace
            | ObjectKind::Extension
            | ObjectKind::EventTrigger
            | ObjectKind::Publication
            | ObjectKind::Subscription
            | ObjectKind::ForeignWrapper => return Vec::new(),
            ObjectKind::ForeignServer => ObjectKind::ForeignWrapper,
            _ => ObjectKind::Schema,
        };
        vec![Segment::new(above, self.schema.as_str())]
    }

    fn path(&self) -> Vec<Segment> {
        let mut path = self.parent();
        path.push(Segment::new(self.kind, self.name.as_str()));
        path
    }
}

/// The tabs of the window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Page {
    Properties,
    Columns,
    Keys,
    Indexes,
    Partitions,
    Triggers,
    Dependencies,
    Privileges,
    Ddl,
    Compare,
}

impl Page {
    /// The pages of an object of `kind`, in the order of DBeaver.
    pub fn of(kind: ObjectKind) -> &'static [Page] {
        use Page::*;
        match kind {
            ObjectKind::Table | ObjectKind::ForeignTable => &[
                Properties,
                Columns,
                Keys,
                Indexes,
                Partitions,
                Triggers,
                Dependencies,
                Privileges,
                Ddl,
            ],
            ObjectKind::View => &[Properties, Columns, Triggers, Dependencies, Privileges, Ddl],
            ObjectKind::Procedure | ObjectKind::Aggregate => {
                &[Properties, Dependencies, Privileges, Ddl]
            }
            ObjectKind::Schema => &[Properties, Privileges, Compare, Ddl],
            ObjectKind::Sequence => &[Properties, Privileges, Ddl],
            ObjectKind::Role => &[Properties, Privileges, Ddl],
            ObjectKind::DataType
            | ObjectKind::Database
            | ObjectKind::Tablespace
            | ObjectKind::Extension
            | ObjectKind::EventTrigger
            | ObjectKind::Publication
            | ObjectKind::Subscription
            | ObjectKind::ForeignWrapper
            | ObjectKind::ForeignServer => &[Properties, Ddl],
            _ => &[Properties],
        }
    }

    /// The key of the title in the string catalog.
    pub fn title(self) -> &'static str {
        match self {
            Page::Properties => "objects.page.properties",
            Page::Columns => "objects.page.columns",
            Page::Keys => "objects.page.keys",
            Page::Indexes => "objects.page.indexes",
            Page::Partitions => "objects.page.partitions",
            Page::Triggers => "objects.page.triggers",
            Page::Dependencies => "objects.page.dependencies",
            Page::Privileges => "objects.page.privileges",
            Page::Ddl => "objects.page.ddl",
            Page::Compare => "objects.page.compare",
        }
    }

    /// The request of the catalog which fills the page. `None` for a page which is not a list.
    pub fn request(self, object: &ObjectRef) -> Option<(Vec<Segment>, Request)> {
        let list = |kind| Some((object.path(), Request::List(kind)));
        match self {
            Page::Properties => {
                let named = Request::Named(object.kind, object.name.as_str().into());
                Some((object.parent(), named))
            }
            Page::Columns => list(ObjectKind::Column),
            Page::Keys => list(ObjectKind::Key),
            Page::Indexes => list(ObjectKind::Index),
            Page::Partitions => list(ObjectKind::Partition),
            Page::Triggers => list(ObjectKind::Trigger),
            Page::Privileges => list(ObjectKind::Privilege),
            Page::Dependencies | Page::Ddl | Page::Compare => None,
        }
    }
}

/// Rows of a list: the names of the objects and their properties.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Sheet {
    /// The names of the properties, `name` first, in the order the provider gave them.
    pub columns: Vec<String>,
    pub rows: Vec<Vec<String>>,
}

impl Sheet {
    pub fn new(objects: &[Object]) -> Self {
        let mut columns = vec!["name".to_owned()];
        for (property, _) in objects.iter().flat_map(|object| &object.properties) {
            if !columns.iter().any(|column| **column == **property) {
                columns.push(property.to_string());
            }
        }
        let rows = objects
            .iter()
            .map(|object| {
                let mut row = vec![String::new(); columns.len()];
                row[0] = object.name.to_string();
                for (property, value) in &object.properties {
                    if let Some(at) = columns.iter().position(|column| **column == **property) {
                        row[at] = value.to_string();
                    }
                }
                row
            })
            .collect();
        Self { columns, rows }
    }

    /// One object as pairs of property and value.
    pub fn form(object: &Object) -> Self {
        let mut rows = vec![vec!["name".to_owned(), object.name.to_string()]];
        rows.extend(
            object
                .properties
                .iter()
                .map(|(property, value)| vec![property.to_string(), value.to_string()]),
        );
        Self {
            columns: vec!["property".to_owned(), "value".to_owned()],
            rows,
        }
    }
}

/// What is under the tab. A refusal, an empty list and a partial one stay different.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Content {
    Loading,
    Rows { sheet: Sheet, partial: bool },
    Script(String),
    Empty,
    Denied(String),
    Failed(String),
    Unsupported,
}

impl Content {
    pub fn of(page: Page, answer: Answer) -> Self {
        let (objects, partial) = match answer {
            Answer::Complete(objects) => (objects, false),
            Answer::Partial(objects) => (objects, true),
            Answer::Denied(error) => return Content::Denied(error.to_string()),
            Answer::Failed(error) => return Content::Failed(error.to_string()),
            // only a cache gives this, and the window has none
            Answer::Stale => return Content::Loading,
        };
        if objects.is_empty() && !partial {
            return Content::Empty;
        }
        let sheet = match (page, objects.as_slice()) {
            (Page::Properties, [object]) => Sheet::form(object),
            _ => {
                let mut sheet = Sheet::new(&objects);
                // the provider names a right after the role which has it
                if page == Page::Privileges {
                    sheet.columns[0] = "grantee".to_owned();
                }
                sheet
            }
        };
        Content::Rows { sheet, partial }
    }
}

/// Who has which right on one object: a row for each role, a cell for each right.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Matrix {
    pub rights: &'static [&'static str],
    /// `None` without the right, `Some(true)` when the role may give it to others.
    pub roles: Vec<(String, Vec<Option<bool>>)>,
}

impl Matrix {
    /// From the rows of the privileges page. `roles` are listed also when they have nothing,
    /// except those of the server itself.
    /// Rights on single columns are left out. `None` for a role, whose rows name objects.
    pub fn new(kind: ObjectKind, sheet: &Sheet, roles: &[String]) -> Option<Self> {
        if kind == ObjectKind::Role {
            return None;
        }
        let at = |name: &str| sheet.columns.iter().position(|column| column == name);
        let (grantee, right, grantable) = (at("grantee")?, at("privilege")?, at("grantable")?);
        let column = at("column");
        let rights = super::changes::rights(kind).0;
        let mut found: BTreeMap<&str, Vec<Option<bool>>> = BTreeMap::new();
        // the roles the server comes with are rows only when they have a right
        let own = roles.iter().map(String::as_str);
        let own = own.filter(|name| !name.starts_with("pg_"));
        for name in own.chain(["PUBLIC"]) {
            found.insert(name, vec![None; rights.len()]);
        }
        for row in &sheet.rows {
            let cells = found
                .entry(&row[grantee])
                .or_insert_with(|| vec![None; rights.len()]);
            if column.is_some_and(|column| !row[column].is_empty()) {
                continue;
            }
            if let Some(cell) = rights.iter().position(|one| *one == row[right]) {
                cells[cell] = Some(cells[cell] == Some(true) || row[grantable] == "true");
            }
        }
        let roles = found.into_iter();
        Some(Self {
            rights,
            roles: roles
                .map(|(name, cells)| (name.to_owned(), cells))
                .collect(),
        })
    }
}

/// The statement which makes the view, function or trigger of the properties page again, for
/// the user to edit. The overloads of a function follow each other.
pub fn source_text(object: &ObjectRef, properties: &Sheet) -> String {
    let form = properties.columns.first().is_some_and(|c| c == "property");
    let value = |name: &str| -> Vec<&str> {
        let found: Vec<&str> = if form {
            let rows = properties.rows.iter().filter(|row| row[0] == name);
            rows.map(|row| row[1].as_str()).collect()
        } else {
            let at = properties.columns.iter().position(|c| c == name);
            let rows = properties.rows.iter();
            at.map_or_else(Vec::new, |at| rows.map(|row| row[at].as_str()).collect())
        };
        found.into_iter().filter(|text| !text.is_empty()).collect()
    };
    let definitions = value("definition");
    let Some(definition) = definitions.first() else {
        return String::new();
    };
    match object.kind {
        ObjectKind::View => {
            // without its options the view would lose them
            let options = value("options");
            let options = options
                .first()
                .map_or_else(String::new, |options| format!(" WITH ({options})"));
            let name = format!(
                "{}.{}",
                quote_identifier(&object.schema),
                quote_identifier(&object.name)
            );
            if value("type").contains(&"MATERIALIZED VIEW") {
                // there is no statement which replaces its query; both run in one transaction
                let definition = definition.trim_end().trim_end_matches(';');
                return format!(
                    "-- The indexes, rights and comment of the view are not made again\n\
                     DROP MATERIALIZED VIEW {name};\n\
                     CREATE MATERIALIZED VIEW {name}{options} AS\n{definition}"
                );
            }
            format!("CREATE OR REPLACE VIEW {name}{options} AS\n{definition}")
        }
        ObjectKind::Trigger => {
            definition.replacen("CREATE TRIGGER", "CREATE OR REPLACE TRIGGER", 1)
        }
        _ => definitions.join(";\n\n"),
    }
}

/// The columns of a `PRIMARY KEY (a, "B c")` definition as PostgreSQL writes it.
pub fn key_columns(definition: &str) -> Vec<String> {
    let Some(list) = definition.strip_prefix("PRIMARY KEY (") else {
        return Vec::new();
    };
    let mut names = Vec::new();
    let mut name = String::new();
    let mut quoted = false;
    let mut chars = list.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' if quoted && chars.peek() == Some(&'"') => {
                name.push('"');
                chars.next();
            }
            '"' => quoted = !quoted,
            ',' | ')' if !quoted => {
                names.push(std::mem::take(&mut name));
                if c == ')' {
                    break;
                }
            }
            ' ' if !quoted => {}
            c => name.push(c),
        }
    }
    names
}
