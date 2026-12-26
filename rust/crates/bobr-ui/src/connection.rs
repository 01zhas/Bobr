//! The active connection of the window: what the SQL console, the navigator, the wizard and the
//! completion ask before they reach a database.
//!
//! ```ignore
//! let connections = connection::global(cx);
//! cx.subscribe(&connections, |_, _, _: &ConnectionEvent, cx| ...);
//! if let Some(active) = connections.read(cx).active() {
//!     // `active.worker` and `active.session` on a background task
//! }
//! ```
//!
//! Calls of the worker block, so they belong to `cx.background_spawn`. A password comes from the
//! form and is handed to the driver. An open connection keeps it in memory, to open the other
//! databases of the server; it is written nowhere.

pub mod bootstrap;
pub mod events;
pub mod exchange_view;
pub mod foreign_view;
pub mod import;
pub mod import_view;
pub mod metadata;
pub mod model;
pub mod network;
pub mod url_view;
pub mod view;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use bobr_jdbc::execution::{Transaction, transaction};
use bobr_jdbc::protocol::Message;
use bobr_jdbc::supervisor::{Launch, Session, Supervisor};
use bobr_network::tls::NameCheckThroughTunnel;
use bobr_providers::{Driver, DriverRegistry, Password, Settings, pg};
use bobr_workspace::behavior::{Behavior, behavior, connection_types};
use gpui_kit::prelude::*;
use gpui_kit::{App, Context, Entity, EventEmitter, Global};
use serde_json::Value;

use crate::settings::model::{PG_LEGACY_TIMEZONE, PG_STATISTICS, PG_TEMPLATES, Scope, Values};

pub use self::network::{Network, Refusal};

const CONNECT_WAIT: Duration = Duration::from_secs(60);

/// What the client needs to start the JDBC worker.
#[derive(Debug, Clone)]
pub struct Java {
    pub java: PathBuf,
    /// The classes or the jar of the worker.
    pub worker: PathBuf,
    /// The folder with the jars of the drivers.
    pub drivers: PathBuf,
}

impl Java {
    /// `JAVA_HOME`, `BOBR_JDBC_WORKER` and `BOBR_JDBC_DRIVERS`, with `jdbc-worker` and `drivers`
    /// in the data folder of the client when they are not set.
    pub fn from_environment(data: &Path) -> Self {
        let path = |name: &str| std::env::var_os(name).map(PathBuf::from);
        // A program started from the Finder has no variables of a shell, so it brings its own
        let bundled = |file: &str| resources().map(|r| r.join(file)).filter(|p| p.exists());
        Self {
            java: bundled("jre/bin/java")
                .or_else(|| path("JAVA_HOME").map(|home| home.join("bin/java")))
                .unwrap_or_else(|| "java".into()),
            worker: path("BOBR_JDBC_WORKER")
                .or_else(|| bundled("jdbc-worker.jar"))
                .unwrap_or_else(|| data.join("jdbc-worker")),
            drivers: path("BOBR_JDBC_DRIVERS").unwrap_or_else(|| data.join("drivers")),
        }
    }

    /// The jars of a driver: those of its own folder, else the ones of the folder of the
    /// drivers.
    pub fn jars_of(&self, driver: &str) -> Vec<String> {
        let own = Self::jars_in(&self.drivers.join(driver));
        if own.is_empty() { self.jars() } else { own }
    }

    /// The jars in the folder of the drivers.
    pub fn jars(&self) -> Vec<String> {
        Self::jars_in(&self.drivers)
    }

    fn jars_in(folder: &Path) -> Vec<String> {
        let entries = std::fs::read_dir(folder).into_iter().flatten();
        let mut jars: Vec<String> = entries
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.extension().is_some_and(|e| e == "jar"))
            .map(|path| path.to_string_lossy().into_owned())
            .collect();
        jars.sort();
        jars
    }
}

/// `Contents/Resources` of the macOS application the program runs from.
pub fn resources() -> Option<PathBuf> {
    let program = std::env::current_exe().ok()?;
    let resources = program.parent()?.parent()?.join("Resources");
    resources.is_dir().then_some(resources)
}

/// A connection profile of the workspace.
#[derive(Debug, Clone)]
pub struct Profile {
    pub project: String,
    pub id: String,
    pub name: String,
    pub driver: String,
    pub settings: Settings,
    /// The SSH tunnel and the proxy.
    pub network: Network,
    /// What the type of the connection and its settings ask for.
    pub behavior: Behavior,
}

