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
    Drop,
}

impl Action {
    pub fn of(kind: ObjectKind) -> &'static [Action] {
        use Action::*;
        match kind {
            ObjectKind::Table | ObjectKind::ForeignTable => {
                &[Rename, Comment, AddColumn, DropColumn, Grant, Revoke, Drop]
            }
            ObjectKind::View
            | ObjectKind::Procedure
            | ObjectKind::Aggregate
            | ObjectKind::Schema
            | ObjectKind::Database
            | ObjectKind::Sequence => &[Rename, Comment, Grant, Revoke, Drop],
            ObjectKind::Role => &[Rename, Comment, Attributes, Password, Join, Leave, Drop],
            ObjectKind::DataType => &[Rename, Comment, Drop],
            ObjectKind::Tablespace
            | ObjectKind::Extension
            | ObjectKind::EventTrigger
            | ObjectKind::Publication
            | ObjectKind::ForeignWrapper
            | ObjectKind::ForeignServer => &[Comment, Drop],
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
            Action::Join | Action::Leave => &["objects.field.role"],
            Action::Attributes => &["objects.field.attributes"],
            Action::Password => &["objects.field.password"],
            Action::Drop => &[],
        }
    }

    /// Whether data is lost which the database cannot give back.
    pub fn irreversible(self) -> bool {
        matches!(self, Action::Drop | Action::DropColumn)
    }
}

/// Why there is no statement: the key of the message in the catalog.
pub type Refusal = &'static str;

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

/// The statement of `action` with the texts of its fields. `type_name` is the `type` property of
/// the object as the provider reads it, such as `MATERIALIZED VIEW`.
pub fn statement(
    object: &ObjectRef,
    type_name: &str,
    action: Action,
    fields: &[String],
) -> Result<String, Refusal> {
    use ObjectKind as Kind;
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
        _ => return Err("objects.refused.unread"),
    };
    // a foreign server has its wrapper where others have their schema
    let target = if object.schema.is_empty() || object.kind == Kind::ForeignServer {
        quote(&object.name)
    } else {
        format!("{}.{}", quote(&object.schema), quote(&object.name))
    };
    let field = |at: usize| {
        fields
            .get(at)
            .map(String::as_str)
            .filter(|text| !text.trim().is_empty())
            .ok_or("objects.refused.empty")
    };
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
            let (name, data_type) = (field(0)?, field(1)?.trim());
            // a type is SQL of its own, so it must not end the statement
            if data_type.contains(';') || data_type.contains("--") || data_type.contains("/*") {
                return Err("objects.refused.type");
            }
            format!(
                "ALTER {keyword} {target} ADD COLUMN {} {data_type}",
                quote(name)
            )
        }
        Action::DropColumn => format!("ALTER {keyword} {target} DROP COLUMN {}", quote(field(0)?)),
        Action::Grant | Action::Revoke => {
            let privilege = field(0)?.trim().to_ascii_uppercase();
            let (known, on): (&[&str], &str) = match object.kind {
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
            };
            if !known.contains(&privilege.as_str()) {
                return Err("objects.refused.privilege");
            }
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
        Action::Drop => format!("DROP {keyword} {target}"),
    })
}
