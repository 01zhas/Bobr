/*
 * DBeaver - Universal Database Manager
 * Copyright (C) 2010-2026 DBeaver Corp and others
 *
 * Licensed under the Apache License, Version 2.0 (the "License");
 * you may not use this file except in compliance with the License.
 * You may obtain a copy of the License at
 *
 *     http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing, software
 * distributed under the License is distributed on an "AS IS" BASIS,
 * WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
 * See the License for the specific language governing permissions and
 * limitations under the License.
 */

//! Saved connections and what the wizard edits, without a window.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use bobr_core::Error;
use bobr_core::credentials::{Kept, Secret, SecretStore, Vault};
use bobr_core::profiles::{Profile, Profiles, Scope};
use bobr_providers::pg;
use bobr_workspace::behavior::{Behavior, behavior, connection_types};

use crate::connection::Profile as Target;
use crate::connection::network::{Network, SOCKS, SSH};
use bobr_providers::{Driver, DriverRegistry, Password, recognize};
use bobr_workspace::Store;
use bobr_workspace::filters::{self, ObjectFilter};
use serde_json::{Map, Value, json};

/// The profile file in the data directory of the client. It never holds a password.
pub const FILE: &str = "connections.json";
/// The id of the driver that a new connection starts with.
pub const POSTGRESQL: &str = "postgres-jdbc";
const PASSWORD: &str = "password";
/// The values of the SSH and proxy tabs after their `ssh.` or `proxy.` prefix, with the default
/// of a new connection. `enabled` is `true` or empty.
const NETWORK: &[(&str, &str)] = &[
    ("ssh.enabled", ""),
    ("ssh.host", ""),
    ("ssh.port", "22"),
    ("ssh.user", ""),
    ("ssh.authType", "PASSWORD"),
    ("ssh.keyPath", ""),
    ("proxy.enabled", ""),
    ("proxy.socks-host", ""),
    ("proxy.socks-port", "1080"),
    ("proxy.user", ""),
];
/// Secrets of the network handlers, which the credential store keeps under these names.
pub const NETWORK_SECRETS: [&str; 2] = ["ssh.password", "proxy.password"];
/// The values of the connection tab after their `behavior.` prefix. All are empty for a new
/// connection, which then behaves as its type says.
/// The flags of the simple view in `data-sources.json`.
pub const SIMPLE_VIEW: [&str; 3] = [
    "navigator-show-only-entities",
    "navigator-hide-folders",
    "navigator-hide-virtual",
];
pub const BEHAVIOR: [&str; 15] = [
    "behavior.type",
    "behavior.read-only",
    "behavior.autocommit",
    "behavior.defaultSchema",
    "behavior.query",
    "behavior.ignoreErrors",
    "behavior.keepAlive",
    "behavior.closeIdle",
    "behavior.command.BEFORE_CONNECT",
    "behavior.command.AFTER_CONNECT",
    "behavior.command.BEFORE_DISCONNECT",
    "behavior.command.AFTER_DISCONNECT",
    "behavior.commandWait",
    "behavior.showSystem",
    "behavior.simpleView",
];
/// Driver properties of the user, one `name=value` a line.
pub const PROPERTIES: &str = "properties";
/// The prefix of a driver property in the profile file.
const PROPERTY: &str = "property.";

/// The values of one prefix as a handler of a connection configuration, like DBeaver stores it.
fn handlers(values: &BTreeMap<String, String>) -> Value {
    let mut handlers = Map::new();
    for (prefix, id) in [("ssh.", SSH), ("proxy.", SOCKS)] {
        let mut handler = Map::new();
        let mut properties = Map::new();
        for (key, value) in values {
            let Some(key) = key.strip_prefix(prefix) else {
                continue;
            };
            match key {
                "enabled" => handler.insert("enabled".into(), (value == "true").into()),
                "user" => handler.insert("user".into(), value.clone().into()),
                PASSWORD => None,
                _ if value.is_empty() => None,
                _ => properties.insert(key.to_owned(), value.clone().into()),
            };
        }
        handler.insert("properties".into(), properties.into());
        handlers.insert(id.into(), handler.into());
    }
    handlers.into()
}

