//! Tunnels through an SSH server that runs inside the test.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use bobr_core::credentials::Secret;
use bobr_network::ssh::{Auth, Cancel, Config, Failure, Proxy, Tunnel, trust};
use russh::Channel;
use russh::keys::{Algorithm, PrivateKey};
use russh::server::{self, ChannelOpenHandle, Msg, Session};

const PASSWORD: &str = "s3cretMARKER";

struct Guest;

impl server::Handler for Guest {
    type Error = russh::Error;

    async fn auth_password(
        &mut self,
        _: &str,
        password: &str,
    ) -> Result<server::Auth, Self::Error> {
        Ok(if password == PASSWORD {
            server::Auth::Accept
        } else {
            server::Auth::reject()
        })
    }

    async fn auth_publickey(
        &mut self,
        _: &str,
        _: server::VerifiedPublicKey<'_>,
    ) -> Result<server::Auth, Self::Error> {
        Ok(server::Auth::Accept)
    }

    async fn channel_open_direct_tcpip(
        &mut self,
        channel: Channel<Msg>,
        host: &str,
        port: u32,
        _: &str,
        _: u32,
        reply: ChannelOpenHandle,
        _: &mut Session,
    ) -> Result<(), Self::Error> {
        let target = format!("{host}:{port}");
        reply.accept().await;
        tokio::spawn(async move {
            if let Ok(mut socket) = tokio::net::TcpStream::connect(target).await {
                let _ =
                    tokio::io::copy_bidirectional(&mut channel.into_stream(), &mut socket).await;
            }
        });
        Ok(())
    }
}

fn key() -> PrivateKey {
    PrivateKey::random(&mut russh::keys::key::safe_rng(), Algorithm::Ed25519).unwrap()
}

/// Serves SSH on a free port until the test process ends.
fn server() -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    listener.set_nonblocking(true).unwrap();
    let config = Arc::new(server::Config {
        keys: vec![key()],
        auth_rejection_time: Duration::ZERO,
        auth_rejection_time_initial: Some(Duration::ZERO),
        ..Default::default()
    });
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let listener = tokio::net::TcpListener::from_std(listener).unwrap();
            while let Ok((socket, _)) = listener.accept().await {
                let config = config.clone();
                tokio::spawn(async move {
                    if let Ok(session) = server::run_stream(config, socket, Guest).await {
                        let _ = session.await;
                    }
                });
            }
        });
    });
    address
}

/// Stands for the database: sends back what it gets.
fn echo() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for socket in listener.incoming().flatten() {
            std::thread::spawn(move || std::io::copy(&mut &socket, &mut &socket));
        }
    });
    port
}

fn temp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("bobr-ssh-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn config(server: SocketAddr, known_hosts: PathBuf) -> Config {
    Config {
        host: server.ip().to_string(),
        port: server.port(),
        user: "tester".into(),
        auth: Auth::Password(Secret::new(PASSWORD)),
        known_hosts,
        proxy: None,
        connect_timeout: Duration::from_secs(10),
        keepalive: None,
    }
}

fn open(config: &Config, target: u16) -> Result<Tunnel, Failure> {
    Tunnel::open(
        config.clone(),
        "127.0.0.1".into(),
        target,
        0,
        &Cancel::default(),
    )
}

fn failure(config: &Config) -> Failure {
    let failure = open(config, 1).err().expect("no tunnel expected");
    let text = format!("{failure} {failure:?} {config:?}");
    assert!(!text.contains(PASSWORD), "{text}");
    failure
}

fn trusted(config: &Config) {
    let Failure::UnknownHostKey { fingerprint, key } = failure(config) else {
        panic!("an unknown key is expected");
    };
    assert!(fingerprint.starts_with("SHA256:"));
    trust(&config.known_hosts, &config.host, config.port, &key).unwrap();
}

fn roundtrip(address: SocketAddr) {
    let mut socket = TcpStream::connect(address).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    socket.write_all(b"select 1").unwrap();
    let mut answer = [0; 8];
    socket.read_exact(&mut answer).unwrap();
    assert_eq!(&answer, b"select 1");
}

#[test]
fn an_unknown_key_needs_consent_and_the_port_is_freed() {
    let config = config(server(), temp("consent").join("known_hosts"));
    trusted(&config);
    let tunnel = open(&config, echo()).unwrap();
    let local = tunnel.local_address();
    roundtrip(local);
    roundtrip(local);
    let open_connection = TcpStream::connect(local).unwrap();
    drop(tunnel);
    drop(open_connection);
    TcpListener::bind(local).expect("the port is free again");
}

#[test]
fn a_changed_key_is_refused() {
    let dir = temp("changed");
    let mut config = config(server(), dir.join("known_hosts"));
    trusted(&config);
    // Another server now answers at the recorded address.
    let other = server();
    let text = std::fs::read_to_string(&config.known_hosts).unwrap();
    let text = text.replace(&format!(":{}", config.port), &format!(":{}", other.port()));
    std::fs::write(&config.known_hosts, &text).unwrap();
    config.port = other.port();
    assert!(matches!(failure(&config), Failure::ChangedHostKey { .. }));
    assert_eq!(std::fs::read_to_string(&config.known_hosts).unwrap(), text);
}

#[test]
fn logins_with_a_key_and_with_a_wrong_password() {
    let dir = temp("key");
    let mut config = config(server(), dir.join("known_hosts"));
    trusted(&config);
    config.auth = Auth::Password(Secret::new("wrong"));
    assert_eq!(failure(&config), Failure::AuthRejected);

    let path = dir.join("id_ed25519");
    let encrypted = key()
        .encrypt(&mut russh::keys::key::safe_rng(), PASSWORD)
        .unwrap();
    std::fs::write(
        &path,
        encrypted.to_openssh(Default::default()).unwrap().as_bytes(),
    )
    .unwrap();
    config.auth = Auth::Key {
        path: path.clone(),
        passphrase: Some(Secret::new("wrong")),
    };
    assert_eq!(failure(&config), Failure::KeyFile);
    config.auth = Auth::Key {
        path,
        passphrase: Some(Secret::new(PASSWORD)),
    };
    roundtrip(open(&config, echo()).unwrap().local_address());
}

#[test]
fn a_silent_server_times_out_and_can_be_cancelled() {
    let silent = TcpListener::bind("127.0.0.1:0").unwrap();
    let dir = temp("silent");
    let mut config = config(silent.local_addr().unwrap(), dir.join("known_hosts"));
    config.connect_timeout = Duration::from_millis(200);
    assert_eq!(failure(&config), Failure::Timeout);

    config.connect_timeout = Duration::from_secs(60);
    let cancel = Cancel::default();
    let other = cancel.clone();
    let canceller = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(200));
        other.cancel();
    });
    let result = Tunnel::open(config, "127.0.0.1".into(), 1, 0, &cancel);
    assert_eq!(result.err(), Some(Failure::Cancelled));
    canceller.join().unwrap();
}

#[test]
fn a_dead_proxy_is_named() {
    let dir = temp("proxy");
    let mut config = config(server(), dir.join("known_hosts"));
    let closed = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    config.proxy = Some(Proxy {
        host: closed.ip().to_string(),
        port: closed.port(),
        user: None,
    });
    assert_eq!(failure(&config), Failure::Proxy);
}
