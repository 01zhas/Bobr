//! Profiles with a store that can be switched off.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use bobr_core::credentials::{Kept, NoStore, Secret, SecretStore, StoreUnavailable, Vault};
use bobr_core::profiles::{Profile, Profiles, Scope};

const MARKER: &str = "s3cret-MARKER";

#[derive(Clone, Default)]
struct Memory(Arc<Mutex<(HashMap<String, String>, bool)>>);

impl Memory {
    fn down(&self, down: bool) {
        self.0.lock().unwrap().1 = down;
    }

    fn accounts(&self) -> usize {
        self.0.lock().unwrap().0.len()
    }

    fn with<T>(
        &self,
        f: impl FnOnce(&mut HashMap<String, String>) -> T,
    ) -> Result<T, StoreUnavailable> {
        let mut state = self.0.lock().unwrap();
        if state.1 {
            return Err(StoreUnavailable);
        }
        Ok(f(&mut state.0))
    }
}

impl SecretStore for Memory {
    fn set(&self, account: &str, secret: &Secret) -> Result<(), StoreUnavailable> {
        self.with(|m| {
            m.insert(account.to_owned(), secret.expose().to_owned());
        })
    }

    fn get(&self, account: &str) -> Result<Option<Secret>, StoreUnavailable> {
        self.with(|m| m.get(account).map(Secret::new))
    }

    fn delete(&self, account: &str) -> Result<(), StoreUnavailable> {
        self.with(|m| {
            m.remove(account);
        })
    }
}

fn profile() -> Profile {
    Profile::new("Data", "postgresql", "postgres-jdbc", "General")
}

fn password(text: &str) -> Secret {
    Secret::new(text)
}

#[test]
fn profiles_with_one_name_are_independent() {
    let store = Memory::default();
    let mut vault = Vault::new(Box::new(store.clone()));
    let mut profiles = Profiles::default();
    let a = profiles.add(profile()).unwrap();
    let b = profiles.add(profile()).unwrap();
    assert_ne!(a, b);
    profiles
        .set_secret(&a, "password", password("one"), true, &mut vault)
        .unwrap();
    profiles
        .set_secret(&b, "password", password("two"), true, &mut vault)
        .unwrap();
    profiles.set(Scope::Connection(&a), "host", "db-a").unwrap();

    assert_eq!(profiles.get(Scope::Connection(&b), "host"), None);
    assert!(profiles.remove(&a, &mut vault).unwrap());
    assert_eq!(store.accounts(), 1);
    let kept = profiles.secret(&b, "password", &vault).unwrap();
    assert_eq!(kept.expose(), "two");
}

#[test]
fn values_are_inherited_and_reset_one_by_one() {
    let mut profiles = Profiles::default();
    let id = profiles.add(profile()).unwrap();
    let connection = Scope::Connection(&id);
    profiles.set(Scope::Application, "rows", "200").unwrap();
    profiles.set(Scope::Application, "theme", "light").unwrap();
    profiles.set(Scope::User, "rows", "300").unwrap();
    profiles
        .set(Scope::Project("General"), "rows", "400")
        .unwrap();
    profiles.set(connection, "rows", "500").unwrap();
    profiles.set(connection, "host", "db").unwrap();

    for (scope, value) in [
        (connection, "500"),
        (Scope::Project("General"), "400"),
        (Scope::User, "300"),
        (Scope::Application, "200"),
    ] {
        assert_eq!(profiles.get(connection, "rows"), Some((value, scope)));
        profiles.reset(scope, "rows");
    }
    assert_eq!(profiles.get(connection, "rows"), None);
    assert_eq!(profiles.get(connection, "host").unwrap().0, "db");
    assert_eq!(profiles.get(connection, "theme").unwrap().0, "light");
}

#[test]
fn an_unavailable_store_keeps_the_password_for_the_session_only() {
    let mut vault = Vault::new(Box::new(NoStore));
    let mut profiles = Profiles::default();
    let id = profiles.add(profile()).unwrap();
    let kept = profiles
        .set_secret(&id, "password", password(MARKER), true, &mut vault)
        .unwrap();
    assert_eq!(kept, Kept::Session);
    assert!(profiles.secret(&id, "password", &vault).is_some());
    assert_eq!(profiles.profile(&id).unwrap().saved_secrets().count(), 0);
    assert!(!profiles.to_json().contains(MARKER));

    vault.close(&id);
    assert!(profiles.secret(&id, "password", &vault).is_none());
}

#[test]
fn an_old_password_does_not_come_back() {
    let store = Memory::default();
    let mut vault = Vault::new(Box::new(store.clone()));
    let mut profiles = Profiles::default();
    let id = profiles.add(profile()).unwrap();
    profiles
        .set_secret(&id, "password", password("old"), true, &mut vault)
        .unwrap();
    store.down(true);
    assert!(profiles.secret(&id, "password", &vault).is_none());
    profiles
        .set_secret(&id, "password", password("new"), true, &mut vault)
        .unwrap();
    store.down(false);
    vault.close(&id);
    assert!(profiles.secret(&id, "password", &vault).is_none());
}

