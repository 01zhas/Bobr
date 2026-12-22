//! Driver declarations and what is sent to the worker to open a connection.

use std::collections::BTreeMap;
use std::fmt;

use bobr_core::{Error, ErrorCode};
use bobr_jdbc::protocol::{Hidden, Message};
use bobr_sql::Dialect;

use crate::url;

/// One driver of the `dataSourceProvider` extension point.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Driver {
    /// The id of DBeaver, so that stored profiles keep working.
    pub id: String,
    /// The provider that browses its databases.
    pub provider: String,
    pub label: String,
    pub class: String,
    pub url_template: String,
    pub default_port: Option<String>,
    pub default_database: Option<String>,
    pub default_user: Option<String>,
    /// `None` when the splitter and formatter do not know the dialect.
    pub dialect: Option<Dialect>,
    /// Properties set on every connection unless the profile sets them.
    pub properties: Vec<(String, String)>,
    /// Maven coordinates of the files the driver needs. The client finds or downloads them and
    /// asks the user about their license; the worker only loads local files.
    pub artifacts: Vec<String>,
}

/// A password. `Debug` hides it and nothing here writes it anywhere.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Password(pub String);

impl fmt::Debug for Password {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("<hidden>")
    }
}

/// What a connection profile says.
#[derive(Debug, Clone, Default)]
pub struct Settings {
    pub host: Option<String>,
    pub port: Option<String>,
    pub database: Option<String>,
    pub server: Option<String>,
    pub user: Option<String>,
    /// An address typed by the user; used when none of the parts above is given.
    pub url: Option<String>,
    pub properties: Vec<(String, String)>,
}

/// Everything the worker needs.
#[derive(Debug, Clone)]
pub struct Connection {
    class: String,
    jars: Vec<String>,
    url: Hidden<String>,
    properties: Hidden<Vec<(String, String)>>,
}

impl Connection {
    pub fn url(&self) -> &str {
        &self.url.0
    }

    pub fn message(&self, request: u64, auto_commit: bool) -> Message {
        Message::Connect {
            request,
            driver: self.class.clone(),
            jars: self.jars.clone(),
            url: self.url.clone(),
            properties: self.properties.clone(),
            auto_commit,
        }
    }

    pub fn driver_info(&self, request: u64) -> Message {
        Message::DriverInfo {
            request,
            driver: self.class.clone(),
            jars: self.jars.clone(),
            url: self.url.clone(),
        }
    }
}

fn invalid(message: impl AsRef<str>) -> Error {
    Error::new(ErrorCode::InvalidArgument, message)
}

impl Driver {
    pub fn connection(
        &self,
        settings: &Settings,
        password: Option<&Password>,
        jars: Vec<String>,
    ) -> Result<Connection, Error> {
        if jars.is_empty() {
            return Err(invalid(format!("No files of the driver {}", self.id)));
        }
        let given = |value: &Option<String>| value.clone().filter(|v| !v.is_empty());
        let parts = [
            &settings.host,
            &settings.port,
            &settings.server,
            &settings.database,
        ];
        let typed = given(&settings.url);
        let url = match typed {
            Some(url) if parts.iter().all(|part| given(part).is_none()) => url,
            _ => {
                let port = given(&settings.port).or_else(|| self.default_port.clone());
                let database = given(&settings.database).or_else(|| self.default_database.clone());
                let mut values = BTreeMap::new();
                for (name, value) in [
                    ("host", &settings.host),
                    ("port", &port),
                    ("server", &settings.server),
                    ("database", &database),
                    ("folder", &database),
                    ("file", &database),
                    ("user", &settings.user),
                ] {
                    if let Some(value) = value {
                        values.insert(name, value.as_str());
                    }
                }
                url::expand(&self.url_template, &values)?
            }
        };

        let mut properties: BTreeMap<String, String> = self.properties.iter().cloned().collect();
        properties.extend(settings.properties.iter().cloned());
        if let Some(user) = given(&settings.user).or_else(|| self.default_user.clone()) {
            properties.insert("user".to_owned(), user);
        }
        if let Some(Password(password)) = password {
            properties.insert("password".to_owned(), password.clone());
        }
        Ok(Connection {
            class: self.class.clone(),
            jars,
            url: Hidden(url),
            properties: Hidden(properties.into_iter().collect()),
        })
    }
}