/// The profiles of the state of the workspace, by project and name.
pub fn profiles(state: &Value) -> Vec<Profile> {
    let projects = state["projects"].as_object().into_iter().flatten();
    let mut found: Vec<Profile> = projects
        .flat_map(|(project, content)| {
            let types = connection_types(content);
            let profiles = content["profiles"].as_object().into_iter().flatten();
            profiles.map(move |(id, profile)| {
                let configuration = &profile["configuration"];
                let text = |key: &str| configuration[key].as_str().map(str::to_owned);
                let properties = configuration["properties"]
                    .as_object()
                    .into_iter()
                    .flatten();
                // a connection with a network profile takes its handlers from the profile
                let shared = configuration["config-profile"]
                    .as_str()
                    .map(|name| &content["network-profiles"][name])
                    .filter(|shared| shared["handlers"].is_object());
                Profile {
                    behavior: behavior(profile, &types),
                    project: project.clone(),
                    id: id.clone(),
                    name: profile["name"].as_str().unwrap_or(id).to_owned(),
                    driver: profile["driver"].as_str().unwrap_or_default().to_owned(),
                    network: Network::read(shared.unwrap_or(configuration)),
                    settings: Settings {
                        host: text("host"),
                        port: text("port"),
                        database: text("database"),
                        server: text("server"),
                        user: text("user"),
                        url: text("url"),
                        properties: properties
                            .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_owned())))
                            .collect(),
                    },
                }
            })
        })
        .collect();
    found.sort_by(|a, b| (&a.project, &a.name).cmp(&(&b.project, &b.name)));
    found
}

/// An open connection.
pub struct Active {
    /// The project and the id of its profile.
    pub project: String,
    pub id: String,
    pub name: String,
    /// Its `provider` and `dialect` say how to read it.
    pub driver: Driver,
    pub worker: Arc<Supervisor>,
    pub session: Session,
    pub behavior: Behavior,
    /// Grows with each connection, so that late answers of an earlier one are told apart.
    pub generation: u64,
    login: Login,
    /// The sessions of other databases of the server, opened when first asked for.
    databases: Mutex<HashMap<String, Session>>,
    /// The tunnel or the proxy port, closed with the connection.
    _route: Option<network::Route>,
}

/// What it takes to connect again. `Password` hides itself in debug texts.
struct Login {
    settings: Settings,
    password: Option<Password>,
    jars: Vec<String>,
}

impl Active {
    /// The session which reads `database`, or the one of the connection itself without one.
    /// Connects and waits when it is the first time.
    pub fn session_of(&self, database: Option<&str>) -> Result<Session, String> {
        let Some(database) = database else {
            return Ok(self.session);
        };
        self.kept(database, |settings| {
            settings.database = Some(database.to_owned());
        })
    }

    /// The main session and those of other databases.
    pub fn sessions(&self) -> Vec<Session> {
        let others = self
            .databases
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        std::iter::once(self.session)
            .chain(others.values().copied())
            .collect()
    }

    /// The database the connection was opened to.
    pub fn database(&self) -> String {
        let named = self.login.settings.database.clone();
        named
            .filter(|name| !name.is_empty())
            .or_else(|| self.driver.default_database.clone())
            .unwrap_or_default()
    }

    /// Where the programs of the database connect to, with the password of this connection.
    pub fn server(&self) -> Result<pg::dump::Server, String> {
        let mut settings = self.login.settings.clone();
        settings.port = settings
            .port
            .filter(|port| !port.is_empty())
            .or_else(|| self.driver.default_port.clone());
        settings.user = settings
            .user
            .filter(|user| !user.is_empty())
            .or_else(|| self.driver.default_user.clone());
        pg::dump::Server::new(&settings, self.login.password.as_ref())
            .map_err(|error| error.to_string())
    }

    /// A session which only watches the server, so that no statement of an editor is in its way.
    pub fn monitor_session(&self) -> Result<Session, String> {
        // no database has an empty name
        self.kept("", |_| {})
    }

    fn kept(&self, key: &str, change: impl FnOnce(&mut Settings)) -> Result<Session, String> {
        // held while connecting, so that two lists do not open two sessions
        let mut sessions = self
            .databases
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(session) = sessions.get(key) {
            return Ok(*session);
        }
        let session = self.new_session(key, change)?;
        sessions.insert(key.to_owned(), session);
        Ok(session)
    }

    /// A session which the caller closes. It is on the database `database`, or on that of the
    /// connection without one.
    pub fn own_session(&self, database: Option<&str>) -> Result<Session, String> {
        let database = database.unwrap_or_default();
        self.new_session(database, |settings| {
            if !database.is_empty() {
                settings.database = Some(database.to_owned());
            }
        })
    }

