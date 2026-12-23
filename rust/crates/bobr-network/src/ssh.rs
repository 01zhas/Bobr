//! An SSH session to a server, and tunnels through it: ports of this computer that lead to the
//! database.
//!
//! The server key must be in a `known_hosts` file, or signed by an authority that the file names.
//! An unknown key is reported with its fingerprint; only [`trust`], after the user agreed, adds
//! it. A changed or revoked key is refused.
//!
//! Any program of this computer can use a local port while its tunnel is open, as with DBeaver.
//! The calls block, so call them from a job and not from inside another async runtime.

use std::fmt;
use std::hash::{BuildHasher, RandomState};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use bobr_core::credentials::Secret;
use russh::Disconnect;
use russh::client::{self, Handle};
pub use russh::keys::PublicKey;
use russh::keys::known_hosts;
use russh_sftp::client::SftpSession;
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt, copy_bidirectional};
use tokio::net::{TcpListener, TcpStream};
use tokio::runtime::Runtime;
use tokio::sync::{oneshot, watch};
use tokio::task::JoinSet;
use tokio_socks::tcp::Socks5Stream;

use crate::hostkeys::{HostKey, certificate_algorithms, step};
use crate::login::login;

/// How to log in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Auth {
    Password(Secret),
    /// No saved password: the [`Prompter`] is asked for what the server wants.
    Ask,
    Key {
        path: PathBuf,
        passphrase: Option<Secret>,
    },
    /// The text of a private key, as pasted into the connection settings.
    KeyData {
        data: Secret,
        passphrase: Option<Secret>,
    },
    /// The keys of the agent at `SSH_AUTH_SOCK` or at the given socket.
    Agent {
        socket: Option<PathBuf>,
    },
}

/// A question of the server or of the login, to show to the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Prompt {
    pub text: String,
    /// Whether the answer may be visible while typed.
    pub echo: bool,
}

/// Asks the user. The answers go to the server and are not kept.
pub trait Prompter: Send + Sync {
    /// One answer per prompt, or `None` when the user gave up.
    fn answer(&self, server: &str, instructions: &str, prompts: &[Prompt]) -> Option<Vec<Secret>>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Server {
    pub host: String,
    pub port: u16,
    pub user: String,
    pub auth: Auth,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Proxy {
    pub host: String,
    pub port: u16,
    pub user: Option<(String, Secret)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    /// Servers to pass before `server`, in order. Each one sees the next as `host:port`.
    pub jumps: Vec<Server>,
    pub server: Server,
    /// Keys are read from all files; [`trust`] writes to the first.
    pub known_hosts: Vec<PathBuf>,
    /// `false` accepts any server key, as `bypassHostVerification` of DBeaver does.
    pub verify_host_key: bool,
    /// For the first connection only.
    pub proxy: Option<Proxy>,
    /// For reaching a server, and for each login request. Time at a prompt does not count.
    pub connect_timeout: Duration,
    /// Sends a probe this often; three lost probes close the session.
    pub keepalive: Option<Duration>,
}

/// Where a tunnel listens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Local {
    pub host: String,
    /// 0 takes a free port: one of `range`, or any.
    pub port: u16,
    pub range: Option<(u16, u16)>,
}

impl Default for Local {
    fn default() -> Self {
        Self {
            host: "127.0.0.1".into(),
            port: 0,
            range: None,
        }
    }
}

/// Why there is no tunnel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    Timeout,
    Cancelled,
    Unreachable,
    Proxy,
    /// Not in `known_hosts`. Show the fingerprint, and pass the rest to [`trust`] if the user
    /// agrees. With jump servers, `host` says which of them it is.
    UnknownHostKey {
        host: String,
        port: u16,
        fingerprint: String,
        key: Box<PublicKey>,
    },
    /// Another key is on record: the server was reinstalled, or someone is in between.
    ChangedHostKey {
        fingerprint: String,
    },
    /// The key is on a `@revoked` line.
    RevokedHostKey {
        fingerprint: String,
    },
    /// No known authority signed it, it has expired, or it is for another host.
    HostCertificate,
    KnownHosts {
        file: PathBuf,
    },
    AuthRejected,
    /// The key file cannot be read, or the passphrase is wrong or missing.
    KeyFile,
    Agent,
    LocalPort,
    /// The file transfer failed.
    File,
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
            Self::RevokedHostKey { fingerprint } => {
                write!(f, "The SSH server key {fingerprint} is revoked")
            }
            Self::HostCertificate => f.write_str("The SSH host certificate is not valid"),
            Self::File => f.write_str("Cannot transfer the file"),
            Self::KnownHosts { file } => write!(
                f,
                "Cannot read or write {}. Check that it is readable and holds OpenSSH keys",
                file.display()
            ),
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
    known_hosts::learn_known_hosts_path(host, port, key, file).map_err(|_| Failure::KnownHosts {
        file: file.to_owned(),
    })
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

/// A login to the server. Tunnels and file transfers share it; it closes with its last owner.
pub struct Session {
    /// One per server, the jump servers first. The last one carries the tunnels.
    hops: Vec<Arc<Handle<HostKey>>>,
    runtime: Option<Runtime>,
    server_version: Arc<Mutex<String>>,
    limit: Duration,
}

impl Session {
    /// Blocks until logged in.
    pub fn open(
        config: &Config,
        prompter: Option<Arc<dyn Prompter>>,
        cancel: &Cancel,
    ) -> Result<Arc<Self>, Failure> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .thread_name("ssh")
            .enable_all()
            .build()
            .map_err(|_| Failure::Protocol)?;
        let mut cancelled = cancel.0.subscribe();
        let hops = runtime.block_on(async {
            tokio::select! {
                hops = connect(config, prompter.as_ref()) => hops,
                Ok(_) = cancelled.wait_for(|c| *c) => Err(Failure::Cancelled),
            }
        });
        match hops {
            Ok((hops, server_version)) => Ok(Arc::new(Self {
                hops,
                server_version,
                runtime: Some(runtime),
                limit: config.connect_timeout,
            })),
            Err(failure) => {
                // A prompt may still wait for the user; do not wait with it.
                runtime.shutdown_background();
                Err(failure)
            }
        }
    }

