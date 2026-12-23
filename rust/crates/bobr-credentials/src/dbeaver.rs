//! The master password of DBeaver's secure storage, as `org.jkiss.dbeaver.model.security` keeps
//! it. Read only: nothing is created, moved or changed.
//!
//! Connection passwords of DBeaver do not need it, see `bobr_workspace::secrets`. The system may
//! ask the user to unlock the store or to allow the access, so call it only when the user asked to
//! take passwords over.

use bobr_core::credentials::{Secret, StoreUnavailable};

/// The passwords which may open the storage, the one of the current DBeaver first. Empty when
/// DBeaver saved none here; [`StoreUnavailable`] when the store could not be asked.
pub fn dbeaver_master_passwords() -> Result<Vec<Secret>, StoreUnavailable> {
    let (mut found, failed) = read();
    found.dedup();
    if found.is_empty() && failed {
        return Err(StoreUnavailable);
    }
    Ok(found)
}

/// What could be read, and whether something could not.
#[cfg(target_os = "linux")]
fn read() -> (Vec<Secret>, bool) {
    use std::collections::HashMap;

    /// The item of `LinuxKeyring`, then the one Eclipse made before it.
    const SCHEMAS: [&str; 2] = ["com.dbeaver.secure-storage", "org.eclipse.equinox"];

    let mut found = Vec::new();
    let mut failed = false;
    let service = crate::open();
    if let Some(store) = &service {
        for schema in SCHEMAS {
            match store.search(&HashMap::from([("xdg:schema", schema)])) {
                Ok(entries) => {
                    for entry in entries {
                        match entry.get_password() {
                            Ok(value) => found.push(Secret::new(value)),
                            Err(_) => failed = true,
                        }
                    }
                }
                Err(_) => failed = true,
            }
        }
    }
    match crate::kwallet::KWallet::session() {
        Ok(Some(wallet)) => match wallet.dbeaver_master_password() {
            Ok(value) => found.extend(value),
            Err(_) => failed = true,
        },
        Ok(None) => failed |= service.is_none(),
        Err(_) => failed = true,
    }
    (found, failed)
}

/// The login keychain. DBeaver builds with the data protection keychain keep the item where only
/// DBeaver itself can read it; then nothing is found.
#[cfg(target_os = "macos")]
fn read() -> (Vec<Secret>, bool) {
    let Some(store) = crate::open() else {
        return (Vec::new(), true);
    };
    let value = store
        .build("com.dbeaver.SecureStorage", "master-password", None)
        .and_then(|entry| entry.get_password());
    match value {
        Ok(value) => (vec![Secret::new(value)], false),
        Err(keyring_core::Error::NoEntry) => (Vec::new(), false),
        Err(_) => (Vec::new(), true),
    }
}

/// DBeaver has no password provider of its own elsewhere.
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn read() -> (Vec<Secret>, bool) {
    (Vec::new(), false)
}
