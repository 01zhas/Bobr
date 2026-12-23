//! Against the real Secret Service of the session. Ignored: it writes two items into the keyring
//! and needs `secret-tool`. On a throwaway keyring:
//!
//! ```sh
//! dbus-run-session -- sh -c 'echo test | gnome-keyring-daemon --unlock --components=secrets
//!     cargo test -p bobr-credentials --test dbeaver -- --ignored'
//! ```

#![cfg(target_os = "linux")]

use std::io::Write;
use std::process::{Command, Stdio};

use bobr_core::credentials::Secret;
use bobr_credentials::dbeaver_master_passwords;

/// Stores an item as libsecret does for this schema.
fn store(schema: &str, password: &str) {
    let mut child = Command::new("secret-tool")
        .args(["store", "--label=Bobr test", "xdg:schema", schema])
        .stdin(Stdio::piped())
        .spawn()
        .expect("secret-tool");
    child
        .stdin
        .take()
        .unwrap()
        .write_all(password.as_bytes())
        .unwrap();
    assert!(child.wait().unwrap().success());
}

#[test]
#[ignore = "writes into the keyring of the session"]
fn finds_the_items_of_dbeaver_and_of_eclipse() {
    assert_eq!(dbeaver_master_passwords(), Ok(Vec::new()));
    store("org.eclipse.equinox", "test-legacy");
    store("com.dbeaver.secure-storage", "test-current");
    let found = dbeaver_master_passwords().unwrap();
    assert_eq!(
        found,
        [Secret::new("test-current"), Secret::new("test-legacy")]
    );
}
