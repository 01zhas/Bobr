//! The changes of an object as the statements of PostgreSQL. A change is one statement, so it
//! is made whole or not at all, and every name in it is qualified by the schema of the object.

use bobr_catalog::ObjectKind;
use bobr_providers::pg::{literal, quote_identifier as quote};

use super::ObjectRef;

/// What the user may ask of an object.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Rename,
    Comment,
    AddColumn,
    DropColumn,
    Grant,
    Revoke,
    /// Makes a role a member of another one.
    Join,
    Leave,
    /// What a role may do: `LOGIN`, `CREATEDB` and the like.
    Attributes,
    Password,
    Owner,
    /// The type of a column.
    Type,
    /// The default of a column. An empty one removes it.
    Default,
    SetNotNull,
    DropNotNull,
    Truncate,
    Vacuum,
    Analyze,
    /// Reads a materialized view or the tables of a subscription anew.
    Refresh,
    Enable,
    Disable,
    /// The text of a view, function or trigger, which the user edits and runs.
    Source,
    /// Tells a foreign server which user of it a role is.
    UserMapping,
    /// Makes foreign tables of the tables of a schema of the server.
    ImportSchema,
    Drop,
}

impl Action {
    /// What may be asked of `object`; `type_name` is as in [`statement`].
    pub fn of(object: &ObjectRef, type_name: &str) -> &'static [Action] {
        use Action::*;
        use ObjectKind as Kind;
        if let Some(relation) = &object.under {
            return match object.kind {
                Kind::Column if relation.kind == Kind::View => &[Rename, Comment, Default],
                Kind::Column => &[
                    Rename,
                    Comment,
                    Type,
                    SetNotNull,
                    DropNotNull,
                    Default,
                    Drop,
                ],
                Kind::Trigger => &[Source, Rename, Comment, Enable, Disable, Drop],
                Kind::Key | Kind::Index | Kind::Rule | Kind::Policy => &[Rename, Comment, Drop],
                _ => &[],
            };
        }
        match object.kind {
            Kind::Table if type_name == "FOREIGN TABLE" => &[
                Rename, Comment, Owner, AddColumn, DropColumn, Grant, Revoke, Truncate, Analyze,
                Drop,
            ],
            Kind::Table => &[
                Rename, Comment, Owner, AddColumn, DropColumn, Grant, Revoke, Truncate, Vacuum,
                Analyze, Drop,
            ],
            Kind::ForeignTable => &[
                Rename, Comment, Owner, AddColumn, DropColumn, Grant, Revoke, Truncate, Analyze,
                Drop,
            ],
            Kind::View if type_name == "MATERIALIZED VIEW" => &[
                Source, Rename, Comment, Owner, Grant, Revoke, Refresh, Vacuum, Analyze, Drop,
            ],
            Kind::View => &[Source, Rename, Comment, Owner, Grant, Revoke, Drop],
            Kind::Procedure => &[Source, Rename, Comment, Owner, Grant, Revoke, Drop],
            Kind::Aggregate | Kind::Schema | Kind::Database | Kind::Sequence => {
                &[Rename, Comment, Owner, Grant, Revoke, Drop]
            }
            Kind::Role => &[Rename, Comment, Attributes, Password, Join, Leave, Drop],
            Kind::DataType | Kind::Tablespace | Kind::Publication | Kind::ForeignWrapper => {
                &[Rename, Comment, Owner, Drop]
            }
            Kind::ForeignServer => &[Rename, Comment, Owner, UserMapping, ImportSchema, Drop],
            Kind::Extension => &[Comment, Drop],
            Kind::EventTrigger => &[Comment, Owner, Enable, Disable, Drop],
            Kind::Subscription => &[Owner, Refresh, Enable, Disable, Drop],
            _ => &[],
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Action::Rename => "objects.action.rename",
            Action::Comment => "objects.action.comment",
            Action::AddColumn => "objects.action.add_column",
            Action::DropColumn => "objects.action.drop_column",
            Action::Grant => "objects.action.grant",
            Action::Revoke => "objects.action.revoke",
            Action::Join => "objects.action.join",
            Action::Leave => "objects.action.leave",
            Action::Attributes => "objects.action.attributes",
            Action::Password => "objects.action.password",
            Action::Owner => "objects.action.owner",
            Action::Type => "objects.action.type",
            Action::Default => "objects.action.default",
            Action::SetNotNull => "objects.action.set_not_null",
            Action::DropNotNull => "objects.action.drop_not_null",
            Action::Truncate => "objects.action.truncate",
            Action::Vacuum => "objects.action.vacuum",
            Action::Analyze => "objects.action.analyze",
            Action::Refresh => "objects.action.refresh",
            Action::Enable => "objects.action.enable",
            Action::Disable => "objects.action.disable",
            Action::Source => "objects.action.source",
            Action::UserMapping => "objects.action.user_mapping",
            Action::ImportSchema => "objects.action.import_schema",
            Action::Drop => "objects.action.drop",
        }
    }

    /// The catalog keys of the fields the action needs.
    pub fn fields(self) -> &'static [&'static str] {
        match self {
            Action::Rename => &["objects.field.name"],
            Action::Comment => &["objects.field.comment"],
            Action::AddColumn => &["objects.field.column", "objects.field.type"],
            Action::DropColumn => &["objects.field.column"],
            Action::Grant | Action::Revoke => &["objects.field.privilege", "objects.field.role"],
            Action::Join | Action::Leave | Action::Owner => &["objects.field.role"],
            Action::Type => &["objects.field.type"],
            Action::Default => &["objects.field.default"],
            Action::ImportSchema => &[
                "objects.field.remote_schema",
                "objects.field.local_schema",
                "objects.field.only_tables",
            ],
            Action::UserMapping => &["objects.field.role", "objects.field.mapping_options"],
            Action::Attributes => &["objects.field.attributes"],
            Action::Password => &["objects.field.password"],
            Action::Vacuum => &["objects.field.vacuum_options"],
            Action::Analyze => &["objects.field.analyze_options"],
            Action::Truncate => &["objects.field.truncate_options"],
            _ => &[],
        }
    }

    /// Whether data is lost which the database cannot give back.
    pub fn irreversible(self) -> bool {
        matches!(self, Action::Drop | Action::DropColumn | Action::Truncate)
    }
}

