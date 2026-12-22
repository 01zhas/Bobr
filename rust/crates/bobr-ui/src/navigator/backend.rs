//! How the navigator reaches a database. The real backend connects through [`crate::connection`]
//! and asks the providers; tests give their own.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::Duration;

use bobr_catalog::{Answer, ConnectionId, Key};
use bobr_core::{Error, ErrorCode};
use bobr_providers::{Password, Settings, generic, pg};

use super::model::Profile;
use crate::connection::{self, Active, Java};

const TIMEOUT: Duration = Duration::from_secs(60);

/// Called once, from any thread.
pub type Reply<T> = Box<dyn FnOnce(T) + Send>;

/// What the login dialog gave. It is not stored.
pub struct Login {
    pub user: String,
    pub password: Password,
}

/// The calls return at once and answer later.
pub trait Backend: Send + Sync {
    fn connect(
        &self,
        connection: ConnectionId,
        profile: Profile,
        login: Login,
        reply: Reply<Result<(), String>>,
    );
    fn load(&self, provider: String, key: Key, reply: Reply<Answer>);
    fn disconnect(&self, connection: ConnectionId);
}

/// Connections of their own JDBC workers, opened as [`connection::open`] does it.
pub struct WorkerBackend(Arc<Inner>);

struct Inner {
    java: Java,
    /// The lock of a connection is held while it is asked, so it has one request at a time.
    sessions: Mutex<HashMap<ConnectionId, Arc<Mutex<Active>>>>,
}

impl WorkerBackend {
    pub fn new(java: Java) -> Self {
        Self(Arc::new(Inner {
            java,
            sessions: Mutex::default(),
        }))
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The profile of the tree as the connection module takes it.
fn connection_profile(profile: Profile, user: String) -> connection::Profile {
    let configuration = &profile.configuration;
    let text = |key: &str| {
        configuration[key]
            .as_str()
            .filter(|v| !v.is_empty())
            .map(str::to_owned)
    };
    let settings = Settings {
        host: text("host"),
        port: text("port"),
        database: text("database"),
        server: text("server"),
        user: Some(user).filter(|user| !user.is_empty()),
        url: text("url"),
        properties: configuration["properties"]
            .as_object()
            .into_iter()
            .flatten()
            .filter_map(|(name, value)| Some((name.clone(), value.as_str()?.to_owned())))
            .collect(),
    };
    connection::Profile {
        project: profile.project,
        id: profile.id,
        name: profile.name,
        driver: profile.driver,
        settings,
    }
}

impl Backend for WorkerBackend {
    fn connect(
        &self,
        connection: ConnectionId,
        profile: Profile,
        login: Login,
        reply: Reply<Result<(), String>>,
    ) {
        let inner = self.0.clone();
        thread::spawn(move || {
            let profile = connection_profile(profile, login.user);
            let password = Some(login.password).filter(|password| !password.0.is_empty());
            let opened = connection::open(&inner.java, &profile, password, connection.0);
            reply(opened.map(|active| {
                lock(&inner.sessions).insert(connection, Arc::new(Mutex::new(active)));
            }))
        });
    }

    fn load(&self, provider: String, key: Key, reply: Reply<Answer>) {
        let active = lock(&self.0.sessions).get(&key.connection).cloned();
        thread::spawn(move || {
            let answer = match active {
                Some(active) => {
                    let active = lock(&active);
                    if provider == pg::ID {
                        pg::load(&active.worker, active.session, &key, TIMEOUT)
                    } else {
                        generic::load(&active.worker, active.session, &key, TIMEOUT)
                    }
                }
                None => Answer::Failed(Error::new(ErrorCode::Database, "Not connected")),
            };
            reply(answer);
        });
    }

    fn disconnect(&self, connection: ConnectionId) {
        if let Some(active) = lock(&self.0.sessions).remove(&connection) {
            thread::spawn(move || lock(&active).worker.stop(Duration::from_secs(5)));
        }
    }
}
