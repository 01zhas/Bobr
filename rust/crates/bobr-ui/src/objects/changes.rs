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
    Drop,
}

impl Action {
    pub fn of(kind: ObjectKind) -> &'static [Action] {
        use Action::*;
        match kind {
            ObjectKind::Table | ObjectKind::ForeignTable => {
                &[Rename, Comment, AddColumn, DropColumn, Grant, Revoke, Drop]
            }
            ObjectKind::View | ObjectKind::Procedure | ObjectKind::Aggregate => {
                &[Rename, Comment, Grant, Revoke, Drop]
            }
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

/// The statement of `action` with the texts of its fields. `type_name` is the `type` property of
/// the object as the provider reads it, such as `MATERIALIZED VIEW`.
pub fn statement(
    object: &ObjectRef,
    type_name: &str,
    action: Action,
    fields: &[String],
) -> Result<String, Refusal> {
    let keyword = match (object.kind, type_name) {
        // covers functions and procedures
        (ObjectKind::Procedure | ObjectKind::Aggregate, _) => "ROUTINE",
        (ObjectKind::ForeignTable, _) | (ObjectKind::Table, "FOREIGN TABLE") => "FOREIGN TABLE",
        (ObjectKind::Table, _) => "TABLE",
        (ObjectKind::View, "MATERIALIZED VIEW") => "MATERIALIZED VIEW",
        (ObjectKind::View, "VIEW") => "VIEW",
        _ => return Err("objects.refused.unread"),
    };
    let target = format!("{}.{}", quote(&object.schema), quote(&object.name));
    let field = |at: usize| {
        fields
            .get(at)
            .map(String::as_str)
            .filter(|text| !text.trim().is_empty())
            .ok_or("objects.refused.empty")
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
            let known: &[&str] = match object.kind {
                ObjectKind::Procedure | ObjectKind::Aggregate => &["EXECUTE"],
                _ => &[
                    "SELECT",
                    "INSERT",
                    "UPDATE",
                    "DELETE",
                    "TRUNCATE",
                    "REFERENCES",
                    "TRIGGER",
                ],
            };
            if !known.contains(&privilege.as_str()) {
                return Err("objects.refused.privilege");
            }
            let role = field(1)?;
            let role = if role.eq_ignore_ascii_case("public") {
                "PUBLIC".to_owned()
            } else {
                quote(role)
            };
            let on = match object.kind {
                ObjectKind::Procedure | ObjectKind::Aggregate => "ROUTINE",
                _ => "TABLE",
            };
            let (verb, to) = match action {
                Action::Grant => ("GRANT", "TO"),
                _ => ("REVOKE", "FROM"),
            };
            format!("{verb} {privilege} ON {on} {target} {to} {role}")
        }
        Action::Drop => format!("DROP {keyword} {target}"),
    })
}
