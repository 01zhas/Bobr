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

//! The way to the database: an SSH tunnel or a SOCKS proxy, as the handlers of a DBeaver
//! connection describe them.

use std::collections::BTreeMap;
use std::path::PathBuf;

use bobr_core::credentials::Secret;
use bobr_network::settings::Handler;
use bobr_network::socks::Forward;
use bobr_network::ssh::{Cancel, Failure, Proxy, Sessions, Tunnel, trust};
use serde_json::Value;

pub const SSH: &str = "ssh_tunnel";
pub const SOCKS: &str = "socks_proxy";

/// One network handler of a connection. The password is set by who has the credential store.
#[derive(Debug, Clone, Default)]
pub struct Hop {
    pub user: String,
    /// The names of DBeaver: `host`, `port`, `authType`, `keyPath`, `socks-host`...
    pub properties: BTreeMap<String, String>,
    pub password: Option<Secret>,
}

impl Hop {
    /// The handler `id` of a connection configuration, if it is switched on.
    fn read(configuration: &Value, id: &str) -> Option<Self> {
        let handler = &configuration["handlers"][id];
        let on = handler["enabled"].as_bool().unwrap_or(false);
        on.then(|| Self {
            user: handler["user"].as_str().unwrap_or_default().to_owned(),
            properties: handler["properties"]
                .as_object()
                .into_iter()
                .flatten()
                .filter_map(|(key, value)| {
                    let value = match value {
                        Value::String(text) => text.clone(),
                        Value::Number(_) | Value::Bool(_) => value.to_string(),
                        _ => return None,
                    };
                    Some((key.clone(), value))
                })
                .collect(),
            password: None,
        })
    }
}

#[derive(Debug, Clone, Default)]
pub struct Network {
    pub ssh: Option<Hop>,
    pub proxy: Option<Hop>,
    /// Where `known_hosts` is; `~/.ssh` when not given.
    pub ssh_dir: Option<PathBuf>,
}

/// What stays open while the connection does.
pub enum Route {
    Ssh(Tunnel),
    Socks(Forward),
}

impl Route {
    /// The host and the port which the driver is given instead of those of the database.
    pub fn address(&self) -> (String, String) {
        let local = match self {
            Self::Ssh(tunnel) => tunnel.local_address(),
            Self::Socks(forward) => forward.local_address(),
        };
        (local.ip().to_string(), local.port().to_string())
    }
}

/// A server whose key is not known yet. The user decides whether to [`Offer::accept`] it.
#[derive(Debug, Clone)]
pub struct Offer {
    pub server: String,
    pub fingerprint: String,
    host: String,
    port: u16,
    key: Box<bobr_network::ssh::PublicKey>,
    file: PathBuf,
}

impl Offer {
    pub fn accept(&self) -> Result<(), String> {
        trust(&self.file, &self.host, self.port, &self.key).map_err(|error| error.to_string())
    }
}

/// Why there is no connection. The message is for the user.
#[derive(Debug, Clone)]
pub struct Refusal {
    pub message: String,
    pub host_key: Option<Box<Offer>>,
}

impl<T: Into<String>> From<T> for Refusal {
    fn from(message: T) -> Self {
        Self {
            message: message.into(),
            host_key: None,
        }
    }
}

fn home() -> PathBuf {
    std::env::var_os("HOME").map_or_else(PathBuf::new, PathBuf::from)
}

impl Network {
    pub fn read(configuration: &Value) -> Self {
        Self {
            ssh: Hop::read(configuration, SSH),
            proxy: Hop::read(configuration, SOCKS),
            ssh_dir: None,
        }
    }

    fn socks(&self) -> Result<Option<Proxy>, Refusal> {
        let Some(hop) = &self.proxy else {
            return Ok(None);
        };
        let text = |key: &str| hop.properties.get(key).map_or("", String::as_str).trim();
        let host = text("socks-host");
        let port = text("socks-port").parse().unwrap_or(1080);
        if host.is_empty() {
            return Err("The SOCKS proxy has no host".into());
        }
        let password = hop.password.clone().unwrap_or_else(|| Secret::new(""));
        Ok(Some(Proxy {
            host: host.to_owned(),
            port,
            user: (!hop.user.is_empty()).then(|| (hop.user.clone(), password)),
        }))
    }

    /// Opens the way to `host:port`; `None` when the database is reached directly.
    pub fn open(&self, host: &str, port: &str) -> Result<Option<Route>, Refusal> {
        let proxy = self.socks()?;
        if self.ssh.is_none() && proxy.is_none() {
            return Ok(None);
        }
        let port: u16 = port
            .parse()
            .map_err(|_| "A tunnel needs the host and the port of the database")?;
        if host.is_empty() {
            return Err("A tunnel needs the host and the port of the database".into());
        }
        let Some(ssh) = &self.ssh else {
            let proxy = proxy.expect("checked above");
            let forward = Forward::open(proxy, host.to_owned(), port);
            return Ok(Some(Route::Socks(
                forward.map_err(|error| error.to_string())?,
            )));
        };
        let ssh_dir = self.ssh_dir.clone().unwrap_or_else(|| home().join(".ssh"));
        let os_user = std::env::var("USER").unwrap_or_default();
        let mut properties = ssh.properties.clone();
        // `~` as the field suggests it
        if let Some(path) = properties.get_mut("keyPath")
            && let Some(rest) = path.strip_prefix("~/")
        {
            *path = home().join(rest).to_string_lossy().into_owned();
        }
        let mut plan = Handler {
            properties: &properties,
            // shortcut: jump servers of an imported connection with their own password are
            // not asked for it, only a key or the agent works for them
            secret: &|_| None,
            user: &ssh.user,
            password: ssh.password.clone(),
            database_host: host,
            database_port: port,
            os_user: &os_user,
            ssh_dir: &ssh_dir,
            // `net.tunnel.port.min` and `max` of DBeaver
            local_ports: (10000, u16::MAX),
        }
        .plan()
        .map_err(|error| error.to_string())?;
        plan.config.proxy = proxy;
        match plan.open(&Sessions::default(), None, &Cancel::default()) {
            Ok(tunnel) => Ok(Some(Route::Ssh(tunnel))),
            Err(error) => {
                let mut refusal = Refusal::from(error.to_string());
                if let Failure::UnknownHostKey {
                    host,
                    port,
                    fingerprint,
                    key,
                } = error
                {
                    refusal.host_key = plan.config.known_hosts.first().map(|file| {
                        Box::new(Offer {
                            server: format!("{host}:{port}"),
                            fingerprint,
                            host,
                            port,
                            key,
                            file: file.clone(),
                        })
                    });
                }
                Err(refusal)
            }
        }
    }
}