    fn new_session(
        &self,
        key: &str,
        change: impl FnOnce(&mut Settings),
    ) -> Result<Session, String> {
        let mut settings = self.login.settings.clone();
        let parts = [&settings.host, &settings.port, &settings.server];
        let typed = settings.url.as_deref().is_some_and(|url| !url.is_empty());
        if !key.is_empty()
            && typed
            && parts
                .iter()
                .all(|part| part.as_deref().unwrap_or_default().is_empty())
        {
            return Err(
                "A connection by address opens only its own database. Give host and port instead"
                    .to_owned(),
            );
        }
        change(&mut settings);
        let session = start(
            &self.worker,
            &self.driver,
            &settings,
            self.login.password.as_ref(),
            self.login.jars.clone(),
        )?;
        bootstrap::run(&self.worker, session, &self.driver, &self.behavior)?;
        Ok(session)
    }
}

fn start(
    worker: &Supervisor,
    driver: &Driver,
    settings: &Settings,
    password: Option<&Password>,
    jars: Vec<String>,
) -> Result<Session, String> {
    let connection = driver
        .connection(settings, password, jars)
        .map_err(|error| error.to_string())?;
    let mut request = worker
        .open(|request| connection.message(request, true))
        .map_err(|gone| gone.error.to_string())?;
    let reply = request
        .next_timeout(CONNECT_WAIT)
        .ok_or("The database did not answer in time")?
        .map_err(|gone| gone.error.to_string())?;
    request.session(&reply).ok_or_else(|| match reply {
        Message::Failed(failure) => failure.message.0,
        _ => "The worker did not connect".to_owned(),
    })
}

/// Properties which carry the preferences to [`dial`]; no driver sees them.
const PREFERRED: [&str; 3] = [PG_TEMPLATES, PG_STATISTICS, PG_LEGACY_TIMEZONE];

/// The profile with the preferences of its connection, as `settings.json` in `root` has them.
pub fn preferred(mut profile: Profile, root: &Path) -> Profile {
    let text = std::fs::read(root.join("settings.json")).unwrap_or_default();
    let values = Values::from_value(serde_json::from_slice(&text).unwrap_or_default());
    let scope = Scope::Connection(profile.project.clone(), profile.id.clone());
    for key in PREFERRED {
        if values.effective(&scope, key) == true {
            let properties = &mut profile.settings.properties;
            properties.push((key.to_owned(), String::new()));
        }
    }
    profile
}

/// Takes the preferences out of the properties and does what they ask of a PostgreSQL
/// connection; returns the options of the JVM of the worker.
fn apply_preferences(settings: &mut Settings, postgres: bool) -> Vec<String> {
    let mut wanted = [false; 3];
    settings.properties.retain(|(id, _)| {
        let found = PREFERRED.iter().position(|key| key == id);
        if let Some(at) = found {
            wanted[at] = true;
        }
        found.is_none()
    });
    let mut options = vec!["-Xmx512m".to_owned()];
    let [templates, statistics, legacy_timezone] = wanted;
    if postgres {
        pg::prefer(settings, templates, statistics);
        let zone = jiff::tz::TimeZone::system();
        // servers know only one of the two names, as CE replaces them
        let other = match zone.iana_name() {
            Some("Asia/Calcutta") if legacy_timezone => Some("Asia/Kolkata"),
            Some("Asia/Kolkata") if legacy_timezone => Some("Asia/Calcutta"),
            _ => None,
        };
        options.extend(other.map(|zone| format!("-Duser.timezone={zone}")));
    }
    options
}

/// Connects and waits for the answer. The error is for the user; it may quote the database.
pub fn open(
    java: &Java,
    profile: &Profile,
    password: Option<Password>,
    generation: u64,
) -> Result<Active, String> {
    dial(java, profile, password, generation).map_err(|refusal| refusal.message)
}