/// Drivers by id.
#[derive(Debug, Default)]
pub struct DriverRegistry(BTreeMap<String, Driver>);

impl DriverRegistry {
    /// The declarations that ship with the client. More come with their providers.
    pub fn built_in() -> Self {
        let mut registry = Self::default();
        registry
            .register(Driver {
                id: "postgres-jdbc".to_owned(),
                provider: crate::generic::ID.to_owned(),
                label: "PostgreSQL".to_owned(),
                class: "org.postgresql.Driver".to_owned(),
                url_template: "jdbc:postgresql://{host}[:{port}]/[{database}]".to_owned(),
                default_port: Some("5432".to_owned()),
                default_database: Some("postgres".to_owned()),
                default_user: Some("postgres".to_owned()),
                dialect: Some(Dialect::PostgreSql),
                properties: Vec::new(),
                artifacts: vec!["org.postgresql:postgresql:42.7.15".to_owned()],
            })
            .expect("built-in drivers have their own ids");
        registry
    }

    pub fn register(&mut self, driver: Driver) -> Result<(), Error> {
        if driver.id.is_empty() || driver.class.is_empty() {
            return Err(invalid("A driver needs an id and a class"));
        }
        if self.0.contains_key(&driver.id) {
            return Err(invalid(format!(
                "Driver {} is already registered",
                driver.id
            )));
        }
        self.0.insert(driver.id.clone(), driver);
        Ok(())
    }

    pub fn get(&self, id: &str) -> Option<&Driver> {
        self.0.get(id)
    }

    pub fn iter(&self) -> impl Iterator<Item = &Driver> {
        self.0.values()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn postgresql() -> Driver {
        let registry = DriverRegistry::built_in();
        registry.get("postgres-jdbc").expect("built in").clone()
    }

    fn jars() -> Vec<String> {
        vec!["driver.jar".to_owned()]
    }

    #[test]
    fn keeps_the_password_out_of_the_address_and_of_debug_output() {
        let settings = Settings {
            host: Some("db".to_owned()),
            properties: vec![("sslmode".to_owned(), "require".to_owned())],
            ..Settings::default()
        };
        let password = Password("s3cret".to_owned());
        let connection = postgresql()
            .connection(&settings, Some(&password), jars())
            .unwrap();
        assert_eq!(connection.url(), "jdbc:postgresql://db:5432/postgres");
        assert_eq!(
            connection.properties.0,
            [
                ("password".to_owned(), "s3cret".to_owned()),
                ("sslmode".to_owned(), "require".to_owned()),
                ("user".to_owned(), "postgres".to_owned()),
            ]
        );
        for text in [
            format!("{connection:?}"),
            format!("{password:?}"),
            format!("{:?}", connection.message(1, true)),
        ] {
            assert!(!text.contains("s3cret"), "{text}");
        }
    }

    #[test]
    fn takes_a_typed_address_only_without_parts() {
        let mut settings = Settings {
            url: Some("jdbc:postgresql://typed/x".to_owned()),
            ..Settings::default()
        };
        let driver = postgresql();
        let url = |settings: &Settings| {
            driver
                .connection(settings, None, jars())
                .map(|c| c.url().to_owned())
        };
        assert_eq!(url(&settings).unwrap(), "jdbc:postgresql://typed/x");
        settings.host = Some("db".to_owned());
        assert_eq!(
            url(&settings).unwrap(),
            "jdbc:postgresql://db:5432/postgres"
        );
    }

    #[test]
    fn refuses_a_second_driver_with_the_same_id_and_a_driver_without_files() {
        let mut registry = DriverRegistry::built_in();
        assert!(registry.register(postgresql()).is_err());
        // Another driver with the same class is fine.
        let mut other = postgresql();
        other.id = "postgres-other".to_owned();
        registry.register(other).unwrap();
        assert_eq!(registry.iter().count(), 2);
        assert!(
            postgresql()
                .connection(&Settings::default(), None, Vec::new())
                .is_err()
        );
    }
}