    /// The identification lines of this client and of the last server, for the connection test.
    /// The server's is empty when it does not answer in time.
    pub fn versions(&self) -> Result<(String, String), Failure> {
        let client = match client::Config::default().client_id {
            russh::SshId::Standard(id) | russh::SshId::Raw(id) => id.into_owned(),
        };
        let (runtime, handle) = self.last()?;
        // An answer to a channel, accepted or not, brings the line.
        runtime.block_on(async {
            if let Ok(Ok(channel)) = step(self.limit, handle.channel_open_session()).await {
                let _ = channel.close().await;
            }
        });
        let server = self.server_version.lock().map(|v| v.clone());
        Ok((client, server.unwrap_or_default()))
    }

    pub fn is_closed(&self) -> bool {
        self.hops.iter().any(|h| h.is_closed())
    }

    fn last(&self) -> Result<(&Runtime, &Arc<Handle<HostKey>>), Failure> {
        match (&self.runtime, self.hops.last()) {
            (Some(runtime), Some(handle)) => Ok((runtime, handle)),
            _ => Err(Failure::Protocol),
        }
    }

    /// Opens a port that leads to `host:port`, as the server sees it.
    pub fn forward(
        self: &Arc<Self>,
        host: String,
        port: u16,
        local: &Local,
    ) -> Result<Tunnel, Failure> {
        let (runtime, handle) = self.last()?;
        let listener = runtime.block_on(bind(local)).ok_or(Failure::LocalPort)?;
        let address = listener.local_addr().map_err(|_| Failure::LocalPort)?;
        let (stop, stopped) = oneshot::channel();
        runtime.spawn(accept(listener, handle.clone(), (host, port), stopped));
        Ok(Tunnel {
            local: address,
            stop: Some(stop),
            _session: self.clone(),
        })
    }

    async fn sftp(&self, handle: &Handle<HostKey>) -> Result<SftpSession, Failure> {
        let opening = async {
            let channel = handle.channel_open_session().await.ok()?;
            channel.request_subsystem(true, "sftp").await.ok()?;
            SftpSession::new(channel.into_stream()).await.ok()
        };
        step(self.limit, opening).await?.ok_or(Failure::File)
    }

