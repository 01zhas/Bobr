//! Secrets of connection profiles.
//!
//! A profile keeps only the names of the saved secrets. The values live in the credential store of
//! the operating system, or in memory until the profile is closed. There is no third place: when the
//! store does not work, the password is asked again and never written to a file.
//!
//! Only the native client uses this. The old Java client never passes passwords to Rust.

use std::collections::HashMap;
use std::fmt;

/// A password or a key. It has no serialization, and `Debug` does not show it.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(String);

impl Secret {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    /// The value, to be given to the driver.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret([REDACTED])")
    }
}

/// The store could not do it. It carries no text: the errors of a keychain library can hold the
/// secret itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StoreUnavailable;

/// The credential store of the operating system.
pub trait SecretStore: Send + Sync {
    fn set(&self, account: &str, secret: &Secret) -> Result<(), StoreUnavailable>;
    /// `None` when nothing is saved under this account.
    fn get(&self, account: &str) -> Result<Option<Secret>, StoreUnavailable>;
    /// Succeeds when nothing is saved under this account.
    fn delete(&self, account: &str) -> Result<(), StoreUnavailable>;
}

/// The store for a system without a working keychain: everything is asked again.
pub struct NoStore;

impl SecretStore for NoStore {
    fn set(&self, _: &str, _: &Secret) -> Result<(), StoreUnavailable> {
        Err(StoreUnavailable)
    }

    fn get(&self, _: &str) -> Result<Option<Secret>, StoreUnavailable> {
        Err(StoreUnavailable)
    }

    fn delete(&self, _: &str) -> Result<(), StoreUnavailable> {
        Err(StoreUnavailable)
    }
}

/// Where a secret went.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kept {
    /// In the store of the operating system.
    Saved,
    /// In memory only. It is asked again after the profile is closed.
    Session,
}

/// Secrets by profile and name ("password", "ssh", ...).
pub struct Vault {
    store: Box<dyn SecretStore>,
    session: HashMap<(String, String), Secret>,
}

impl Vault {
    pub fn new(store: Box<dyn SecretStore>) -> Self {
        Self {
            store,
            session: HashMap::new(),
        }
    }

    /// Saves the secret, or keeps it for the session when `save` is off or the store does not work.
    pub(crate) fn put(&mut self, profile: &str, name: &str, secret: Secret, save: bool) -> Kept {
        let account = account(profile, name);
        if save && self.store.set(&account, &secret).is_ok() {
            self.session.remove(&key(profile, name));
            return Kept::Saved;
        }
        // An older value must not come back. A store that does not answer keeps it, but the
        // profile no longer refers to it.
        let _ = self.store.delete(&account);
        self.session.insert(key(profile, name), secret);
        Kept::Session
    }

    /// `None` means that the user has to enter it.
    pub(crate) fn get(&self, profile: &str, name: &str, saved: bool) -> Option<Secret> {
        if let Some(secret) = self.session.get(&key(profile, name)) {
            return Some(secret.clone());
        }
        if !saved {
            return None;
        }
        self.store.get(&account(profile, name)).ok().flatten()
    }

    pub(crate) fn delete(&mut self, profile: &str, name: &str) -> Result<(), StoreUnavailable> {
        self.session.remove(&key(profile, name));
        self.store.delete(&account(profile, name))
    }

    /// Saves a secret of a connection which has no profile here, like one of an imported
    /// workspace; [`Vault::kept`] reads it back.
    pub fn keep(&mut self, connection: &str, name: &str, secret: Secret) -> Kept {
        self.put(connection, name, secret, true)
    }

    /// What [`Vault::keep`] saved; `None` when there is nothing.
    pub fn kept(&self, connection: &str, name: &str) -> Option<Secret> {
        self.get(connection, name, true)
    }

    /// Forgets the secrets that were entered for this session.
    pub fn close(&mut self, profile: &str) {
        self.session.retain(|(id, _), _| id != profile);
    }
}

fn key(profile: &str, name: &str) -> (String, String) {
    (profile.to_owned(), name.to_owned())
}

fn account(profile: &str, name: &str) -> String {
    format!("{profile}/{name}")
}