#[test]
fn a_copy_and_a_moved_profile_keep_their_password() {
    let mut vault = Vault::new(Box::new(Memory::default()));
    let mut profiles = Profiles::default();
    let id = profiles.add(profile()).unwrap();
    profiles
        .set_secret(&id, "password", password("one"), true, &mut vault)
        .unwrap();
    profiles
        .move_to(&id, "Renamed", "Other", Some("Prod/eu"))
        .unwrap();
    let copy = profiles.duplicate(&id, "Copy", &mut vault).unwrap();
    profiles
        .set_secret(&copy, "password", password("two"), true, &mut vault)
        .unwrap();

    let original = profiles.secret(&id, "password", &vault).unwrap();
    assert_eq!(original.expose(), "one");
    assert_eq!(profiles.profile(&copy).unwrap().project, "Other");
}

#[test]
fn a_secret_gets_into_no_file_export_log_or_panic() {
    let mut vault = Vault::new(Box::new(Memory::default()));
    let mut profiles = Profiles::default();
    let id = profiles.add(profile()).unwrap();
    profiles
        .set_secret(&id, "password", password(MARKER), true, &mut vault)
        .unwrap();

    for (key, value) in [
        ("password", MARKER.to_owned()),
        ("ssh.Pass-Phrase", MARKER.to_owned()),
        ("url", format!("jdbc:postgresql://me:{MARKER}@db/app")),
        (
            "url",
            format!("jdbc:postgresql://db/app?user=me&password={MARKER}"),
        ),
        ("url", format!("jdbc:sqlserver://db;Password={MARKER}")),
        ("url", format!("jdbc:oracle:thin:me/{MARKER}@db:1521/x")),
    ] {
        let error = profiles
            .set(Scope::Connection(&id), key, &value)
            .unwrap_err();
        assert!(!error.report().contains(MARKER));
        assert!(!format!("{error:?}").contains(MARKER));
        let mut with_setting = profile();
        with_setting.settings.insert(key.to_owned(), value);
        assert!(profiles.add(with_setting).is_err());
    }
    for url in [
        "jdbc:postgresql://me@db:5432/app?sslmode=require",
        "jdbc:oracle:thin:@//db:1521/x",
    ] {
        profiles.set(Scope::Connection(&id), "url", url).unwrap();
    }

    let secret = profiles.secret(&id, "password", &vault);
    let panic =
        std::panic::catch_unwind(|| panic!("crash with {secret:?} and {profiles:?}")).unwrap_err();
    for text in [
        profiles.to_json(),
        profiles.export(),
        panic.downcast_ref::<String>().unwrap().clone(),
    ] {
        assert!(!text.contains(MARKER), "{text}");
    }
}

#[test]
fn export_and_import_copy_profiles_without_secrets() {
    let mut vault = Vault::new(Box::new(Memory::default()));
    let mut profiles = Profiles::default();
    let mut first = profile();
    first.folder = Some("Dev".into());
    let id = profiles.add(first).unwrap();
    profiles.set(Scope::User, "rows", "300").unwrap();
    profiles
        .set_secret(&id, "password", password(MARKER), true, &mut vault)
        .unwrap();

    assert_eq!(Profiles::from_json(&profiles.to_json()).unwrap(), profiles);
    let export = profiles.export();
    assert!(!export.contains("saved"));

    // An export that names saved secrets cannot reach those of this computer.
    let added = profiles.import(&profiles.to_json()).unwrap();
    assert_ne!(added[0], id);
    assert!(profiles.secret(&added[0], "password", &vault).is_none());
    assert_eq!(
        profiles.profile(&added[0]).unwrap().folder.as_deref(),
        Some("Dev")
    );
}

#[test]
fn a_file_that_cannot_be_read_is_not_an_empty_store() {
    let dir = std::env::temp_dir().join(format!("bobr-profiles-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("profiles.json");
    assert_eq!(Profiles::load(&path).unwrap(), Profiles::default());

    let mut profiles = Profiles::default();
    profiles.add(profile()).unwrap();
    profiles.save(&path).unwrap();
    assert_eq!(Profiles::load(&path).unwrap(), profiles);

    let good = profiles.to_json();
    for bad in [
        &good[..good.len() / 2],
        &good.replace("\"version\": 1", "\"version\": 2"),
        &good.replace("\"user\": {}", "\"user\": {}, \"later\": 1"),
    ] {
        std::fs::write(&path, bad).unwrap();
        assert!(Profiles::load(&path).is_err(), "{bad}");
    }
    std::fs::remove_dir_all(dir).unwrap();
}
