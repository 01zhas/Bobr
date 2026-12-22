//! Whether to believe the server: `known_hosts` keys, `@cert-authority` and `@revoked` lines.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use russh::client;
use russh::keys::ssh_key::certificate::CertType;
use russh::keys::{Algorithm, EcdsaCurve, HashAlg, PublicKey, PublicKeyOrCertificate, known_hosts};
use russh::{ChannelId, ChannelOpenFailure};

use crate::ssh::Failure;

/// Certificate algorithms to ask for when an authority is on record for the server.
pub(crate) fn certificate_algorithms() -> Vec<Algorithm> {
    let ecdsa = |curve| Algorithm::Ecdsa { curve };
    vec![
        Algorithm::Ed25519,
        ecdsa(EcdsaCurve::NistP256),
        ecdsa(EcdsaCurve::NistP384),
        ecdsa(EcdsaCurve::NistP521),
        Algorithm::Rsa {
            hash: Some(HashAlg::Sha512),
        },
        Algorithm::Rsa {
            hash: Some(HashAlg::Sha256),
        },
    ]
}

/// The `@cert-authority` and `@revoked` lines that apply to one server.
#[derive(Default)]
pub(crate) struct Marked {
    pub authorities: Vec<PublicKey>,
    revoked: Vec<PublicKey>,
}

/// Checks the server key and keeps the reason of a refusal.
pub(crate) struct HostKey {
    pub host: String,
    pub port: u16,
    /// `None` accepts any key, as `bypassHostVerification` of DBeaver does.
    pub files: Option<Vec<PathBuf>>,
    pub marked: Marked,
    pub refused: Arc<Mutex<Option<Failure>>>,
    /// The identification line of the server, for the connection test.
    pub version: Arc<Mutex<String>>,
}

impl HostKey {
    /// Reads the marker lines. An absent file is a file without keys; a file that cannot be read
    /// is not.
    pub fn read_marked(&self) -> Result<Marked, Failure> {
        let mut marked = Marked::default();
        let name = host_name(&self.host, self.port);
        for file in self.files.iter().flatten() {
            let text = match std::fs::read_to_string(file) {
                Ok(text) => text,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(_) => return Err(unreadable(file)),
            };
            for line in text.lines() {
                let mut fields = line.split_whitespace();
                let list = match fields.next() {
                    Some("@cert-authority") => &mut marked.authorities,
                    Some("@revoked") => &mut marked.revoked,
                    _ => continue,
                };
                let (Some(hosts), Some(kind), Some(key)) =
                    (fields.next(), fields.next(), fields.next())
                else {
                    continue;
                };
                if matches(hosts, &name)
                    && let Ok(key) = PublicKey::from_openssh(&format!("{kind} {key}"))
                {
                    list.push(key);
                }
            }
        }
        Ok(marked)
    }

    fn check(&self, offered: &PublicKeyOrCertificate) -> Result<(), Failure> {
        let Some(files) = &self.files else {
            return Ok(());
        };
        let revoked = |data| self.marked.revoked.iter().any(|k| k.key_data() == data);
        match offered {
            PublicKeyOrCertificate::Certificate(certificate) => {
                let authorities: Vec<_> = self
                    .marked
                    .authorities
                    .iter()
                    .map(|k| k.fingerprint(HashAlg::Sha256))
                    .collect();
                // As OpenSSH: the certificate has to name the host, without the port.
                let valid = certificate.cert_type() == CertType::Host
                    && certificate.valid_principals().contains(&self.host)
                    && !revoked(certificate.public_key())
                    && !revoked(certificate.signature_key())
                    && certificate.validate(&authorities).is_ok();
                if valid {
                    Ok(())
                } else {
                    Err(Failure::HostCertificate)
                }
            }
            PublicKeyOrCertificate::PublicKey { key, .. } => {
                let fingerprint = key.fingerprint(HashAlg::Sha256).to_string();
                if revoked(key.key_data()) {
                    return Err(Failure::RevokedHostKey { fingerprint });
                }
                let mut recorded = Vec::new();
                for file in files {
                    match file.try_exists() {
                        Ok(false) => {}
                        Ok(true) => recorded.extend(
                            known_hosts::known_host_keys_path(&self.host, self.port, file)
                                .map_err(|_| unreadable(file))?,
                        ),
                        Err(_) => return Err(unreadable(file)),
                    }
                }
                if recorded.iter().any(|(_, k)| k.key_data() == key.key_data()) {
                    Ok(())
                } else if recorded.is_empty() {
                    Err(Failure::UnknownHostKey {
                        host: self.host.clone(),
                        port: self.port,
                        fingerprint,
                        key: Box::new(key.clone()),
                    })
                } else {
                    // Also a key of another type: a server we know does not get trusted afresh.
                    Err(Failure::ChangedHostKey { fingerprint })
                }
            }
        }
    }
}

