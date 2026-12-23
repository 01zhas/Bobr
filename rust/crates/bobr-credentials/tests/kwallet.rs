//! A stand-in for the KDE wallet daemon on a private bus. Needs `dbus-daemon`.

#![cfg(target_os = "linux")]

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};

use bobr_core::credentials::{Secret, SecretStore};
use bobr_credentials::kwallet::KWallet;
use zbus::blocking::Connection;
use zbus::blocking::connection::Builder;

type Entries = Arc<Mutex<BTreeMap<(String, String), String>>>;

struct Daemon {
    open: bool,
    entries: Entries,
}

#[zbus::interface(name = "org.kde.KWallet")]
impl Daemon {
    #[zbus(name = "networkWallet")]
    fn network_wallet(&self) -> String {
        "kdewallet".into()
    }

    #[zbus(name = "isOpen")]
    fn is_open(&self, _wallet: &str) -> bool {
        self.open
    }

    #[zbus(name = "open")]
    fn open_wallet(&self, _wallet: &str, _window: i64, _application: &str) -> i32 {
        7
    }

    #[zbus(name = "hasFolder")]
    fn has_folder(&self, _handle: i32, folder: &str, _application: &str) -> bool {
        self.entries.lock().unwrap().keys().any(|k| k.0 == folder)
    }

    #[zbus(name = "createFolder")]
    fn create_folder(&self, _handle: i32, _folder: &str, _application: &str) -> bool {
        true
    }

    #[zbus(name = "hasEntry")]
    fn has_entry(&self, _handle: i32, folder: &str, entry: &str, _application: &str) -> bool {
        let key = (folder.into(), entry.into());
        self.entries.lock().unwrap().contains_key(&key)
    }

    #[zbus(name = "readPassword")]
    fn read_password(&self, _handle: i32, folder: &str, entry: &str, _app: &str) -> String {
        let key = (folder.into(), entry.into());
        self.entries.lock().unwrap()[&key].clone()
    }

    #[zbus(name = "writePassword")]
    fn write_password(
        &self,
        _handle: i32,
        folder: &str,
        entry: &str,
        value: &str,
        _application: &str,
    ) -> i32 {
        let key = (folder.into(), entry.into());
        self.entries.lock().unwrap().insert(key, value.into());
        0
    }

    #[zbus(name = "removeEntry")]
    fn remove_entry(&self, _handle: i32, folder: &str, entry: &str, _application: &str) -> i32 {
        let key = (folder.into(), entry.into());
        self.entries.lock().unwrap().remove(&key);
        0
    }
}

struct Bus {
    process: Child,
    address: String,
}

impl Bus {
    fn start() -> Self {
        let mut process = Command::new("dbus-daemon")
            .args(["--session", "--nofork", "--print-address"])
            .stdout(Stdio::piped())
            .spawn()
            .expect("dbus-daemon");
        let mut address = String::new();
        BufReader::new(process.stdout.take().unwrap())
            .read_line(&mut address)
            .unwrap();
        let address = address.trim().to_owned();
        Bus { process, address }
    }

    fn connect(&self) -> Connection {
        Builder::address(self.address.as_str())
            .unwrap()
            .build()
            .unwrap()
    }

    fn serve(&self, open: bool, entries: Entries) -> Connection {
        Builder::address(self.address.as_str())
            .unwrap()
            .serve_at("/modules/kwalletd6", Daemon { open, entries })
            .unwrap()
            .name("org.kde.kwalletd6")
            .unwrap()
            .build()
            .unwrap()
    }
}

impl Drop for Bus {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

fn wallet(bus: &Bus) -> Option<KWallet> {
    KWallet::open(bus.connect()).unwrap()
}

#[test]
fn no_daemon_and_a_closed_wallet_give_nothing() {
    let bus = Bus::start();
    assert!(wallet(&bus).is_none());
    let _daemon = bus.serve(false, Entries::default());
    assert!(wallet(&bus).is_none());
}

#[test]
fn keeps_bobr_passwords() {
    let bus = Bus::start();
    let entries = Entries::default();
    let _daemon = bus.serve(true, entries.clone());
    let wallet = wallet(&bus).unwrap();
    assert_eq!(wallet.get("p1/password").unwrap(), None);
    let secret = Secret::new("test-пароль");
    wallet.set("p1/password", &secret).unwrap();
    assert_eq!(wallet.get("p1/password").unwrap(), Some(secret));
    let at = ("Bobr".to_owned(), "p1/password".to_owned());
    assert!(entries.lock().unwrap().contains_key(&at));
    wallet.delete("p1/password").unwrap();
    wallet.delete("p1/password").unwrap();
    assert!(entries.lock().unwrap().is_empty());
}

#[test]
fn finds_the_master_password_of_dbeaver() {
    let bus = Bus::start();
    let entries = Entries::default();
    let _daemon = bus.serve(true, entries.clone());
    let wallet = wallet(&bus).unwrap();
    assert_eq!(wallet.dbeaver_master_password().unwrap(), None);
    // The oldest place first: each newer one wins over it.
    for (folder, entry) in [
        ("Secret Service", "Equinox master password"),
        ("Secret Service", "DBeaver secure storage password"),
        ("DBeaver", "secure-storage"),
    ] {
        let value = format!("test-{entry}");
        let at = (folder.to_owned(), entry.to_owned());
        entries.lock().unwrap().insert(at, value.clone());
        let found = wallet.dbeaver_master_password().unwrap();
        assert_eq!(found, Some(Secret::new(value)));
    }
}
