//! An SSH tunnel: a port on 127.0.0.1 that leads to the database through an SSH server.
//!
//! The server key must be in the `known_hosts` file. An unknown key is reported with its
//! fingerprint; only [`trust`], after the user agreed, adds it. A changed key is refused.
//!
//! Any program of this computer can use the local port while the tunnel is open, as with DBeaver.

use std::fmt;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::JoinHandle;
use std::time::Duration;

use bobr_core::credentials::Secret;
use russh::Disconnect;
use russh::client::{self, Handle};
use russh::keys::{
    self, HashAlg, PrivateKeyWithHashAlg, PublicKey, PublicKeyOrCertificate, known_hosts,
};
use tokio::io::{AsyncRead, AsyncWrite, copy_bidirectional};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;
use tokio::task::JoinSet;
use tokio_socks::tcp::Socks5Stream;

/// How to log in. The variants of JSch and SSHJ in DBeaver: password, key file, agent.
#[derive(Debug, Clone)]
pub enum Auth {
    Password(Secret),
    Key {
        path: PathBuf,
        passphrase: Option<Secret>,
    },
    /// The keys of the agent at `SSH_AUTH_SOCK` or at the given socket.
    Agent {
        socket: Option<PathBuf>,
    },
}

#[derive(Debug, Clone)]
pub struct Proxy {
    pub host: String,
    pub port: u16,
    pub user: Option<(String, Secret)>,
}

#[derive(Debug, Clone)]
pub struct Config {
    pub host: String,
    pub port: u16,
    pub user: String,
    pub auth: Auth,
    pub known_hosts: PathBuf,
    pub proxy: Option<Proxy>,
    /// For reaching the server and logging in, together.
    pub connect_timeout: Duration,
    /// Sends a probe this often; three lost probes close the tunnel.
    pub keepalive: Option<Duration>,
}

/// Why there is no tunnel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    Timeout,
    Cancelled,
    Unreachable,
    Proxy,
    /// Not in `known_hosts`. Show the fingerprint, and pass `key` to [`trust`] if the user agrees.
    UnknownHostKey {
        fingerprint: String,
        key: Box<PublicKey>,
    },
    /// Another key is on record: the server was reinstalled, or someone is in between.
    ChangedHostKey {
        fingerprint: String,
    },
    /// Host certificates are not supported.
    HostCertificate,
    KnownHosts,
    AuthRejected,
    /// The key file cannot be read, or the passphrase is wrong or missing.
    KeyFile,
    Agent,
    LocalPort,
    Protocol,
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Timeout => f.write_str("The SSH server did not answer in time"),
            Self::Cancelled => f.write_str("Cancelled"),
            Self::Unreachable => f.write_str("Cannot reach the SSH server"),
            Self::Proxy => f.write_str("The SOCKS proxy refused the connection"),
            Self::UnknownHostKey { fingerprint, .. } => {
                write!(f, "Unknown SSH server key {fingerprint}")
            }
            Self::ChangedHostKey { fingerprint } => write!(
                f,
                "The SSH server key changed to {fingerprint}. Check it before removing the old one"
            ),
            Self::HostCertificate => f.write_str("SSH host certificates are not supported"),
            Self::KnownHosts => f.write_str("Cannot read or write the known_hosts file"),
            Self::AuthRejected => f.write_str("The SSH server rejected the login"),
            Self::KeyFile => f.write_str("Cannot open the key file with this passphrase"),
            Self::Agent => f.write_str("The SSH agent is not available or has no key that fits"),
            Self::LocalPort => f.write_str("The local port is not available"),
            Self::Protocol => f.write_str("The SSH connection failed"),
        }
    }
}

impl std::error::Error for Failure {}

/// Adds a server key that the user has checked.
pub fn trust(file: &Path, host: &str, port: u16, key: &PublicKey) -> Result<(), Failure> {
    known_hosts::learn_known_hosts_path(host, port, key, file).map_err(|_| Failure::KnownHosts)
}

/// Stops [`Tunnel::open`] from another thread.
#[derive(Clone)]
pub struct Cancel(watch::Sender<bool>);

impl Default for Cancel {
    fn default() -> Self {
        Self(watch::Sender::new(false))
    }
}

impl Cancel {
    pub fn cancel(&self) {
        self.0.send_replace(true);
    }
}

/// An open tunnel. Dropping it closes the connections and frees the local port.
pub struct Tunnel {
    local: SocketAddr,
    stop: Cancel,
    thread: Option<JoinHandle<()>>,
}