/// Why there is no statement: the key of the message in the catalog.
pub type Refusal = &'static str;

/// The options of the maintenance tools of DBeaver for PostgreSQL.
const VACUUM: &[&str] = &[
    "FULL",
    "FREEZE",
    "VERBOSE",
    "ANALYZE",
    "DISABLE_PAGE_SKIPPING",
    "SKIP_LOCKED",
    "INDEX_CLEANUP",
    "TRUNCATE",
];
const ANALYZE: &[&str] = &["VERBOSE", "SKIP_LOCKED"];
const TRUNCATE: &[&str] = &["ONLY", "RESTART", "CASCADE"];

/// The options typed into the optional field, separated by spaces or commas, when each is one
/// of `known`.
fn options(fields: &[String], known: &[&str]) -> Result<Vec<String>, Refusal> {
    let text = fields.first().map(String::as_str).unwrap_or_default();
    let words = text.split([' ', ',']).filter(|word| !word.is_empty());
    let words: Vec<String> = words.map(str::to_ascii_uppercase).collect();
    if !words.iter().all(|word| known.contains(&word.as_str())) {
        return Err("objects.refused.option");
    }
    Ok(words)
}

/// `VACUUM` and `ANALYZE` with their options in parentheses.
fn tool(command: &str, target: &str, options: Vec<String>) -> String {
    if options.is_empty() {
        format!("{command} {target}")
    } else {
        format!("{command} ({}) {target}", options.join(", "))
    }
}

/// The words a role may be altered with.
const ATTRIBUTES: &[&str] = &[
    "LOGIN",
    "NOLOGIN",
    "SUPERUSER",
    "NOSUPERUSER",
    "CREATEDB",
    "NOCREATEDB",
    "CREATEROLE",
    "NOCREATEROLE",
    "INHERIT",
    "NOINHERIT",
    "REPLICATION",
    "NOREPLICATION",
    "BYPASSRLS",
    "NOBYPASSRLS",
];

