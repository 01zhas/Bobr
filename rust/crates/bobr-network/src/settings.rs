//! The properties of DBeaver's SSH tunnel handler, as a connection saved them: what
//! `SSHUtils.loadHostConfigurations` and `SSHTunnelImpl` read.

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use bobr_core::credentials::Secret;

use crate::ssh::{
    Auth, Cancel, Config, Failure, Local, Prompter, Server, Session, Sessions, Tunnel,
};

const MAX_JUMP_SERVERS: usize = 5;
const DEFAULT_CONNECT_TIMEOUT_MS: u64 = 10_000;

/// What the handler and the application hold besides the properties.
pub struct Handler<'a> {
    pub properties: &'a BTreeMap<String, String>,
    /// A secure property by name: `password` and `keyValue` with the prefix of the jump server.
    pub secret: &'a dyn Fn(&str) -> Option<Secret>,
    pub user: &'a str,
    /// The password of the last server, or the passphrase of its key.
    pub password: Option<Secret>,
    pub database_host: &'a str,
    pub database_port: u16,
    /// Used when a server has no user name.
    pub os_user: &'a str,
    /// Usually `~/.ssh`.
    pub ssh_dir: &'a Path,
    /// `net.tunnel.port.min` and `max`.
    pub local_ports: (u16, u16),
}

/// The tunnel that the properties describe. The proxy of a connection is another handler and is
/// set in `config.proxy` by the caller.
#[derive(Debug, Clone)]
pub struct Plan {
    pub config: Config,
    pub remote_host: String,
    pub remote_port: u16,
    pub local: Local,
    /// Whether connections with the same servers use one session.
    pub share: bool,
}

/// What is wrong with the settings. It names no value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Invalid {
    /// The number of the jump server from 1, or `None` for the last server.
    pub jump: Option<usize>,
    pub problem: &'static str,
}

impl fmt::Display for Invalid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.jump {
            Some(n) => write!(f, "Jump host #{n}: {}", self.problem),
            None => write!(f, "Target host: {}", self.problem),
        }
    }
}

impl std::error::Error for Invalid {}

impl Handler<'_> {
    fn text(&self, name: &str) -> &str {
        self.properties.get(name).map_or("", String::as_str)
    }

    fn number(&self, name: &str) -> Option<u64> {
        self.text(name).trim().parse().ok()
    }

    fn flag(&self, name: &str) -> Option<bool> {
        match self.text(name) {
            "" => None,
            value => Some(value.eq_ignore_ascii_case("true")),
        }
    }

    fn server(&self, jump: Option<usize>) -> Result<Server, Invalid> {
        let prefix = jump.map_or_else(String::new, |n| format!("jumpServer{}.", n - 1));
        let key = |name: &str| format!("{prefix}{name}");
        let invalid = |problem| Invalid { jump, problem };

        let (user, password) = match jump {
            None => (self.user, self.password.clone()),
            Some(_) => (self.text(&key("name")), (self.secret)(&key("password"))),
        };
        let password = password.filter(|p| !p.expose().is_empty());
        let user = if user.is_empty() { self.os_user } else { user };
        let host = self.text(&key("host"));
        if host.is_empty() {
            return Err(invalid("hostname is not specified"));
        }
        let port = self
            .number(&key("port"))
            .and_then(|p| u16::try_from(p).ok())
            .filter(|&p| p != 0)
            .ok_or_else(|| invalid("port is not specified"))?;
        let auth = match self.text(&key("authType")) {
            "PUBLIC_KEY" => {
                let path = self.text(&key("keyPath"));
                if path.is_empty() {
                    Auth::KeyData {
                        data: (self.secret)(&key("keyValue"))
                            .ok_or_else(|| invalid("private key is not specified"))?,
                        passphrase: password,
                    }
                } else if Path::new(path).exists() {
                    Auth::Key {
                        path: PathBuf::from(path),
                        passphrase: password,
                    }
                } else {
                    return Err(invalid("private key file does not exist"));
                }
            }
            "AGENT" => Auth::Agent {
                socket: Some(self.text(&key("agentAuthSockPath")))
                    .filter(|s| !s.is_empty())
                    .map(PathBuf::from),
            },
            // As DBeaver: anything else is a password.
            _ => password.map_or(Auth::Ask, Auth::Password),
        };
        Ok(Server {
            host: host.to_owned(),
            port,
            user: user.to_owned(),
            auth,
        })
    }

    pub fn plan(&self) -> Result<Plan, Invalid> {
        let count = self
            .number("jumpServer.count")
            .map_or(MAX_JUMP_SERVERS, |n| n as usize)
            .min(MAX_JUMP_SERVERS);
        let jumps = (0..count)
            .take_while(|i| self.flag(&format!("jumpServer{i}.enabled")) == Some(true))
            .map(|i| self.server(Some(i + 1)))
            .collect::<Result<_, _>>()?;
        let server = self.server(None)?;

        let port = |name: &str, default: u16| match self.number(name) {
            None | Some(0) => Ok(default),
            Some(n) => u16::try_from(n).map_err(|_| Invalid {
                jump: None,
                problem: "a forwarded port is out of range",
            }),
        };
        let or = |name: &str, default: &str| match self.text(name) {
            "" => default.to_owned(),
            value => value.to_owned(),
        };
        Ok(Plan {
            config: Config {
                jumps,
                server,
                known_hosts: ["known_hosts", "known_hosts2"]
                    .map(|name| self.ssh_dir.join(name))
                    .into(),
                verify_host_key: self.flag("bypassHostVerification") != Some(true),
                proxy: None,
                connect_timeout: Duration::from_millis(
                    self.number("sshConnectTimeout")
                        .filter(|&ms| ms != 0)
                        .unwrap_or(DEFAULT_CONNECT_TIMEOUT_MS),
                ),
                keepalive: self
                    .number("aliveInterval")
                    .filter(|&ms| ms != 0)
                    .map(Duration::from_millis),
            },
            remote_host: or("remoteHost", self.database_host),
            remote_port: port("remotePort", self.database_port)?,
            local: Local {
                host: or("localHost", "127.0.0.1"),
                port: port("localPort", 0)?,
                range: Some(self.local_ports),
            },
            share: self.flag("shareTunnels") != Some(false),
        })
    }
}

impl Plan {
    /// Logs in, or takes the shared session, and opens the port. Call it from a job.
    pub fn open(
        &self,
        sessions: &Sessions,
        prompter: Option<Arc<dyn Prompter>>,
        cancel: &Cancel,
    ) -> Result<Tunnel, Failure> {
        let session = if self.share {
            sessions.open(&self.config, prompter, cancel)?
        } else {
            Session::open(&self.config, prompter, cancel)?
        };
        session.forward(self.remote_host.clone(), self.remote_port, &self.local)
    }
}
