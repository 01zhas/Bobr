//! The connection form, as the settings layer of a shell shows it.

use std::collections::BTreeMap;

use bobr_core::{Error, ErrorCode};

use crate::{Password, Settings};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FieldKind {
    Text,
    Port,
    /// Hidden on the screen and kept in the credential store.
    Secret,
    Choice(&'static [&'static str]),
    File,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Field {
    /// The key of the value; also the property of the driver where there is one.
    pub id: &'static str,
    pub label: &'static str,
    pub kind: FieldKind,
    pub default: &'static str,
}

const SSL_MODES: &[&str] = &[
    "disable",
    "allow",
    "prefer",
    "require",
    "verify-ca",
    "verify-full",
];

const fn field(
    id: &'static str,
    label: &'static str,
    kind: FieldKind,
    default: &'static str,
) -> Field {
    Field {
        id,
        label,
        kind,
        default,
    }
}

const FIELDS: &[Field] = &[
    field("host", "Host", FieldKind::Text, "localhost"),
    field("port", "Port", FieldKind::Port, "5432"),
    field("database", "Database", FieldKind::Text, "postgres"),
    field("user", "Username", FieldKind::Text, "postgres"),
    field("password", "Password", FieldKind::Secret, ""),
    field("sslmode", "SSL mode", FieldKind::Choice(SSL_MODES), ""),
    field("sslrootcert", "CA certificate", FieldKind::File, ""),
    field("sslcert", "Client certificate", FieldKind::File, ""),
    field("sslkey", "Client private key", FieldKind::File, ""),
    field("role", "Session role", FieldKind::Text, ""),
    field(
        "show_templates",
        "Show template databases",
        FieldKind::Choice(&["true"]),
        "",
    ),
];

/// The setting under which the navigator of the connection lists template databases.
pub(super) const TEMPLATES: &str = "bobr.show_templates";
/// The setting under which the navigator of the connection tells the sizes of databases.
pub(super) const STATISTICS: &str = "bobr.database_statistics";

/// Adds what the preferences of the client ask of each session of a connection.
pub fn prefer(settings: &mut Settings, templates: bool, statistics: bool) {
    let wanted = [(templates, TEMPLATES), (statistics, STATISTICS)];
    for (_, name) in wanted.into_iter().filter(|(wanted, _)| *wanted) {
        let option = format!("-c {name}=on");
        let properties = &mut settings.properties;
        match properties.iter_mut().find(|(id, _)| id == "options") {
            Some((_, options)) if options.contains(&option) => {}
            Some((_, options)) => *options = format!("{options} {option}"),
            None => properties.push(("options".to_owned(), option)),
        }
    }
}

pub fn form() -> &'static [Field] {
    FIELDS
}

fn invalid(message: String) -> Error {
    Error::new(ErrorCode::InvalidArgument, message)
}

/// What the filled form says. An empty value is a value not given. No error quotes a value.
pub fn settings(values: &BTreeMap<String, String>) -> Result<(Settings, Option<Password>), Error> {
    let mut settings = Settings::default();
    let mut password = None;
    // what the server is told about each session at its start
    let mut options = Vec::new();
    for (id, value) in values {
        let field = FIELDS
            .iter()
            .find(|field| field.id == id)
            .ok_or_else(|| invalid(format!("The form has no field {id}")))?;
        if value.is_empty() {
            continue;
        }
        match field.kind {
            FieldKind::Port if value.parse::<u16>().map_or(true, |port| port == 0) => {
                return Err(invalid(format!(
                    "{} is a number from 1 to 65535",
                    field.label
                )));
            }
            FieldKind::Choice(choices) if !choices.contains(&value.as_str()) => {
                return Err(invalid(format!("Unknown {}", field.label)));
            }
            _ => {}
        }
        let value = value.clone();
        match field.id {
            "host" => settings.host = Some(value),
            "port" => settings.port = Some(value),
            "database" => settings.database = Some(value),
            "user" => settings.user = Some(value),
            "password" => password = Some(Password(value)),
            // the server splits the options at spaces, which a backslash keeps
            "role" => {
                let role = value.replace('\\', "\\\\").replace(' ', "\\ ");
                options.push(format!("-c role={role}"));
            }
            "show_templates" => options.push(format!("-c {TEMPLATES}=on")),
            property => settings.properties.push((property.to_owned(), value)),
        }
    }
    if !options.is_empty() {
        let options = options.join(" ");
        settings.properties.push(("options".to_owned(), options));
    }
    if settings.host.is_none() {
        return Err(invalid("Host is required".to_owned()));
    }
    Ok((settings, password))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn values(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect()
    }

    #[test]
    fn the_form_fills_settings_and_keeps_the_password_apart() {
        let (settings, password) = settings(&values(&[
            ("host", "db"),
            ("port", "5433"),
            ("password", "secret"),
            ("sslmode", "require"),
            ("sslkey", ""),
        ]))
        .unwrap();
        assert_eq!(settings.port.as_deref(), Some("5433"));
        assert_eq!(settings.properties, [("sslmode".into(), "require".into())]);
        assert_eq!(password, Some(Password("secret".into())));
    }

    #[test]
    fn the_role_and_the_templates_are_options_of_the_session() {
        let (settings, _) = settings(&values(&[
            ("host", "db"),
            ("role", "data readers"),
            ("show_templates", "true"),
        ]))
        .unwrap();
        assert_eq!(
            settings.properties,
            [(
                "options".into(),
                "-c role=data\\ readers -c bobr.show_templates=on".into()
            )]
        );
    }

    #[test]
    fn a_wrong_value_is_named_but_not_quoted() {
        for pairs in [
            &[("host", "h"), ("port", "0")][..],
            &[("host", "h"), ("sslmode", "maybe")],
            &[("host", "")],
            &[("host", "h"), ("other", "x")],
        ] {
            let error = settings(&values(pairs)).unwrap_err();
            assert!(!error.report().contains("maybe"));
        }
    }
}