impl HostKey {
    fn identify(&self, session: &client::Session) {
        if let Ok(mut version) = self.version.lock() {
            *version = String::from_utf8_lossy(session.remote_sshid()).into_owned();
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

    // Of the callbacks that show the server's identification line, the channel answers are the
    // ones every server reaches.
    async fn channel_open_confirmation(
        &mut self,
        _: ChannelId,
        _: u32,
        _: u32,
        session: &mut client::Session,
    ) -> Result<(), Self::Error> {
        self.identify(session);
        Ok(())
    }

    async fn channel_open_failure(
        &mut self,
        _: ChannelId,
        _: ChannelOpenFailure,
        _: &str,
        _: &str,
        session: &mut client::Session,
    ) -> Result<(), Self::Error> {
        self.identify(session);
        Ok(())
    }
}

fn unreadable(file: &std::path::Path) -> Failure {
    Failure::KnownHosts {
        file: file.to_owned(),
    }
}

/// How `known_hosts` writes a server.
fn host_name(host: &str, port: u16) -> String {
    if port == 22 {
        host.to_owned()
    } else {
        format!("[{host}]:{port}")
    }
}

/// The host patterns of `known_hosts`: a list with `*`, `?` and `!`. Hashed names are not
/// understood in marker lines.
fn matches(patterns: &str, name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    let mut found = false;
    for pattern in patterns.split(',') {
        let (negated, pattern) = match pattern.strip_prefix('!') {
            Some(rest) => (true, rest),
            None => (false, pattern),
        };
        if glob(pattern.to_ascii_lowercase().as_bytes(), name.as_bytes()) {
            if negated {
                return false;
            }
            found = true;
        }
    }
    found
}

fn glob(pattern: &[u8], text: &[u8]) -> bool {
    // Backtracks only to the last star, so a hostile pattern stays fast.
    let (mut p, mut t, mut star) = (0, 0, None);
    while t < text.len() {
        match pattern.get(p) {
            Some(b'*') => {
                star = Some((p, t));
                p += 1;
            }
            Some(&c) if c == b'?' || c == text[t] => {
                p += 1;
                t += 1;
            }
            _ => {
                let Some((star_p, star_t)) = star else {
                    return false;
                };
                p = star_p + 1;
                t = star_t + 1;
                star = Some((star_p, t));
            }
        }
    }
    pattern[p..].iter().all(|&c| c == b'*')
}

/// The time the server has for one step: a connection with its key exchange, or one request.
pub(crate) async fn step<T>(
    limit: Duration,
    future: impl Future<Output = T>,
) -> Result<T, Failure> {
    tokio::time::timeout(limit, future)
        .await
        .map_err(|_| Failure::Timeout)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_patterns() {
        assert!(matches("*.example.com", "db.Example.com"));
        assert!(matches("a,b?", "b1"));
        assert!(!matches("*.example.com,!db.example.com", "db.example.com"));
        assert!(!matches("*.example.com", "[db.example.com]:2222"));
        assert!(matches("[*]:2222", "[db]:2222"));
    }
}