/// [`open`] which also says which unknown SSH server key stopped it.
pub fn dial(
    java: &Java,
    profile: &Profile,
    password: Option<Password>,
    generation: u64,
) -> Result<Active, Refusal> {
    let drivers = DriverRegistry::with_user(&java.drivers);
    let driver = drivers
        .get(&profile.driver)
        .ok_or_else(|| format!("No driver {}", profile.driver))?;
    let mut settings = profile.settings.clone();
    let given = |value: &Option<String>| value.clone().filter(|v| !v.is_empty());
    let host = given(&settings.host).unwrap_or_default();
    let port = given(&settings.port).or_else(|| driver.default_port.clone());
    let route = profile
        .network
        .open(&host, port.as_deref().unwrap_or_default())?;
    if let Some(route) = &route {
        let verify_name = ("sslmode".to_owned(), "verify-full".to_owned());
        if settings.properties.contains(&verify_name) {
            return Err(NameCheckThroughTunnel.to_string().into());
        }
        let (host, port) = route.address();
        settings.host = Some(host);
        settings.port = Some(port);
    }
    let postgres = driver.dialect == Some(bobr_sql::Dialect::PostgreSql);
    let options = apply_preferences(&mut settings, postgres);
    let worker = Arc::new(Supervisor::new(Launch {
        java: java.java.clone(),
        classpath: java.worker.clone(),
        options,
        start_timeout: CONNECT_WAIT,
    }));
    let jars = java.jars_of(&profile.driver);
    bootstrap::restrict(&mut settings, driver, &profile.behavior);
    let session = start(&worker, driver, &settings, password.as_ref(), jars.clone())?;
    bootstrap::run(&worker, session, driver, &profile.behavior)?;
    if !profile.behavior.auto_commit {
        let off = Transaction::AutoCommit(false);
        transaction(&worker, session, off, CONNECT_WAIT)
            .map_err(|_| "The connection did not switch auto-commit off".to_owned())?;
    }
    Ok(Active {
        project: profile.project.clone(),
        id: profile.id.clone(),
        name: profile.name.clone(),
        behavior: profile.behavior.clone(),
        driver: driver.clone(),
        worker,
        session,
        generation,
        login: Login {
            settings,
            password,
            jars,
        },
        databases: Mutex::default(),
        _route: route,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConnectionEvent;

/// The open connections, one of a profile. The active one is that of the current editor tab.
#[derive(Default)]
pub struct Connections {
    open: Vec<Arc<Active>>,
    /// The generation of the active one.
    current: Option<u64>,
}

impl EventEmitter<ConnectionEvent> for Connections {}

impl Connections {
    pub fn active(&self) -> Option<Arc<Active>> {
        self.of(self.current?)
    }

    pub fn all(&self) -> &[Arc<Active>] {
        &self.open
    }

    /// The open connection with the generation.
    pub fn of(&self, generation: u64) -> Option<Arc<Active>> {
        self.open
            .iter()
            .find(|open| open.generation == generation)
            .cloned()
    }

    /// The open connection of the profile with the name, in the project if one is given.
    pub fn named(&self, project: Option<&str>, name: &str) -> Option<Arc<Active>> {
        self.open
            .iter()
            .find(|open| open.name == name && project.is_none_or(|p| p == open.project))
            .cloned()
    }

    /// Makes an open connection the active one.
    pub fn select(&mut self, generation: u64, cx: &mut Context<Self>) {
        if self.current != Some(generation) && self.of(generation).is_some() {
            self.current = Some(generation);
            cx.emit(ConnectionEvent);
            cx.notify();
        }
    }

    /// Adds a connection and makes it the active one, or closes the active one with `None`. An
    /// earlier connection of the same profile is closed.
    pub fn set(&mut self, active: Option<Active>, cx: &mut Context<Self>) {
        let current = self.current;
        let closed: Vec<_> = self
            .open
            .extract_if(.., |open| match &active {
                Some(new) => open.project == new.project && open.id == new.id,
                None => current == Some(open.generation),
            })
            .collect();
        self.current = active.as_ref().map(|active| active.generation);
        self.open.extend(active.map(Arc::new));
        for before in closed {
            cx.background_spawn(async move { before.worker.stop(Duration::from_secs(5)) })
                .detach();
        }
        cx.emit(ConnectionEvent);
        cx.notify();
    }
}

struct Shared(Entity<Connections>);

impl Global for Shared {}

/// The active connection, if there is one.
pub fn active(cx: &App) -> Option<Arc<Active>> {
    cx.try_global::<Shared>()?.0.read(cx).active()
}

/// The [`Connections`], if anything has asked for them yet.
pub fn existing(cx: &App) -> Option<Entity<Connections>> {
    Some(cx.try_global::<Shared>()?.0.clone())
}

/// The one [`Connections`] of the application.
pub fn global(cx: &mut App) -> Entity<Connections> {
    if let Some(shared) = cx.try_global::<Shared>() {
        return shared.0.clone();
    }
    let connections = cx.new(|_| Connections::default());
    cx.set_global(Shared(connections.clone()));
    connections
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profiles_are_read_from_the_workspace_state() {
        let state = serde_json::json!({"projects": {"General": {"profiles": {
            "p1": {"name": "local", "driver": "postgres-jdbc", "configuration": {
                "host": "localhost", "port": "5432", "database": "db",
                "properties": {"ssl": "true"}}},
        }}}});
        let found = profiles(&state);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].name, "local");
        assert_eq!(found[0].settings.port.as_deref(), Some("5432"));
        assert_eq!(
            found[0].settings.properties,
            [("ssl".into(), "true".into())]
        );
        assert!(profiles(&Value::Null).is_empty());
    }
}
