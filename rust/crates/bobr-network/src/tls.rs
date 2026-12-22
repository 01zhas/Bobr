//! TLS of the database connection. The JDBC driver does the TLS; this only tells it what to check.

use std::fmt;
use std::path::PathBuf;

use bobr_core::credentials::Secret;

/// The `sslmode` of PostgreSQL. `allow` and `prefer`, which fall back to plain text, are left out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verify {
    Disable,
    /// Encrypts, but does not check who answers.
    Require,
    /// The certificate is signed by a trusted root.
    VerifyCa,
    /// And it carries the name of the server.
    VerifyFull,
}

#[derive(Debug, Clone)]
pub struct Tls {
    pub verify: Verify,
    pub root_certificate: Option<PathBuf>,
    /// Certificate and key of the client, for mutual TLS.
    pub client: Option<(PathBuf, PathBuf)>,
    pub key_password: Option<Secret>,
}

/// The driver connects to 127.0.0.1 through a tunnel and cannot check the name of the server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NameCheckThroughTunnel;

impl fmt::Display for NameCheckThroughTunnel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(
            "The server name cannot be verified through an SSH tunnel. Connect directly, or choose verify-ca",
        )
    }
}

impl std::error::Error for NameCheckThroughTunnel {}

/// Properties of pgjdbc. Values are secrets, so that none of them shows up in a log.
pub fn postgresql_properties(
    tls: &Tls,
    tunneled: bool,
) -> Result<Vec<(&'static str, Secret)>, NameCheckThroughTunnel> {
    let mode = match tls.verify {
        Verify::Disable => "disable",
        Verify::Require => "require",
        Verify::VerifyCa => "verify-ca",
        Verify::VerifyFull if tunneled => return Err(NameCheckThroughTunnel),
        Verify::VerifyFull => "verify-full",
    };
    let mut properties = vec![("sslmode", Secret::new(mode))];
    if tls.verify == Verify::Disable {
        return Ok(properties);
    }
    let mut add = |name, path: &PathBuf| {
        properties.push((name, Secret::new(path.to_string_lossy())));
    };
    if let Some(root) = &tls.root_certificate {
        add("sslrootcert", root);
    }
    if let Some((certificate, key)) = &tls.client {
        add("sslcert", certificate);
        add("sslkey", key);
    }
    if let Some(password) = &tls.key_password {
        properties.push(("sslpassword", password.clone()));
    }
    Ok(properties)
}