/// The attributes of a role as they were typed, when each is a known one.
pub(super) fn attributes(text: &str) -> Result<String, Refusal> {
    let words: Vec<String> = text
        .split_whitespace()
        .map(str::to_ascii_uppercase)
        .collect();
    if words.is_empty() {
        return Err("objects.refused.empty");
    }
    if !words.iter().all(|word| ATTRIBUTES.contains(&word.as_str())) {
        return Err("objects.refused.attribute");
    }
    Ok(words.join(" "))
}

/// The rights an object of this kind can give, and the word which names it in `GRANT`.
pub(super) fn rights(kind: ObjectKind) -> (&'static [&'static str], &'static str) {
    use ObjectKind as Kind;
    match kind {
        Kind::Procedure | Kind::Aggregate => (&["EXECUTE"], "ROUTINE"),
        Kind::Schema => (&["USAGE", "CREATE"], "SCHEMA"),
        Kind::Database => (&["CONNECT", "CREATE", "TEMPORARY"], "DATABASE"),
        Kind::Sequence => (&["USAGE", "SELECT", "UPDATE"], "SEQUENCE"),
        _ => (
            &[
                "SELECT",
                "INSERT",
                "UPDATE",
                "DELETE",
                "TRUNCATE",
                "REFERENCES",
                "TRIGGER",
            ],
            "TABLE",
        ),
    }
}

