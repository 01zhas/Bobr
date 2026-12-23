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

//! Taking over a DBeaver workspace: its connections and scripts, and, only when the user agrees,
//! its saved passwords, which go to the credential store of the system and nowhere else.

use std::path::{Path, PathBuf};

use bobr_core::credentials::{Kept, Secret, Vault};
use bobr_workspace::secrets::{Credential, project_credentials};
use bobr_workspace::{Imported, Store};
use serde_json::Value;

use super::network::{SOCKS, SSH};

#[derive(Debug, Default)]
pub struct Report {
    pub imported: Imported,
    /// Passwords saved in the credential store.
    pub passwords: usize,
    /// Passwords which the store refused: they are known until the client closes.
    pub session_only: usize,
}

/// Where DBeaver keeps its workspace on this system.
pub fn default_workspace() -> Option<PathBuf> {
    let var = |name: &str| std::env::var_os(name).map(PathBuf::from);
    let data = if cfg!(target_os = "macos") {
        var("HOME")?.join("Library")
    } else {
        var("XDG_DATA_HOME").or_else(|| Some(var("HOME")?.join(".local/share")))?
    };
    Some(data.join("DBeaverData/workspace6"))
}

/// The user of one credential and where it belongs: the connection or one of its handlers.
fn user_of(credential: &Credential) -> Option<(Option<&'static str>, &'static str)> {
    // a network profile names itself after the handler: `network/ssh_tunnel/profile/name`
    let node = credential.node.as_str();
    let node = node.split_once("/profile/").map_or(node, |(node, _)| node);
    match node {
        "#connection" => Some((None, "password")),
        "network/ssh_tunnel" => Some((Some(SSH), "ssh.password")),
        "network/socks_proxy" => Some((Some(SOCKS), "proxy.password")),
        _ => None,
    }
}

/// Imports the workspace. `vault` is given when the user agreed to take the passwords too. A
/// password which is already known here is kept.
pub fn run(store: &Store, workspace: &Path, vault: Option<&mut Vault>) -> Result<Report, String> {
    let mut report = Report {
        imported: store.import(workspace).map_err(|error| error.to_string())?,
        ..Report::default()
    };
    let Some(vault) = vault else {
        return Ok(report);
    };
    let state = store.state().map_err(|error| error.to_string())?;
    // project, connection, handler and user name; DBeaver keeps user names with the passwords
    let mut users: Vec<(String, String, Option<&str>, Secret)> = Vec::new();
    for project in state["projects"].as_object().into_iter().flatten() {
        let (project, content) = project;
        let credentials = match project_credentials(&workspace.join(project)) {
            Ok(credentials) => credentials,
            Err(error) => {
                report.imported.problems.push(error.to_string());
                continue;
            }
        };
        for credential in credentials {
            // the secrets of a network profile belong to every connection which uses it
            let shared = credential.owner.strip_prefix("profile:");
            let mut owners: Vec<&str> = match shared {
                Some(shared) => content["profiles"]
                    .as_object()
                    .into_iter()
                    .flatten()
                    .filter(|(_, p)| p["configuration"]["config-profile"] == shared)
                    .map(|(id, _)| id.as_str())
                    .collect(),
                None => content["profiles"]
                    .get(&credential.owner)
                    .map(|_| credential.owner.as_str())
                    .into_iter()
                    .collect(),
            };
            let Some((handler, name)) =
                user_of(&credential).filter(|_| shared.is_some() || !owners.is_empty())
            else {
                continue;
            };
            if let Some(user) = credential.values.get("user") {
                let owner = credential.owner.clone();
                users.push((project.clone(), owner, handler, user.clone()));
            }
            let password = credential.values.get("password");
            let Some(password) = password.filter(|p| !p.expose().is_empty()) else {
                continue;
            };
            // and to the profile, for connections which choose it later
            if shared.is_some()
                && vault.kept(&credential.owner, name).is_none()
                && let Some(password) = credential.values.get("password")
            {
                vault.keep(&credential.owner, name, password.clone());
            }
            for owner in owners.drain(..) {
                if vault.kept(owner, name).is_some() {
                    continue;
                }
                match vault.keep(owner, name, password.clone()) {
                    Kept::Saved => report.passwords += 1,
                    Kept::Session => report.session_only += 1,
                }
            }
        }
    }
    let edit = |projects: &mut Value| {
        for (project, connection, handler, user) in users {
            let project = &mut projects[&project];
            let configuration = match connection.strip_prefix("profile:") {
                Some(shared) => &mut project["network-profiles"][shared],
                None => &mut project["profiles"][&connection]["configuration"],
            };
            let place = match handler {
                None => Some(configuration),
                // only a handler which the connection has
                Some(id) => configuration["handlers"].get_mut(id),
            };
            if let Some(place) = place.and_then(Value::as_object_mut) {
                place
                    .entry("user")
                    .or_insert_with(|| user.expose().to_owned().into());
            }
        }
    };
    store
        .edit_projects(edit)
        .map_err(|error| error.to_string())?;
    Ok(report)
}
