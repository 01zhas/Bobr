/*
 * DBeaver - Universal Database Manager
 * Copyright (C) 2010-2026 DBeaver Corp and others
 *
 * Licensed under the Apache License, Version 2.0 (the "License");
 * you may not use this file except in compliance with the License.
 * You may obtain a copy of the License at
 *
 *     http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing, software
 * distributed under the License is distributed on an "AS IS" BASIS,
 * WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
 * See the License for the specific language governing permissions and
 * limitations under the License.
 */

//! Taking over a DBeaver workspace with its passwords. The credentials file is the one which
//! DBeaver's own classes wrote for `bobr-workspace`, with made up passwords.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use bobr_core::credentials::{Secret, SecretStore, StoreUnavailable};
use bobr_ui::connection::import::run;
use bobr_ui::connection::model::Saved;
use bobr_workspace::Store;

#[derive(Clone, Default)]
struct Keychain(Arc<Mutex<HashMap<String, String>>>);

impl SecretStore for Keychain {
    fn set(&self, account: &str, secret: &Secret) -> Result<(), StoreUnavailable> {
        let mut map = self.0.lock().expect("store");
        map.insert(account.to_owned(), secret.expose().to_owned());
        Ok(())
    }

    fn get(&self, account: &str) -> Result<Option<Secret>, StoreUnavailable> {
        Ok(self.0.lock().expect("store").get(account).map(Secret::new))
    }

    fn delete(&self, account: &str) -> Result<(), StoreUnavailable> {
        self.0.lock().expect("store").remove(account);
        Ok(())
    }
}

fn workspace(root: &Path) -> PathBuf {
    let project = root.join("dbeaver/General");
    fs::create_dir_all(project.join(".dbeaver")).expect("project");
    fs::write(project.join(".project"), "<projectDescription/>").expect("project file");
    let profile = r#"{"provider":"postgresql","driver":"postgres-jdbc","name":"old",
        "configuration":{"host":"db","port":"5432",
        "handlers":{"ssh_tunnel":{"enabled":true,"properties":{"host":"jump","port":22}}}}}"#;
    let sources = format!(r#"{{"connections":{{"postgres-jdbc-1":{profile}}}}}"#);
    fs::write(project.join(".dbeaver/data-sources.json"), sources).expect("sources");
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../bobr-workspace/tests/fixtures/dbeaver-secrets/credentials-config.json");
    fs::copy(fixture, project.join(".dbeaver/credentials-config.json")).expect("credentials");
    root.join("dbeaver")
}

/// Every file under `root` as text.
fn contents(root: &Path) -> String {
    let mut all = String::new();
    for entry in fs::read_dir(root).expect("folder").flatten() {
        if entry.path().is_dir() {
            all += &contents(&entry.path());
        } else {
            all += &String::from_utf8_lossy(&fs::read(entry.path()).expect("file"));
        }
    }
    all
}

#[test]
fn passwords_go_to_the_keychain_only_with_consent() {
    let root = std::env::temp_dir().join(format!("bobr-import-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let old = workspace(&root);
    let data = root.join("data");
    let store = Store::open(data.join("workspace")).expect("store");
    let keychain = Keychain::default();
    let mut saved = Saved::open(&data, Box::new(keychain.clone())).expect("saved");

    let report = run(&store, &old, None).expect("without consent");
    assert_eq!((report.imported.profiles, report.passwords), (1, 0));
    assert!(keychain.0.lock().expect("store").is_empty());
    assert!(saved.password("postgres-jdbc-1").is_none());

    let report = run(&store, &old, Some(saved.vault_mut())).expect("with consent");
    assert_eq!((report.imported.profiles, report.passwords), (0, 2));
    let password = saved.password("postgres-jdbc-1").expect("password");
    assert_eq!(password.0, "test-пароль \"1\"");
    let state = store.state().expect("state");
    let mut profile = bobr_ui::connection::profiles(&state).remove(0);
    assert_eq!(profile.settings.user.as_deref(), Some("tester"));
    saved.unlock(&mut profile);
    let ssh = profile.network.ssh.expect("ssh");
    assert_eq!(ssh.password.expect("ssh password").expose(), "test-ssh");
    let written = contents(&data);
    assert!(!written.contains("test-"), "a password reached a file");

    // a password typed here afterwards is not replaced by the old one
    let account = "postgres-jdbc-1/password".to_owned();
    keychain
        .0
        .lock()
        .expect("store")
        .insert(account, "new".to_owned());
    let report = run(&store, &old, Some(saved.vault_mut())).expect("again");
    assert_eq!(report.passwords, 0);
    assert_eq!(saved.password("postgres-jdbc-1").expect("kept").0, "new");
    fs::remove_dir_all(root).expect("clean");
}

#[test]
fn a_connection_with_a_network_profile_takes_its_tunnel() {
    let root = std::env::temp_dir().join(format!("bobr-shared-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let project = root.join("dbeaver/General");
    fs::create_dir_all(project.join(".dbeaver")).expect("project");
    fs::write(project.join(".project"), "<projectDescription/>").expect("project file");
    let sources = r#"{
        "network-profiles":{"office":{"handlers":{"ssh_tunnel":
            {"enabled":true,"properties":{"host":"jump","port":22}}}}},
        "connections":{"pg-1":{"provider":"postgresql","driver":"postgres-jdbc","name":"shared",
            "configuration":{"host":"db","config-profile":"office"}}}}"#;
    fs::write(project.join(".dbeaver/data-sources.json"), sources).expect("sources");
    let store = Store::open(root.join("data/workspace")).expect("store");
    run(&store, &root.join("dbeaver"), None).expect("import");
    let profile = bobr_ui::connection::profiles(&store.state().expect("state")).remove(0);
    assert_eq!(profile.network.ssh.expect("ssh").properties["host"], "jump");
    fs::remove_dir_all(root).expect("clean");
}