/// The statement of `action` with the texts of its fields. `type_name` is the `type` property of
/// the object as the provider reads it, such as `MATERIALIZED VIEW`.
pub fn statement(
    object: &ObjectRef,
    type_name: &str,
    action: Action,
    fields: &[String],
) -> Result<String, Refusal> {
    use ObjectKind as Kind;
    // the user's own text, shown whole before it runs
    if action == Action::Source {
        return Ok(filled(fields, 0)?.to_owned());
    }
    if let Some(relation) = &object.under {
        return child_statement(object, &relation.name, action, fields);
    }
    // the tool without a target goes over the whole database of the session
    if object.kind == Kind::Database && matches!(action, Action::Vacuum | Action::Analyze) {
        let (command, known) = match action {
            Action::Vacuum => ("VACUUM", VACUUM),
            _ => ("ANALYZE", ANALYZE),
        };
        let asked = options(fields, known)?;
        return Ok(tool(command, "", asked).trim_end().to_owned());
    }
    let keyword = match (object.kind, type_name) {
        // covers functions, procedures and aggregates
        (Kind::Procedure | Kind::Aggregate, _) => "ROUTINE",
        (Kind::ForeignTable, _) | (Kind::Table, "FOREIGN TABLE") => "FOREIGN TABLE",
        (Kind::Table, _) => "TABLE",
        (Kind::View, "MATERIALIZED VIEW") => "MATERIALIZED VIEW",
        (Kind::View, "VIEW") => "VIEW",
        (Kind::Schema, _) => "SCHEMA",
        (Kind::Database, _) => "DATABASE",
        (Kind::Role, _) => "ROLE",
        (Kind::Sequence, _) => "SEQUENCE",
        (Kind::DataType, "DOMAIN") => "DOMAIN",
        (Kind::DataType, _) => "TYPE",
        (Kind::Tablespace, _) => "TABLESPACE",
        (Kind::Extension, _) => "EXTENSION",
        (Kind::EventTrigger, _) => "EVENT TRIGGER",
        (Kind::Publication, _) => "PUBLICATION",
        (Kind::ForeignWrapper, _) => "FOREIGN DATA WRAPPER",
        (Kind::ForeignServer, _) => "SERVER",
        (Kind::Subscription, _) => "SUBSCRIPTION",
        _ => return Err("objects.refused.unread"),
    };
    // a foreign server has its wrapper where others have their schema
    let target = if object.schema.is_empty() || object.kind == Kind::ForeignServer {
        quote(&object.name)
    } else {
        format!("{}.{}", quote(&object.schema), quote(&object.name))
    };
    let field = |at: usize| filled(fields, at);
    let role = |name: &str| {
        if name.eq_ignore_ascii_case("public") {
            "PUBLIC".to_owned()
        } else {
            quote(name)
        }
    };
    Ok(match action {
        Action::Rename => format!("ALTER {keyword} {target} RENAME TO {}", quote(field(0)?)),
        // an empty comment removes it
        Action::Comment => {
            let comment = fields.first().map(String::as_str).unwrap_or_default();
            let comment = if comment.is_empty() {
                "NULL".to_owned()
            } else {
                literal(comment)
            };
            format!("COMMENT ON {keyword} {target} IS {comment}")
        }
        Action::AddColumn => {
            let (name, data_type) = (field(0)?, fragment(field(1)?)?);
            format!(
                "ALTER {keyword} {target} ADD COLUMN {} {data_type}",
                quote(name)
            )
        }
        Action::DropColumn => format!("ALTER {keyword} {target} DROP COLUMN {}", quote(field(0)?)),
        Action::Grant | Action::Revoke => {
            // one right, several with commas, or all of them
            let asked: Vec<String> = field(0)?
                .split(',')
                .map(|one| one.trim().to_ascii_uppercase())
                .collect();
            let (known, on) = rights(object.kind);
            let all = asked == ["ALL"];
            if !all && !asked.iter().all(|one| known.contains(&one.as_str())) {
                return Err("objects.refused.privilege");
            }
            let privilege = asked.join(", ");
            let role = role(field(1)?);
            let (verb, to) = match action {
                Action::Grant => ("GRANT", "TO"),
                _ => ("REVOKE", "FROM"),
            };
            format!("{verb} {privilege} ON {on} {target} {to} {role}")
        }
        Action::Join => format!("GRANT {} TO {target}", quote(field(0)?)),
        Action::Leave => format!("REVOKE {} FROM {target}", quote(field(0)?)),
        Action::Attributes => format!("ALTER ROLE {target} WITH {}", attributes(field(0)?)?),
        // the server makes the verifier it stores out of this text
        Action::Password => format!("ALTER ROLE {target} PASSWORD {}", literal(field(0)?)),
        Action::Owner => format!("ALTER {keyword} {target} OWNER TO {}", role(field(0)?)),
        Action::Truncate => {
            let asked = options(fields, TRUNCATE)?;
            let has = |word: &str| asked.iter().any(|one| one == word);
            let only = if has("ONLY") { "ONLY " } else { "" };
            let restart = if has("RESTART") {
                " RESTART IDENTITY"
            } else {
                ""
            };
            let cascade = if has("CASCADE") { " CASCADE" } else { "" };
            format!("TRUNCATE TABLE {only}{target}{restart}{cascade}")
        }
        Action::Vacuum => tool("VACUUM", &target, options(fields, VACUUM)?),
        Action::Analyze => tool("ANALYZE", &target, options(fields, ANALYZE)?),
        Action::Refresh if object.kind == Kind::Subscription => {
            format!("ALTER SUBSCRIPTION {target} REFRESH PUBLICATION")
        }
        Action::Refresh => format!("REFRESH MATERIALIZED VIEW {target}"),
        Action::Enable => format!("ALTER {keyword} {target} ENABLE"),
        Action::Disable => format!("ALTER {keyword} {target} DISABLE"),
        Action::Drop => format!("DROP {keyword} {target}"),
        Action::UserMapping => {
            let options = fields.get(1).map(|text| text.trim()).unwrap_or_default();
            let options = match options {
                "" => String::new(),
                options => format!(" OPTIONS ({})", fragment(options)?),
            };
            format!(
                "CREATE USER MAPPING FOR {} SERVER {target}{options}",
                role(field(0)?)
            )
        }
        Action::ImportSchema => {
            let tables: Vec<String> = fields
                .get(2)
                .map_or("", String::as_str)
                .split(',')
                .map(str::trim)
                .filter(|table| !table.is_empty())
                .map(quote)
                .collect();
            let only = if tables.is_empty() {
                String::new()
            } else {
                format!(" LIMIT TO ({})", tables.join(", "))
            };
            format!(
                "IMPORT FOREIGN SCHEMA {}{only} FROM SERVER {target} INTO {}",
                quote(field(0)?),
                quote(field(1)?)
            )
        }
        // these are of a column, which `child_statement` takes, and the source is above
        Action::Source
        | Action::Type
        | Action::Default
        | Action::SetNotNull
        | Action::DropNotNull => {
            return Err("objects.refused.unread");
        }
    })
}

