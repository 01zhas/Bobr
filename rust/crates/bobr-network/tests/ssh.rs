//! Tunnels through an SSH server that runs inside the test.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bobr_core::credentials::Secret;
use bobr_network::ssh::{
    Auth, Cancel, Config, Failure, Local, Prompt, Prompter, Proxy, Server, Session as Login,
    Sessions, Tunnel, trust,
};
use russh::Channel;
use russh::keys::ssh_key::certificate::{Builder, CertType};
use russh::keys::{Algorithm, Certificate, PrivateKey};
use russh::server::{self, ChannelOpenHandle, Msg, Session};

const PASSWORD: &str = "s3cretMARKER";

struct Guest {
    /// Whether keyboard-interactive asks for a code after the password.
    second_factor: bool,
    round: u8,
    passwords: bool,
}

impl server::Handler for Guest {
    type Error = russh::Error;

    async fn auth_password(
        &mut self,
        _: &str,
        password: &str,
    ) -> Result<server::Auth, Self::Error> {
        Ok(if self.passwords && password == PASSWORD {
            server::Auth::Accept
        } else {
            server::Auth::reject()
        })
    }

    async fn auth_keyboard_interactive(
        &mut self,
        _: &str,
        _: &str,
        response: Option<server::Response<'_>>,
    ) -> Result<server::Auth, Self::Error> {
        let answers: Vec<String> = response
            .into_iter()
            .flatten()
            .map(|a| String::from_utf8_lossy(&a).into_owned())
            .collect();
        let ask = |text: &'static str, echo| server::Auth::Partial {
            name: "".into(),
            instructions: "".into(),
            prompts: vec![(text.into(), echo)].into(),
        };
        self.round += 1;
        Ok(match (self.round, answers.first().map(String::as_str)) {
            (1, None) => ask("Password:", false),
            (2, Some(PASSWORD)) if self.second_factor => ask("Code:", true),
            (2, Some(PASSWORD)) => server::Auth::Accept,
            (3, Some("123456")) => server::Auth::Accept,
            _ => server::Auth::reject(),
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

fn settings() -> server::Config {
    server::Config {
        keys: vec![key()],
        auth_rejection_time: Duration::ZERO,
        auth_rejection_time_initial: Some(Duration::ZERO),
        ..Default::default()
    }
}

/// Serves SSH on a free port until the test process ends.
fn server() -> SocketAddr {
    serve(settings(), false)
}

fn serve(config: server::Config, second_factor: bool) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    listener.set_nonblocking(true).unwrap();
    let passwords = config.methods.contains(&russh::MethodKind::Password);
    let config = Arc::new(config);
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let listener = tokio::net::TcpListener::from_std(listener).unwrap();
            while let Ok((socket, _)) = listener.accept().await {
                let config = config.clone();
                let guest = Guest {
                    second_factor,
                    round: 0,
                    passwords,
                };
                tokio::spawn(async move {
                    if let Ok(session) = server::run_stream(config, socket, guest).await {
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
        jumps: Vec::new(),
        server: Server {
            host: server.ip().to_string(),
            port: server.port(),
            user: "tester".into(),
            auth: Auth::Password(Secret::new(PASSWORD)),
        },
        known_hosts: vec![known_hosts],
        verify_host_key: true,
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
    let Failure::UnknownHostKey {
        host,
        port,
        fingerprint,
        key,
    } = failure(config)
    else {
        panic!("an unknown key is expected");
    };
    assert!(fingerprint.starts_with("SHA256:"));
    trust(&config.known_hosts[0], &host, port, &key).unwrap();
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
    let text = std::fs::read_to_string(&config.known_hosts[0]).unwrap();
    let text = text.replace(
        &format!(":{}", config.server.port),
        &format!(":{}", other.port()),
    );
    std::fs::write(&config.known_hosts[0], &text).unwrap();
    config.server.port = other.port();
    assert!(matches!(failure(&config), Failure::ChangedHostKey { .. }));
    assert_eq!(
        std::fs::read_to_string(&config.known_hosts[0]).unwrap(),
        text
    );
}

#[test]
fn logins_with_a_key_and_with_a_wrong_password() {
    let dir = temp("key");
    let mut config = config(server(), dir.join("known_hosts"));
    trusted(&config);
    config.server.auth = Auth::Password(Secret::new("wrong"));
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
    config.server.auth = Auth::Key {
        path: path.clone(),
        passphrase: Some(Secret::new("wrong")),
    };
    assert_eq!(failure(&config), Failure::KeyFile);
    // Not saved: the user is asked.
    config.server.auth = Auth::Key {
        path: path.clone(),
        passphrase: None,
    };
    assert_eq!(failure(&config), Failure::KeyFile);
    let typist = Arc::new(Typist(PASSWORD, Mutex::default()));
    Login::open(&config, Some(typist.clone()), &Cancel::default()).unwrap();
    assert_eq!(*typist.1.lock().unwrap(), ["Passphrase:"]);
    config.server.auth = Auth::Key {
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

#[test]
fn a_jump_server_is_checked_and_passed() {
    let (outer, inner) = (server(), server());
    let dir = temp("jump");
    let mut config = config(inner, dir.join("known_hosts"));
    config.jumps = vec![Server {
        port: outer.port(),
        ..config.server.clone()
    }];
    // One unknown key after the other: each server is named.
    for expected in [outer, inner] {
        let Failure::UnknownHostKey {
            host, port, key, ..
        } = failure(&config)
        else {
            panic!("an unknown key is expected");
        };
        assert_eq!(port, expected.port());
        trust(&config.known_hosts[0], &host, port, &key).unwrap();
    }
    roundtrip(open(&config, echo()).unwrap().local_address());
}

#[test]
fn equal_settings_share_one_session() {
    let mut config = config(server(), temp("shared").join("known_hosts"));
    config.verify_host_key = false;
    let sessions = Sessions::default();
    let open = |config: &Config| sessions.open(config, None, &Cancel::default()).unwrap();
    let first = open(&config);
    assert!(Arc::ptr_eq(&first, &open(&config)));
    let (client, server) = first.versions().unwrap();
    assert!(client.starts_with("SSH-2.0-") && server.starts_with("SSH-2.0-"));
    config.server.user = "other".into();
    assert!(!Arc::ptr_eq(&first, &open(&config)));

    // The tunnel keeps its session, and takes a port of the range.
    let local = Local {
        range: Some((42_000, 42_100)),
        ..Local::default()
    };
    let tunnel = first.forward("127.0.0.1".into(), echo(), &local).unwrap();
    drop(first);
    assert!((42_000..=42_100).contains(&tunnel.local_address().port()));
    roundtrip(tunnel.local_address());
}

struct Typist(&'static str, Mutex<Vec<String>>);

impl Prompter for Typist {
    fn answer(&self, _: &str, _: &str, prompts: &[Prompt]) -> Option<Vec<Secret>> {
        let mut asked = self.1.lock().unwrap();
        asked.extend(prompts.iter().map(|p| p.text.clone()));
        Some(vec![Secret::new(self.0); prompts.len()])
    }
}

#[test]
fn the_saved_password_answers_the_first_question_and_the_user_the_code() {
    let methods = || server::Config {
        methods: (&[russh::MethodKind::KeyboardInteractive][..]).into(),
        ..settings()
    };
    let mut config = config(serve(methods(), true), temp("factor").join("known_hosts"));
    config.verify_host_key = false;
    // Nobody to ask for the code.
    assert_eq!(failure(&config), Failure::AuthRejected);
    let typist = Arc::new(Typist("123456", Mutex::default()));
    Login::open(&config, Some(typist.clone()), &Cancel::default()).unwrap();
    assert_eq!(*typist.1.lock().unwrap(), ["Code:"]);

    // Without a saved password, the user is asked for it.
    config.server.port = serve(methods(), false).port();
    config.server.auth = Auth::Ask;
    let typist = Arc::new(Typist(PASSWORD, Mutex::default()));
    Login::open(&config, Some(typist.clone()), &Cancel::default()).unwrap();
    assert_eq!(*typist.1.lock().unwrap(), ["Password:"]);
}

#[test]
fn a_pasted_key_logs_in() {
    let mut config = config(server(), temp("pasted").join("known_hosts"));
    config.verify_host_key = false;
    let text = key().to_openssh(Default::default()).unwrap();
    let indented: String = text.lines().map(|l| format!("  {l}\n")).collect();
    config.server.auth = Auth::KeyData {
        data: Secret::new(indented),
        passphrase: None,
    };
    open(&config, echo()).unwrap();
}

/// A host certificate of `key` for `name`, signed by `authority`.
fn certificate(authority: &PrivateKey, key: &PrivateKey, name: &str) -> Certificate {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let mut builder = Builder::new_with_random_nonce(
        &mut russh::keys::key::safe_rng(),
        key.public_key(),
        now - 60,
        now + 600,
    )
    .unwrap();
    builder.cert_type(CertType::Host).unwrap();
    builder.valid_principal(name).unwrap();
    builder.sign(authority).unwrap()
}

#[test]
fn a_certificate_of_a_known_authority_is_believed_and_a_revoked_one_is_not() {
    let (authority, host) = (key(), key());
    let certified = |name| {
        serve(
            server::Config {
                keys: vec![host.clone()],
                certificates: vec![certificate(&authority, &host, name)],
                ..settings()
            },
            false,
        )
    };
    let file = temp("certificate").join("known_hosts");
    let public = authority.public_key().to_openssh().unwrap();
    std::fs::write(&file, format!("@cert-authority * {public}\n[*]:1 x y\n")).unwrap();
    // The pattern `*` covers `[127.0.0.1]:port`.
    let good = config(certified("127.0.0.1"), file.clone());
    roundtrip(open(&good, echo()).unwrap().local_address());
    let other_host = config(certified("elsewhere"), file.clone());
    assert_eq!(failure(&other_host), Failure::HostCertificate);

    let revoked = host.public_key().to_openssh().unwrap();
    std::fs::write(&file, format!("@revoked * {revoked}\n")).unwrap();
    let plain = serve(
        server::Config {
            keys: vec![host.clone()],
            ..settings()
        },
        false,
    );
    assert!(matches!(
        failure(&config(plain, file)),
        Failure::RevokedHostKey { .. }
    ));
}

#[test]
fn an_unreadable_known_hosts_file_is_named_unless_verification_is_off() {
    let dir = temp("unreadable");
    let mut config = config(server(), dir.clone());
    assert_eq!(failure(&config), Failure::KnownHosts { file: dir });
    config.verify_host_key = false;
    open(&config, echo()).unwrap();
}