    /// Copies a file of the server to this computer over SFTP.
    pub fn download(&self, remote: &str, local: &Path) -> Result<(), Failure> {
        let (runtime, handle) = self.last()?;
        runtime.block_on(async {
            let sftp = self.sftp(handle).await?;
            let mut from = sftp.open(remote).await.map_err(|_| Failure::File)?;
            let mut to = tokio::fs::File::create(local)
                .await
                .map_err(|_| Failure::File)?;
            tokio::io::copy(&mut from, &mut to)
                .await
                .map_err(|_| Failure::File)?;
            to.flush().await.map_err(|_| Failure::File)
        })
    }

    /// Copies a file of this computer to the server over SFTP, replacing what is there.
    pub fn upload(&self, local: &Path, remote: &str) -> Result<(), Failure> {
        let (runtime, handle) = self.last()?;
        runtime.block_on(async {
            let mut from = tokio::fs::File::open(local)
                .await
                .map_err(|_| Failure::File)?;
            let sftp = self.sftp(handle).await?;
            let mut to = sftp.create(remote).await.map_err(|_| Failure::File)?;
            tokio::io::copy(&mut from, &mut to)
                .await
                .map_err(|_| Failure::File)?;
            to.shutdown().await.map_err(|_| Failure::File)
        })
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if let Some(runtime) = self.runtime.take() {
            runtime.block_on(async {
                for hop in self.hops.iter().rev() {
                    let goodbye = hop.disconnect(Disconnect::ByApplication, "", "en");
                    let _ = tokio::time::timeout(Duration::from_secs(1), goodbye).await;
                }
            });
        }
    }
}

/// Sessions that connections with equal settings share, as `shareTunnels` of DBeaver does.
#[derive(Default)]
pub struct Sessions(Mutex<Vec<(Config, Weak<Session>)>>);

impl Sessions {
    /// The living session with this `config`, or a new one.
    pub fn open(
        &self,
        config: &Config,
        prompter: Option<Arc<dyn Prompter>>,
        cancel: &Cancel,
    ) -> Result<Arc<Session>, Failure> {
        if let Some(session) = self.find(config) {
            return Ok(session);
        }
        // Not under the lock: a slow server must not hold up the others.
        let session = Session::open(config, prompter, cancel)?;
        if let Ok(mut open) = self.0.lock() {
            open.retain(|(_, s)| s.strong_count() > 0);
            open.push((config.clone(), Arc::downgrade(&session)));
        }
        Ok(session)
    }

    fn find(&self, config: &Config) -> Option<Arc<Session>> {
        let open = self.0.lock().ok()?;
        open.iter()
            .filter(|(c, _)| c == config)
            .filter_map(|(_, s)| s.upgrade())
            .find(|s| !s.is_closed())
    }
}

/// An open port. Dropping it closes its connections and frees the port.
pub struct Tunnel {
    local: SocketAddr,
    stop: Option<oneshot::Sender<std::sync::mpsc::Sender<()>>>,
    _session: Arc<Session>,
}

impl Tunnel {
    /// A session of its own with one tunnel on 127.0.0.1. Port 0 takes any free `local_port`.
    pub fn open(
        config: Config,
        host: String,
        port: u16,
        local_port: u16,
        cancel: &Cancel,
    ) -> Result<Self, Failure> {
        let local = Local {
            port: local_port,
            ..Local::default()
        };
        Session::open(&config, None, cancel)?.forward(host, port, &local)
    }

    /// Where the driver connects.
    pub fn local_address(&self) -> SocketAddr {
        self.local
    }
}

impl Drop for Tunnel {
    fn drop(&mut self) {
        let (freed, wait) = std::sync::mpsc::channel();
        if let Some(stop) = self.stop.take()
            && stop.send(freed).is_ok()
        {
            let _ = wait.recv();
        }
    }
}