fn filled(fields: &[String], at: usize) -> Result<&str, Refusal> {
    fields
        .get(at)
        .map(String::as_str)
        .filter(|text| !text.trim().is_empty())
        .ok_or("objects.refused.empty")
}

/// A type or an expression is SQL of its own, so it must not end the statement.
fn fragment(text: &str) -> Result<&str, Refusal> {
    let text = text.trim();
    if text.contains(';') || text.contains("--") || text.contains("/*") {
        return Err("objects.refused.type");
    }
    Ok(text)
}

/// The statement for what belongs to the table or view called `relation`.
fn child_statement(
    object: &ObjectRef,
    relation: &str,
    action: Action,
    fields: &[String],
) -> Result<String, Refusal> {
    use ObjectKind as Kind;
    let schema = quote(&object.schema);
    let table = format!("{schema}.{}", quote(relation));
    let name = quote(&object.name);
    let keyword = match object.kind {
        Kind::Column => "COLUMN",
        Kind::Key => "CONSTRAINT",
        Kind::Index => "INDEX",
        Kind::Trigger => "TRIGGER",
        Kind::Rule => "RULE",
        Kind::Policy => "POLICY",
        _ => return Err("objects.refused.unread"),
    };
    Ok(match (action, object.kind) {
        (Action::Rename, kind) => {
            let new = quote(filled(fields, 0)?);
            match kind {
                Kind::Column | Kind::Key => {
                    format!("ALTER TABLE {table} RENAME {keyword} {name} TO {new}")
                }
                Kind::Index => format!("ALTER INDEX {schema}.{name} RENAME TO {new}"),
                _ => format!("ALTER {keyword} {name} ON {table} RENAME TO {new}"),
            }
        }
        (Action::Comment, kind) => {
            let comment = fields.first().map(String::as_str).unwrap_or_default();
            let comment = if comment.is_empty() {
                "NULL".to_owned()
            } else {
                literal(comment)
            };
            let target = match kind {
                Kind::Column => format!("{table}.{name}"),
                Kind::Index => format!("{schema}.{name}"),
                _ => format!("{name} ON {table}"),
            };
            format!("COMMENT ON {keyword} {target} IS {comment}")
        }
        (Action::Type, Kind::Column) => {
            let data_type = fragment(filled(fields, 0)?)?;
            format!("ALTER TABLE {table} ALTER COLUMN {name} TYPE {data_type}")
        }
        (Action::Default, Kind::Column) => {
            match fragment(fields.first().map(String::as_str).unwrap_or_default())? {
                "" => format!("ALTER TABLE {table} ALTER COLUMN {name} DROP DEFAULT"),
                value => format!("ALTER TABLE {table} ALTER COLUMN {name} SET DEFAULT {value}"),
            }
        }
        (Action::SetNotNull, Kind::Column) => {
            format!("ALTER TABLE {table} ALTER COLUMN {name} SET NOT NULL")
        }
        (Action::DropNotNull, Kind::Column) => {
            format!("ALTER TABLE {table} ALTER COLUMN {name} DROP NOT NULL")
        }
        (Action::Enable, Kind::Trigger) => format!("ALTER TABLE {table} ENABLE TRIGGER {name}"),
        (Action::Disable, Kind::Trigger) => format!("ALTER TABLE {table} DISABLE TRIGGER {name}"),
        (Action::Drop, Kind::Column | Kind::Key) => {
            format!("ALTER TABLE {table} DROP {keyword} {name}")
        }
        (Action::Drop, Kind::Index) => format!("DROP INDEX {schema}.{name}"),
        (Action::Drop, _) => format!("DROP {keyword} {name} ON {table}"),
        _ => return Err("objects.refused.unread"),
    })
}