impl Tunnel {
    /// Blocks until the tunnel to `host:port`, as the SSH server sees it, is ready. Port 0 takes
    /// any free `local_port`. Call it from a job.
    pub fn open(
        config: Config,
        host: String,
        port: u16,
        local_port: u16,
        cancel: &Cancel,
    ) -> Result<Self, Failure> {
        let (ready, started) = mpsc::channel();
        let stop = Cancel::default();
        let (stopped, cancelled) = (stop.0.subscribe(), cancel.0.subscribe());
        let thread = std::thread::Builder::new()
            .name("ssh-tunnel".into())
            .spawn(move || {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build();
                match runtime {
                    Ok(runtime) => runtime.block_on(run(
                        config,
                        (host, port),
                        local_port,
                        cancelled,
                        stopped,
                        ready,
                    )),
                    Err(_) => drop(ready.send(Err(Failure::Protocol))),
                }
            })
            .map_err(|_| Failure::Protocol)?;
        match started.recv().unwrap_or(Err(Failure::Protocol)) {
            Ok(local) => Ok(Self {
                local,
                stop,
                thread: Some(thread),
            }),
            Err(failure) => {
                let _ = thread.join();
                Err(failure)
            }
        }
    }

    /// Where the driver connects.
    pub fn local_address(&self) -> SocketAddr {
        self.local
    }
}

impl Drop for Tunnel {
    fn drop(&mut self) {
        self.stop.cancel();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

async fn run(
    config: Config,
    target: (String, u16),
    local_port: u16,
    mut cancelled: watch::Receiver<bool>,
    mut stopped: watch::Receiver<bool>,
    ready: mpsc::Sender<Result<SocketAddr, Failure>>,
) {
    let opening = async {
        let session = tokio::time::timeout(config.connect_timeout, connect(&config))
            .await
            .map_err(|_| Failure::Timeout)??;
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, local_port))
            .await
            .map_err(|_| Failure::LocalPort)?;
        let local = listener.local_addr().map_err(|_| Failure::LocalPort)?;
        Ok((Arc::new(session), listener, local))
    };
    let opened = tokio::select! {
        opened = opening => opened,
        Ok(_) = cancelled.wait_for(|c| *c) => Err(Failure::Cancelled),
    };
    let (session, listener, local) = match opened {
        Ok(opened) => opened,
        Err(failure) => return drop(ready.send(Err(failure))),
    };
    let _ = ready.send(Ok(local));

    let mut forwards = JoinSet::new();
    loop {
        tokio::select! {
            _ = stopped.wait_for(|s| *s) => break,
            accepted = listener.accept() => {
                let Ok((socket, from)) = accepted else { break };
                forwards.spawn(forward(session.clone(), socket, from, target.clone()));
            }
            Some(_) = forwards.join_next() => {}
        }
    }
    drop(listener);
    forwards.shutdown().await;
    let goodbye = session.disconnect(Disconnect::ByApplication, "", "en");
    let _ = tokio::time::timeout(Duration::from_secs(1), goodbye).await;
}

/// Copies one connection of the driver. When the server cannot reach the database, the socket
/// closes and the driver reports it.
async fn forward(
    session: Arc<Handle<HostKey>>,
    mut socket: TcpStream,
    from: SocketAddr,
    (host, port): (String, u16),
) {
    let channel = session
        .channel_open_direct_tcpip(host, port.into(), from.ip().to_string(), from.port().into())
        .await;
    if let Ok(channel) = channel {
        let _ = copy_bidirectional(&mut socket, &mut channel.into_stream()).await;
    }
}

/// Checks the server key and keeps the reason of a refusal.
struct HostKey {
    host: String,
    port: u16,
    known_hosts: PathBuf,
    refused: Arc<Mutex<Option<Failure>>>,
}

impl HostKey {
    fn check(&self, offered: &PublicKeyOrCertificate) -> Result<(), Failure> {
        let PublicKeyOrCertificate::PublicKey { key, .. } = offered else {
            return Err(Failure::HostCertificate);
        };
        let fingerprint = key.fingerprint(HashAlg::Sha256).to_string();
        // An absent file is a file without keys; a file that cannot be read is not.
        let recorded = match self.known_hosts.try_exists() {
            Ok(false) => Vec::new(),
            Ok(true) => known_hosts::known_host_keys_path(&self.host, self.port, &self.known_hosts)
                .map_err(|_| Failure::KnownHosts)?,
            Err(_) => return Err(Failure::KnownHosts),
        };
        if recorded.iter().any(|(_, k)| k.key_data() == key.key_data()) {
            Ok(())
        } else if recorded.is_empty() {
            Err(Failure::UnknownHostKey {
                fingerprint,
                key: Box::new(key.clone()),
            })
        } else {
            // Also a key of another type: a server we know does not get trusted afresh.
            Err(Failure::ChangedHostKey { fingerprint })
        }
    }
}