/// A name or value of the query of an address, with `%XX` and `+` as the driver reads them.
fn decoded(text: &str) -> String {
    let mut bytes = Vec::with_capacity(text.len());
    let mut rest = text.as_bytes();
    while let Some((&byte, after)) = rest.split_first() {
        rest = after;
        let hex = after.get(..2).filter(|_| byte == b'%');
        let code = hex.and_then(|hex| std::str::from_utf8(hex).ok());
        match code.and_then(|code| u8::from_str_radix(code, 16).ok()) {
            Some(code) => {
                bytes.push(code);
                rest = &after[2..];
            }
            None => bytes.push(if byte == b'+' { b' ' } else { byte }),
        }
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

/// The names and values of the driver properties which the user typed.
fn properties(text: &str) -> Result<Vec<(String, String)>, Error> {
    let lines = text.lines().map(str::trim).filter(|line| !line.is_empty());
    lines
        .map(|line| match line.split_once('=') {
            Some((name, value)) if !name.trim().is_empty() => {
                Ok((name.trim().to_owned(), value.trim().to_owned()))
            }
            // the line may hold a secret, so it is not quoted
            _ => Err(Error::new(
                bobr_core::ErrorCode::InvalidArgument,
                "A driver property is written as name=value",
            )),
        })
        .collect()
}

/// The behaviour values as a profile of a `data-sources.json` holds them.
fn configured(values: &BTreeMap<String, String>) -> (bool, Map<String, Value>) {
    let given = |key: &str| values.get(key).filter(|value| !value.is_empty());
    let mut configuration = Map::new();
    let mut bootstrap = Map::new();
    for key in ["type", "keepAlive", "closeIdle"] {
        if let Some(value) = given(&format!("behavior.{key}")) {
            configuration.insert(key.to_owned(), value.clone().into());
        }
    }
    for key in ["autocommit", "defaultSchema", "ignoreErrors"] {
        if let Some(value) = given(&format!("behavior.{key}")) {
            bootstrap.insert(key.to_owned(), value.clone().into());
        }
    }
    if let Some(queries) = given("behavior.query") {
        let lines = queries.lines().filter(|line| !line.trim().is_empty());
        bootstrap.insert("query".to_owned(), lines.collect::<Vec<_>>().into());
    }
    configuration.insert("bootstrap".to_owned(), bootstrap.into());
    let wait = given("behavior.commandWait").is_some_and(|v| v == "true");
    let mut events = Map::new();
    for key in BEHAVIOR {
        let Some(event) = key.strip_prefix("behavior.command.") else {
            continue;
        };
        if let Some(command) = given(key) {
            // what a command started while connecting lives as long as the connection
            events.insert(
                event.to_owned(),
                json!({"enabled": true, "command": command, "wait-process": wait,
                    "wait-process-timeout": -1,
                    "terminate-at-disconnect": event.ends_with("_CONNECT")}),
            );
        }
    }
    configuration.insert("events".to_owned(), events.into());
    let read_only = given("behavior.read-only").is_some_and(|v| v == "true");
    (read_only, configuration)
}

/// How a connection of the wizard behaves. It has the system types only.
fn behaves(values: &BTreeMap<String, String>) -> Behavior {
    let (read_only, configuration) = configured(values);
    behavior(
        &json!({"read-only": read_only, "configuration": configuration}),
        &connection_types(&Value::Null),
    )
}

/// The form of PostgreSQL does not know the other values.
fn form_values(values: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    let form = pg::form();
    values
        .iter()
        .filter(|(key, _)| form.iter().any(|field| field.id == key.as_str()))
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect()
}

/// What the wizard shows. It is a copy: nothing is stored before [`Saved::save`].
/// It has no `Debug`, so that a typed password is not printed.
#[derive(Clone)]
pub struct Draft {
    /// `None` for a new connection.
    pub id: Option<String>,
    pub driver: String,
    pub name: String,
    pub project: String,
    /// By the field ids of the form. An empty password keeps the saved one.
    pub values: BTreeMap<String, String>,
    pub save_password: bool,
    /// The administrator forbids saving any password.
    pub restricted: bool,
}

/// The setting which names the shared network profile of a connection.
pub const NETWORK_PROFILE: &str = "network.profile";

/// The setting which holds the object filters, as the JSON of `data-sources.json`.
const FILTERS: &str = "filters";

/// The shared network profiles of a project of the workspace, by name.
pub fn network_profiles(root: &Path, project: &str) -> BTreeMap<String, Value> {
    let state = Store::open(root.join("workspace")).and_then(|store| store.state());
    let profiles = state.ok().and_then(|state| {
        let profiles = state["projects"][project]["network-profiles"].as_object()?;
        Some(profiles.clone().into_iter().collect::<BTreeMap<_, _>>())
    });
    let mut profiles = profiles.unwrap_or_default();
    profiles.retain(|_, profile| profile["handlers"].is_object());
    profiles
}

/// Adds the saved connections to the state of the workspace, as profiles of their projects, so
/// that the trees and lists show them. A file which cannot be read is reported by the wizard.
pub fn merge(root: &Path, state: &mut Value) {
    let Ok(profiles) = Profiles::load(&root.join(FILE)) else {
        return;
    };
    for (id, profile) in profiles.iter() {
        let mut configuration = Map::new();
        let mut properties = Map::new();
        let mut network = BTreeMap::new();
        let (read_only, behaviour) = configured(&profile.settings);
        configuration.extend(behaviour);
        let mut filters = Value::Null;
        for (key, value) in &profile.settings {
            if key == FILTERS {
                filters = serde_json::from_str(value).unwrap_or_default();
                continue;
            }
            if key.starts_with("behavior.") {
                continue;
            }
            if key == NETWORK_PROFILE {
                configuration.insert("config-profile".to_owned(), value.clone().into());
                continue;
            }
            if key.starts_with("ssh.") || key.starts_with("proxy.") {
                network.insert(key.clone(), value.clone());
                continue;
            }
            let into = match key.as_str() {
                "host" | "port" | "database" | "server" | "user" | "url" => &mut configuration,
                _ => &mut properties,
            };
            let key = key.strip_prefix(PROPERTY).unwrap_or(key);
            into.insert(key.to_owned(), value.clone().into());
        }
        configuration.insert("properties".to_owned(), properties.into());
        configuration.insert("handlers".to_owned(), handlers(&network));
        if !state.is_object() {
            *state = json!({});
        }
        state["projects"][&profile.project]["profiles"][id] = json!({
            "name": profile.name,
            "provider": profile.provider,
            "driver": profile.driver,
            "folder": profile.folder,
            "read-only": read_only,
            "configuration": configuration,
        });
        // the navigator settings lie beside the configuration in `data-sources.json`
        let on = |key: &str| profile.settings.get(key).is_some_and(|v| v == "true");
        for (key, names) in [
            ("behavior.showSystem", &["show-system-objects"][..]),
            ("behavior.simpleView", &SIMPLE_VIEW[..]),
        ] {
            for name in names.iter().filter(|_| on(key)) {
                state["projects"][&profile.project]["profiles"][id][*name] = true.into();
            }
        }
        if !filters.is_null() {
            state["projects"][&profile.project]["profiles"][id]["filters"] = filters;
        }
    }
}

/// The connections which the wizard saved.
pub struct Saved {
    path: PathBuf,
    profiles: Profiles,
    vault: Vault,
    drivers: DriverRegistry,
}

fn unknown(what: &str) -> Error {
    Error::new(
        bobr_core::ErrorCode::InvalidArgument,
        format!("No such {what}"),
    )
}

impl Saved {
    /// A file which cannot be read is an error, not an empty list which the next save replaces.
    pub fn open(root: &Path, store: Box<dyn SecretStore>) -> Result<Self, Error> {
        let path = root.join(FILE);
        Ok(Self {
            profiles: Profiles::load(&path)?,
            path,
            vault: Vault::new(store),
            drivers: DriverRegistry::with_user(
                &crate::connection::Java::from_environment(root).drivers,
            ),
        })
    }

    /// Reads the user's own drivers again, after the driver manager changed them.
    pub fn read_drivers(&mut self, directory: &Path) {
        self.drivers = DriverRegistry::with_user(directory);
    }

    pub fn drivers(&self) -> &DriverRegistry {
        &self.drivers
    }

    /// Ids and profiles of the saved connections.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &Profile)> {
        self.profiles.iter()
    }

    pub fn profile(&self, id: &str) -> Option<&Profile> {
        self.profiles.profile(id)
    }

    /// The draft of a saved connection, or of a new one of `driver` in `project`.
    pub fn draft(&self, id: Option<&str>, project: &str) -> Result<Draft, Error> {
        let mut values: BTreeMap<String, String> = pg::form()
            .iter()
            .map(|field| (field.id, field.default))
            .chain(NETWORK.iter().copied())
            .chain(NETWORK_SECRETS.map(|name| (name, "")))
            .chain([(PROPERTIES, ""), (NETWORK_PROFILE, "")])
            .chain(BEHAVIOR.map(|name| (name, "")))
            .map(|(id, default)| (id.to_owned(), default.to_owned()))
            .collect();
        let Some(id) = id else {
            return Ok(Draft {
                id: None,
                driver: POSTGRESQL.to_owned(),
                name: String::new(),
                project: project.to_owned(),
                values,
                save_password: true,
                restricted: false,
            });
        };
        let profile = self.profile(id).ok_or_else(|| unknown("connection"))?;
        for (key, value) in &mut values {
            if let Some(saved) = profile.settings.get(key) {
                *value = saved.clone();
            } else if !NETWORK.iter().any(|(id, _)| id == key) {
                *value = String::new();
            }
        }
        let typed = profile
            .settings
            .iter()
            .filter_map(|(key, value)| Some(format!("{}={value}", key.strip_prefix(PROPERTY)?)));
        values.insert(PROPERTIES.to_owned(), typed.collect::<Vec<_>>().join("\n"));
        Ok(Draft {
            id: Some(id.to_owned()),
            driver: profile.driver.clone(),
            name: profile.name.clone(),
            project: profile.project.clone(),
            values,
            save_password: profile.saved_secrets().any(|name| name == PASSWORD),
            restricted: false,
        })
    }

    /// The drivers whose address template fits `url` (`NewConnectionFromUrlDialog`).
    pub fn drivers_for(&self, url: &str) -> Vec<&Driver> {
        let address = url.trim().split('?').next().unwrap_or_default();
        let fits = |driver: &&Driver| recognize(&driver.url_template, address).is_some();
        self.drivers.iter().filter(fits).collect()
    }

    /// The draft of a new connection of `driver` with what a JDBC address says. A password in
    /// it is left in the draft only, which no file holds.
    pub fn draft_from_url(&self, driver: &str, project: &str, url: &str) -> Result<Draft, Error> {
        let driver = self.drivers.get(driver).ok_or_else(|| unknown("driver"))?;
        let url = url.trim();
        let (address, query) = url.split_once('?').unwrap_or((url, ""));
        let mut parts =
            recognize(&driver.url_template, address).ok_or_else(|| unknown("address"))?;
        let mut draft = self.draft(None, project)?;
        draft.driver = driver.id.clone();
        let port = parts.remove("port").or_else(|| driver.default_port.clone());
        draft.values.insert("port".into(), port.unwrap_or_default());
        for key in ["host", "database"] {
            let value = parts.remove(key).unwrap_or_default();
            draft.values.insert(key.into(), value);
        }
        if let Some(user) = &driver.default_user {
            draft.values.insert("user".into(), user.clone());
        }
        let mut typed = Vec::new();
        for pair in query.split('&').filter(|pair| !pair.is_empty()) {
            let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
            let (name, value) = (decoded(name), decoded(value));
            if ["user", PASSWORD, "sslmode"].contains(&name.as_str()) {
                draft.values.insert(name, value);
            } else if !name.to_ascii_lowercase().contains(PASSWORD) {
                // any other secret, such as `sslpassword`, must not reach the profile file
                typed.push(format!("{name}={value}"));
            }
        }
        draft.values.insert(PROPERTIES.to_owned(), typed.join("\n"));
        Ok(draft)
    }

    /// Stores the draft and returns its id and where a typed password went.
    pub fn save(&mut self, draft: &Draft) -> Result<(String, Option<Kept>), Error> {
        let (settings, password) = pg::settings(&form_values(&draft.values))?;
        let typed = properties(draft.values.get(PROPERTIES).map_or("", String::as_str))?;
        let driver = self
            .drivers
            .get(&draft.driver)
            .ok_or_else(|| unknown("driver"))?;
        let name = match draft.name.trim() {
            "" => format!(
                "{} - {}",
                settings.database.as_deref().unwrap_or(&driver.label),
                settings.host.as_deref().unwrap_or_default()
            ),
            name => name.to_owned(),
        };
        let mut profiles = self.profiles.clone();
        let id = match &draft.id {
            Some(id) => {
                let folder = profiles
                    .profile(id)
                    .ok_or_else(|| unknown("connection"))?
                    .folder
                    .clone();
                profiles.move_to(id, &name, &draft.project, folder.as_deref())?;
                id.clone()
            }
            None => profiles.add(Profile::new(
                &name,
                &driver.provider,
                &driver.id,
                &draft.project,
            ))?,
        };
        for field in pg::form() {
            if field.id == PASSWORD {
                continue;
            }
            match draft.values.get(field.id).filter(|v| !v.is_empty()) {
                Some(value) => profiles.set(Scope::Connection(&id), field.id, value)?,
                None => profiles.reset(Scope::Connection(&id), field.id),
            }
        }
        let network = NETWORK.iter().map(|(key, _)| *key).chain([NETWORK_PROFILE]);
        for key in network.chain(BEHAVIOR) {
            match draft.values.get(key).filter(|v| !v.is_empty()) {
                Some(value) => profiles.set(Scope::Connection(&id), key, value)?,
                None => profiles.reset(Scope::Connection(&id), key),
            }
        }
        let old = profiles.profile(&id).ok_or_else(|| unknown("connection"))?;
        let old = old.settings.keys().filter(|key| key.starts_with(PROPERTY));
        for key in old.cloned().collect::<Vec<_>>() {
            profiles.reset(Scope::Connection(&id), &key);
        }
        for (name, value) in typed {
            profiles.set(Scope::Connection(&id), &format!("{PROPERTY}{name}"), &value)?;
        }
        let mut network_kept = None;
        // a new connection of a network profile gets the passwords imported with the profile
        let shared = draft.values.get(NETWORK_PROFILE).filter(|v| !v.is_empty());
        for name in NETWORK_SECRETS {
            let owner = shared.map(|profile| format!("profile:{profile}"));
            if self.profiles.secret(&id, name, &self.vault).is_none()
                && let Some(secret) = owner.and_then(|owner| self.vault.kept(&owner, name))
            {
                profiles.set_secret(&id, name, secret, !draft.restricted, &mut self.vault)?;
            }
        }
        for name in NETWORK_SECRETS {
            if let Some(typed) = draft.values.get(name).filter(|v| !v.is_empty()) {
                let secret = Secret::new(typed.clone());
                let save = !draft.restricted;
                let kept = profiles.set_secret(&id, name, secret, save, &mut self.vault)?;
                if save && kept == Kept::Session {
                    network_kept = Some(kept);
                }
            }
        }
        // Switching "save password" off moves a saved one into this session
        let password = password.map(|p| Secret::new(p.0)).or_else(|| {
            let saved = self.profiles.secret(&id, PASSWORD, &self.vault)?;
            (!draft.save_password).then_some(saved)
        });
        let kept = match password {
            Some(secret) => Some(profiles.set_secret(
                &id,
                PASSWORD,
                secret,
                draft.save_password,
                &mut self.vault,
            )?),
            None => None,
        };
        self.store(profiles)?;
        Ok((id, network_kept.or(kept)))
    }

    /// Switches the simple view of a connection on or off.
    pub fn set_simple_view(&mut self, id: &str, simple: bool) -> Result<(), Error> {
        let mut profiles = self.profiles.clone();
        match simple {
            true => profiles.set(Scope::Connection(id), "behavior.simpleView", "true")?,
            false => profiles.reset(Scope::Connection(id), "behavior.simpleView"),
        }
        self.store(profiles)
    }

    /// A copy of a connection, with its saved passwords, in `folder` of the same project.
    pub fn duplicate(&mut self, id: &str, name: &str, folder: &str) -> Result<(), Error> {
        let mut profiles = self.profiles.clone();
        let copy = profiles.duplicate(id, name, &mut self.vault)?;
        let project = profiles
            .profile(&copy)
            .map(|profile| profile.project.clone())
            .ok_or_else(|| unknown("connection"))?;
        let folder = Some(folder).filter(|folder| !folder.is_empty());
        profiles.move_to(&copy, name, &project, folder)?;
        self.store(profiles)
    }

    /// Puts one connection into a folder of its project; `folder` is empty for the top.
    pub fn move_connection(&mut self, id: &str, folder: &str) -> Result<(), Error> {
        let mut profiles = self.profiles.clone();
        let profile = profiles.profile(id).ok_or_else(|| unknown("connection"))?;
        let (name, project) = (profile.name.clone(), profile.project.clone());
        let folder = Some(folder).filter(|folder| !folder.is_empty());
        profiles.move_to(id, &name, &project, folder)?;
        self.store(profiles)
    }

    /// Puts the connections of a folder of `project`, and of its subfolders, under `to`.
    pub fn move_folder(
        &mut self,
        project: &str,
        from: &str,
        to: Option<&str>,
    ) -> Result<(), Error> {
        let mut profiles = self.profiles.clone();
        let inside: Vec<_> = profiles
            .iter()
            .filter(|(_, p)| p.project == project)
            .filter_map(|(id, p)| {
                let rest = p.folder.as_deref()?.strip_prefix(from)?;
                (rest.is_empty() || rest.starts_with('/'))
                    .then(|| (id.to_owned(), p.name.clone(), rest.to_owned()))
            })
            .collect();
        for (id, name, rest) in inside {
            // only a removal has no target, and it flattens the subfolders
            let folder = to.map(|to| format!("{to}{rest}"));
            profiles.move_to(&id, &name, project, folder.as_deref())?;
        }
        self.store(profiles)
    }

    /// Writes one object filter of a connection, see [`bobr_workspace::filters::set`].
    pub fn set_filter(
        &mut self,
        id: &str,
        class: &str,
        parent: Option<&str>,
        filter: Option<&ObjectFilter>,
    ) -> Result<(), Error> {
        let mut profiles = self.profiles.clone();
        let stored = profiles.profile(id).ok_or_else(|| unknown("connection"))?;
        let mut kept = stored
            .settings
            .get(FILTERS)
            .and_then(|text| serde_json::from_str(text).ok())
            .map_or_else(|| json!({}), |all: Value| json!({ "filters": all }));
        filters::set(&mut kept, class, parent, filter);
        let text = kept["filters"].to_string();
        profiles.set(Scope::Connection(id), FILTERS, &text)?;
        self.store(profiles)
    }

    /// Removes a connection. `false` when the credential store kept its password.
    pub fn remove(&mut self, id: &str) -> Result<bool, Error> {
        let mut profiles = self.profiles.clone();
        let clean = profiles.remove(id, &mut self.vault)?;
        self.store(profiles)?;
        Ok(clean)
    }

    /// The profile of the draft as [`crate::connection::open`] takes it, stored or not, and
    /// the typed or the saved password.
    pub fn target(&self, draft: &Draft) -> Result<(Target, Option<Password>), Error> {
        let (mut settings, typed) = pg::settings(&form_values(&draft.values))?;
        let extra = draft.values.get(PROPERTIES).map_or("", String::as_str);
        settings.properties.extend(properties(extra)?);
        let mut network = Network::read(&json!({ "handlers": handlers(&draft.values) }));
        let typed_or_saved = |name: &str| match draft.values.get(name).filter(|v| !v.is_empty()) {
            Some(value) => Some(Secret::new(value.clone())),
            None => draft
                .id
                .as_deref()
                .and_then(|id| self.profiles.secret(id, name, &self.vault)),
        };
        for (hop, name) in [&mut network.ssh, &mut network.proxy]
            .into_iter()
            .zip(NETWORK_SECRETS)
        {
            if let Some(hop) = hop {
                hop.password = typed_or_saved(name);
            }
        }
        let saved = || draft.id.as_deref().and_then(|id| self.password(id));
        let target = Target {
            project: draft.project.clone(),
            id: draft.id.clone().unwrap_or_default(),
            name: draft.name.clone(),
            driver: draft.driver.clone(),
            settings,
            network,
            behavior: behaves(&draft.values),
        };
        Ok((target, typed.or_else(saved)))
    }

    /// The password of a shared network profile, as it was imported with the profile.
    pub fn shared_secret(&self, profile: &str, name: &str) -> Option<Secret> {
        self.vault.kept(&format!("profile:{profile}"), name)
    }

    /// Puts the saved passwords of the tunnel and the proxy into a profile of the state of the
    /// workspace.
    pub fn unlock(&self, profile: &mut Target) {
        let network = &mut profile.network;
        for (hop, name) in [&mut network.ssh, &mut network.proxy]
            .into_iter()
            .zip(NETWORK_SECRETS)
        {
            if let Some(hop) = hop {
                hop.password = self.secret(&profile.id, name);
            }
        }
    }

    /// The saved connections, for the lists which also show those of the workspace.
    pub fn targets(&self) -> Vec<Target> {
        let targets = self.profiles.iter().filter_map(|(id, profile)| {
            let draft = self.draft(Some(id), "").ok()?;
            let (settings, _) = pg::settings(&form_values(&draft.values)).ok()?;
            Some(Target {
                project: profile.project.clone(),
                id: id.to_owned(),
                name: profile.name.clone(),
                driver: profile.driver.clone(),
                settings,
                network: Network::read(&json!({ "handlers": handlers(&draft.values) })),
                behavior: behaves(&draft.values),
            })
        });
        targets.collect()
    }

    /// The store of the passwords, for an import.
    pub fn vault_mut(&mut self) -> &mut Vault {
        &mut self.vault
    }

    /// A secret of a saved connection, or of an imported one, which has no profile here.
    fn secret(&self, id: &str, name: &str) -> Option<Secret> {
        match self.profiles.profile(id) {
            Some(_) => self.profiles.secret(id, name, &self.vault),
            None => self.vault.kept(id, name),
        }
    }

    /// The saved password of a connection of the workspace.
    pub fn password(&self, id: &str) -> Option<Password> {
        let secret = self.secret(id, PASSWORD)?;
        Some(Password(secret.expose().to_owned()))
    }

    fn store(&mut self, profiles: Profiles) -> Result<(), Error> {
        profiles.save(&self.path)?;
        self.profiles = profiles;
        Ok(())
    }
}