async fn bind(local: &Local) -> Option<TcpListener> {
    let host = local.host.as_str();
    match local.range {
        Some((low, high)) if local.port == 0 && low <= high => {
            // A random start, so that two clients seldom try the same ports.
            let count = u64::from(high - low) + 1;
            let start = RandomState::new().hash_one(0u8) % count;
            for i in 0..count {
                let port = low + ((start + i) % count) as u16;
                if let Ok(listener) = TcpListener::bind((host, port)).await {
                    return Some(listener);
                }
            }
            None
        }
        _ => TcpListener::bind((host, local.port)).await.ok(),
    }
}

async fn accept(
    listener: TcpListener,
    session: Arc<Handle<HostKey>>,
    target: (String, u16),
    mut stopped: oneshot::Receiver<std::sync::mpsc::Sender<()>>,
) {
    let mut forwards = JoinSet::new();
    let freed = loop {
        tokio::select! {
            freed = &mut stopped => break freed,
            accepted = listener.accept() => {
                let Ok((socket, from)) = accepted else { break (&mut stopped).await };
                forwards.spawn(forward(session.clone(), socket, from, target.clone()));
            }
            Some(_) = forwards.join_next() => {}
        }
    };
    drop(listener);
    forwards.shutdown().await;
    if let Ok(freed) = freed {
        let _ = freed.send(());
    }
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

/// A connection before its login, with the place for the server's identification line.
type Hop = (Handle<HostKey>, Arc<Mutex<String>>);

async fn connect(
    config: &Config,
    prompter: Option<&Arc<dyn Prompter>>,
) -> Result<(Vec<Arc<Handle<HostKey>>>, Arc<Mutex<String>>), Failure> {
    let limit = config.connect_timeout;
    let mut hops: Vec<Arc<Handle<HostKey>>> = Vec::new();
    let mut server_version = Arc::default();
    for server in config.jumps.iter().chain([&config.server]) {
        let (mut session, version) = match hops.last() {
            None => first(config, server).await?,
            Some(previous) => {
                let opening = previous.channel_open_direct_tcpip(
                    server.host.clone(),
                    server.port.into(),
                    "127.0.0.1",
                    0,
                );
                let channel = step(limit, opening)
                    .await?
                    .map_err(|_| Failure::Unreachable)?;
                step(limit, handshake(config, server, channel.into_stream())).await??
            }
        };
        login(&mut session, server, prompter, limit).await?;
        hops.push(Arc::new(session));
        server_version = version;
    }
    Ok((hops, server_version))
}

/// Reaches the first server of the chain, directly or through the proxy.
async fn first(config: &Config, server: &Server) -> Result<Hop, Failure> {
    let address = (server.host.as_str(), server.port);
    let limit = config.connect_timeout;
    let reaching = async {
        match &config.proxy {
            None => {
                let socket = TcpStream::connect(address)
                    .await
                    .map_err(|_| Failure::Unreachable)?;
                handshake(config, server, socket).await
            }
            Some(proxy) => {
                let via = (proxy.host.as_str(), proxy.port);
                let stream = match &proxy.user {
                    None => Socks5Stream::connect(via, address).await,
                    Some((user, password)) => {
                        Socks5Stream::connect_with_password(via, address, user, password.expose())
                            .await
                    }
                };
                handshake(config, server, stream.map_err(|_| Failure::Proxy)?).await
            }
        }
    };
    step(limit, reaching).await?
}

async fn handshake<S>(config: &Config, server: &Server, stream: S) -> Result<Hop, Failure>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let refused = Arc::new(Mutex::new(None));
    let mut host_key = HostKey {
        host: server.host.clone(),
        port: server.port,
        files: config.verify_host_key.then(|| config.known_hosts.clone()),
        marked: Default::default(),
        refused: refused.clone(),
        version: Default::default(),
    };
    let version = host_key.version.clone();
    host_key.marked = host_key.read_marked()?;
    let mut settings = client::Config {
        keepalive_interval: config.keepalive,
        ..client::Config::default()
    };
    // A certificate is asked for only when there is an authority to check it against.
    if !host_key.marked.authorities.is_empty() {
        settings.preferred.host_key_certificates = certificate_algorithms().into();
    }
    let session = client::connect_stream(Arc::new(settings), stream, host_key)
        .await
        .map_err(|_| {
            let reason = refused.lock().ok().and_then(|mut r| r.take());
            reason.unwrap_or(Failure::Protocol)
        })?;
    Ok((session, version))
}
