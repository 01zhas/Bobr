//! The credential store of the operating system behind [`SecretStore`]: Secret Service on Linux,
//! Credential Manager on Windows, Keychain on macOS.
//!
//! Errors of the library are dropped on purpose: some of them carry the stored bytes.
//! The calls may block while the system asks the user to unlock the store, so they belong to a job.
//!
//! On a KDE session without Secret Service the store is KWallet. [`dbeaver_master_passwords`]
//! finds what DBeaver encrypts its secure storage with.

mod dbeaver;
#[cfg(target_os = "linux")]
pub mod kwallet;

use std::sync::Arc;

pub use dbeaver::dbeaver_master_passwords;

use bobr_core::credentials::{NoStore, Secret, SecretStore, StoreUnavailable};
use keyring_core::{CredentialStore, Entry, Error};

const SERVICE: &str = "Bobr";

/// The store of this system, or [`NoStore`] when it cannot be opened: then every password is
/// asked again.
pub fn system_store() -> Box<dyn SecretStore> {
    if let Some(store) = open() {
        return Box::new(SystemStore(store));
    }
    #[cfg(target_os = "linux")]
    if let Some(store) = kwallet::session_store() {
        return Box::new(store);
    }
    Box::new(NoStore)
}

#[cfg(target_os = "linux")]
fn open() -> Option<Arc<CredentialStore>> {
    let store = zbus_secret_service_keyring_store::Store::new().ok()?;
    Some(store)
}

#[cfg(windows)]
fn open() -> Option<Arc<CredentialStore>> {
    let store = windows_native_keyring_store::Store::new().ok()?;
    Some(store)
}

#[cfg(target_os = "macos")]
fn open() -> Option<Arc<CredentialStore>> {
    let store = apple_native_keyring_store::keychain::Store::new().ok()?;
    Some(store)
}

#[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
fn open() -> Option<Arc<CredentialStore>> {
    None
}

struct SystemStore(Arc<CredentialStore>);

impl SystemStore {
    fn entry(&self, account: &str) -> Result<Entry, StoreUnavailable> {
        self.0
            .build(SERVICE, account, None)
            .map_err(|_| StoreUnavailable)
    }
}

impl SecretStore for SystemStore {
    fn set(&self, account: &str, secret: &Secret) -> Result<(), StoreUnavailable> {
        self.entry(account)?
            .set_password(secret.expose())
            .map_err(|_| StoreUnavailable)
    }

    fn get(&self, account: &str) -> Result<Option<Secret>, StoreUnavailable> {
        match self.entry(account)?.get_password() {
            Ok(value) => Ok(Some(Secret::new(value))),
            Err(Error::NoEntry) => Ok(None),
            Err(_) => Err(StoreUnavailable),
        }
    }

    fn delete(&self, account: &str) -> Result<(), StoreUnavailable> {
        match self.entry(account)?.delete_credential() {
            Ok(()) | Err(Error::NoEntry) => Ok(()),
            Err(_) => Err(StoreUnavailable),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "writes to the credential store of the system"]
    fn the_system_store_keeps_and_forgets() {
        let store = system_store();
        let account = format!("test-{}", std::process::id());
        store.set(&account, &Secret::new("x")).unwrap();
        let kept = store.get(&account).unwrap();
        assert_eq!(kept.as_ref().map(Secret::expose), Some("x"));
        store.delete(&account).unwrap();
        assert!(store.get(&account).unwrap().is_none());
    }
}