impl client::Handler for HostKey {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        offered: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        let checked = self.check(offered);
        let accepted = checked.is_ok();
        if let Ok(mut refused) = self.refused.lock() {
            *refused = checked.err();
        }
        Ok(accepted)
    }
}

async fn connect(config: &Config) -> Result<Handle<HostKey>, Failure> {
    let server = (config.host.as_str(), config.port);
    match &config.proxy {
        None => {
            let socket = TcpStream::connect(server)
                .await
                .map_err(|_| Failure::Unreachable)?;
            handshake(config, socket).await
        }
        Some(proxy) => {
            let address = (proxy.host.as_str(), proxy.port);
            let stream = match &proxy.user {
                None => Socks5Stream::connect(address, server).await,
                Some((user, password)) => {
                    Socks5Stream::connect_with_password(address, server, user, password.expose())
                        .await
                }
            };
            handshake(config, stream.map_err(|_| Failure::Proxy)?).await
        }
    }
}

async fn handshake<S>(config: &Config, stream: S) -> Result<Handle<HostKey>, Failure>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let refused = Arc::new(Mutex::new(None));
    let host_key = HostKey {
        host: config.host.clone(),
        port: config.port,
        known_hosts: config.known_hosts.clone(),
        refused: refused.clone(),
    };
    let settings = client::Config {
        keepalive_interval: config.keepalive,
        ..client::Config::default()
    };
    let mut session = client::connect_stream(Arc::new(settings), stream, host_key)
        .await
        .map_err(|_| {
            let reason = refused.lock().ok().and_then(|mut r| r.take());
            reason.unwrap_or(Failure::Protocol)
        })?;
    login(&mut session, config).await?;
    Ok(session)
}

async fn login(session: &mut Handle<HostKey>, config: &Config) -> Result<(), Failure> {
    let user = config.user.as_str();
    let success = match &config.auth {
        Auth::Password(password) => session
            .authenticate_password(user, password.expose())
            .await
            .map_err(|_| Failure::Protocol)?
            .success(),
        Auth::Key { path, passphrase } => {
            let key = keys::load_secret_key(path, passphrase.as_ref().map(Secret::expose))
                .map_err(|_| Failure::KeyFile)?;
            let hash = rsa_hash(session).await?;
            session
                .authenticate_publickey(user, PrivateKeyWithHashAlg::new(Arc::new(key), hash))
                .await
                .map_err(|_| Failure::Protocol)?
                .success()
        }
        Auth::Agent { socket } => agent_login(session, user, socket.as_deref()).await?,
    };
    if success {
        Ok(())
    } else {
        Err(Failure::AuthRejected)
    }
}

/// RSA keys sign with SHA-2 when the server knows it; other keys ignore this.
async fn rsa_hash(session: &Handle<HostKey>) -> Result<Option<HashAlg>, Failure> {
    let hash = session
        .best_supported_rsa_hash()
        .await
        .map_err(|_| Failure::Protocol)?;
    Ok(hash.unwrap_or(Some(HashAlg::Sha256)))
}

#[cfg(unix)]
async fn agent_login(
    session: &mut Handle<HostKey>,
    user: &str,
    socket: Option<&Path>,
) -> Result<bool, Failure> {
    use russh::keys::agent::client::AgentClient;

    let mut agent = match socket {
        Some(path) => AgentClient::connect_uds(path).await,
        None => AgentClient::connect_env().await,
    }
    .map_err(|_| Failure::Agent)?;
    let identities = agent
        .request_identities()
        .await
        .map_err(|_| Failure::Agent)?;
    for identity in identities {
        let hash = rsa_hash(session).await?;
        let key = identity.public_key().into_owned();
        let result = session
            .authenticate_publickey_with(user, key, hash, &mut agent)
            .await
            .map_err(|_| Failure::Agent)?;
        if result.success() {
            return Ok(true);
        }
    }
    Ok(false)
}

#[cfg(not(unix))]
async fn agent_login(_: &mut Handle<HostKey>, _: &str, _: Option<&Path>) -> Result<bool, Failure> {
    Err(Failure::Agent)
}
