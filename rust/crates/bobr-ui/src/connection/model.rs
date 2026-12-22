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

use crate::connection::Profile as Target;
use bobr_providers::{DriverRegistry, Password};
use serde_json::{Map, Value, json};

/// The profile file in the data directory of the client. It never holds a password.
pub const FILE: &str = "connections.json";
/// The id of the driver that a new connection starts with.
pub const POSTGRESQL: &str = "postgres-jdbc";
const PASSWORD: &str = "password";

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
        for (key, value) in &profile.settings {
            let into = match key.as_str() {
                "host" | "port" | "database" | "server" | "user" | "url" => &mut configuration,
                _ => &mut properties,
            };
            into.insert(key.clone(), value.clone().into());
        }
        configuration.insert("properties".to_owned(), properties.into());
        if !state.is_object() {
            *state = json!({});
        }
        state["projects"][&profile.project]["profiles"][id] = json!({
            "name": profile.name,
            "provider": profile.provider,
            "driver": profile.driver,
            "folder": profile.folder,
            "configuration": configuration,
        });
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
            drivers: DriverRegistry::built_in(),
        })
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
            .map(|field| (field.id.to_owned(), field.default.to_owned()))
            .collect();
        let Some(id) = id else {
            return Ok(Draft {
                id: None,
                driver: POSTGRESQL.to_owned(),
                name: String::new(),
                project: project.to_owned(),
                values,
                save_password: true,
            });
        };
        let profile = self.profile(id).ok_or_else(|| unknown("connection"))?;
        for (key, value) in &mut values {
            *value = profile.settings.get(key).cloned().unwrap_or_default();
        }
        Ok(Draft {
            id: Some(id.to_owned()),
            driver: profile.driver.clone(),
            name: profile.name.clone(),
            project: profile.project.clone(),
            values,
            save_password: profile.saved_secrets().any(|name| name == PASSWORD),
        })
    }

    /// Stores the draft and returns its id and where a typed password went.
    pub fn save(&mut self, draft: &Draft) -> Result<(String, Option<Kept>), Error> {
        let (settings, password) = pg::settings(&draft.values)?;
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
        Ok((id, kept))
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
        let (settings, typed) = pg::settings(&draft.values)?;
        let saved = || draft.id.as_deref().and_then(|id| self.password(id));
        let target = Target {
            project: draft.project.clone(),
            id: draft.id.clone().unwrap_or_default(),
            name: draft.name.clone(),
            driver: draft.driver.clone(),
            settings,
        };
        Ok((target, typed.or_else(saved)))
    }

    /// The saved connections, for the lists which also show those of the workspace.
    pub fn targets(&self) -> Vec<Target> {
        let targets = self.profiles.iter().filter_map(|(id, profile)| {
            let draft = self.draft(Some(id), "").ok()?;
            let (settings, _) = pg::settings(&draft.values).ok()?;
            Some(Target {
                project: profile.project.clone(),
                id: id.to_owned(),
                name: profile.name.clone(),
                driver: profile.driver.clone(),
                settings,
            })
        });
        targets.collect()
    }

    fn password(&self, id: &str) -> Option<Password> {
        let secret = self.profiles.secret(id, PASSWORD, &self.vault)?;
        Some(Password(secret.expose().to_owned()))
    }

    fn store(&mut self, profiles: Profiles) -> Result<(), Error> {
        profiles.save(&self.path)?;
        self.profiles = profiles;
        Ok(())
    }
}
