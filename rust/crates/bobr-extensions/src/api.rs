//! What an extension implements and what the host gives to it.

use std::collections::BTreeSet;
use std::fmt;
use std::io::Write;
use std::sync::Arc;

use bobr_core::{Error, ErrorCode};

/// The contract this build of Bobr provides.
pub const API_VERSION: ApiVersion = ApiVersion { major: 1, minor: 1 };

/// Version of the contract between Bobr and an extension, not the version of either of them.
///
/// A new minor version only adds to the contract, a new major version may break it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ApiVersion {
    pub major: u16,
    pub minor: u16,
}

impl ApiVersion {
    /// Whether a host with this version can run an extension built for `required`.
    pub fn supports(self, required: ApiVersion) -> bool {
        self.major == required.major && self.minor >= required.minor
    }
}

impl fmt::Display for ApiVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}", self.major, self.minor)
    }
}

/// Access to data of the user. Nothing is granted until the user grants it.
///
/// This guards what [`Context`] hands out. It is not a sandbox: compiled-in code can still use
/// files and the network.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Permission {
    /// Name and driver of the current connection. The contract never gives out its password.
    Connection,
    /// Secrets that are stored for this extension, not those of connections or other extensions.
    Secrets,
    /// Text of the SQL script the user is in. Since 1.1.
    Script,
}

#[derive(Debug, Clone)]
pub struct Manifest {
    /// Unique among the installed extensions and stable across versions.
    pub id: String,
    /// Version of the extension, only for people and diagnostics.
    pub version: String,
    /// The contract the extension was built for.
    pub api: ApiVersion,
    /// Everything the extension may ever ask to be granted.
    pub permissions: Vec<Permission>,
}

/// An extension. The registry calls `manifest` and `contributions` once, on installation.
pub trait Extension: Send + Sync {
    fn manifest(&self) -> Manifest;

    fn contributions(&self) -> Vec<Contribution>;

    /// Called on enabling. An error keeps the extension disabled.
    fn activate(&self) -> Result<(), Error> {
        Ok(())
    }

    /// Called once for each successful `activate`.
    fn deactivate(&self) {}
}

/// What an extension adds. A new kind is a new minor version of the contract.
#[non_exhaustive]
#[derive(Clone)]
pub enum Contribution {
    Command(Arc<dyn Command>),
    Exporter(Arc<dyn Exporter>),
}

pub trait Command: Send + Sync {
    /// Unique among all commands.
    fn id(&self) -> &str;

    /// Returns a message for the user.
    fn run(&self, context: &Context) -> Result<String, Error>;
}

/// One row as texts that are already formatted, `None` is NULL.
pub type Row = Vec<Option<String>>;

pub trait Exporter: Send + Sync {
    /// Unique among all exporters.
    fn id(&self) -> &str;

    /// Extension of the produced files, without the dot.
    fn file_extension(&self) -> &str;

    /// Writes rows as they arrive. An error from `rows` must be returned, it also is how the host
    /// stops an export. The host owns `out` and decides what happens to a partial file.
    fn export(
        &self,
        context: &Context,
        columns: &[String],
        rows: &mut dyn Iterator<Item = Result<Row, Error>>,
        out: &mut dyn Write,
    ) -> Result<(), Error>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectionInfo {
    pub name: String,
    pub driver: String,
}

/// A secret value. `Debug` hides it, so it does not get into a log by accident.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(String);

impl Secret {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret([REDACTED])")
    }
}

/// What the application provides. Extensions reach it only through a [`Context`].
pub trait Host {
    fn connection(&self) -> Option<ConnectionInfo>;

    fn secret(&self, extension_id: &str, key: &str) -> Option<Secret>;

    fn script(&self) -> Option<String> {
        None
    }
}

/// The view of the host that one extension has during one call.
pub struct Context<'a> {
    pub(crate) extension: &'a str,
    pub(crate) granted: &'a BTreeSet<Permission>,
    pub(crate) host: &'a dyn Host,
}

impl Context<'_> {
    pub fn connection(&self) -> Result<Option<ConnectionInfo>, Error> {
        self.require(Permission::Connection)?;
        Ok(self.host.connection())
    }

    pub fn secret(&self, key: &str) -> Result<Option<Secret>, Error> {
        self.require(Permission::Secrets)?;
        Ok(self.host.secret(self.extension, key))
    }

    pub fn script(&self) -> Result<Option<String>, Error> {
        self.require(Permission::Script)?;
        Ok(self.host.script())
    }

    pub(crate) fn allows(&self, permission: Permission) -> bool {
        self.granted.contains(&permission)
    }

    fn require(&self, permission: Permission) -> Result<(), Error> {
        if self.granted.contains(&permission) {
            return Ok(());
        }
        Err(Error::new(
            ErrorCode::InvalidArgument,
            format!(
                "Extension {} has no {permission:?} permission",
                self.extension
            ),
        ))
    }
}
