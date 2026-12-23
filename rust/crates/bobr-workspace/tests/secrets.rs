//! The fixtures were written by DBeaver's own classes and Equinox, see their README.

use std::path::{Path, PathBuf};
use std::{fs, process};

use bobr_core::credentials::Secret;
use bobr_workspace::Error;
use bobr_workspace::secrets::{Credential, SecureStorage, project_credentials};

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/dbeaver-secrets")
}

fn master() -> Secret {
    Secret::new("bobr-test-master-password")
}

fn values(credential: &Credential) -> Vec<(&str, &str)> {
    credential
        .values
        .iter()
        .map(|(key, value)| (key.as_str(), value.expose()))
        .collect()
}

/// A project directory with the given credentials file, removed when the test ends.
struct Project(PathBuf);

impl Project {
    fn new(name: &str, content: &[u8]) -> Self {
        let path = std::env::temp_dir().join(format!("bobr-secrets-{name}-{}", process::id()));
        fs::create_dir_all(path.join(".dbeaver")).unwrap();
        fs::write(path.join(".dbeaver/credentials-config.json"), content).unwrap();
        Project(path)
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn reads_the_passwords_of_a_project() {
    let content = fs::read(fixtures().join("credentials-config.json")).unwrap();
    let project = Project::new("read", &content);
    let credentials = project_credentials(&project.0).unwrap();
    let found: Vec<_> = credentials
        .iter()
        .map(|c| (c.owner.as_str(), c.node.as_str(), values(c)))
        .collect();
    assert_eq!(
        found,
        [
            (
                "postgres-jdbc-1",
                "#connection",
                vec![("password", "test-пароль \"1\""), ("user", "tester")]
            ),
            (
                "postgres-jdbc-1",
                "network/ssh_tunnel",
                vec![("password", "test-ssh")]
            ),
            (
                "profile:shared",
                "network/socks_proxy/profile/shared",
                vec![("password", "test-proxy"), ("user", "proxy")]
            ),
        ]
    );
    assert!(!format!("{credentials:?}").contains("test-"));
}

#[test]
fn a_damaged_file_is_an_error_without_its_text() {
    for content in [&b"short"[..], &[0; 40]] {
        let project = Project::new("damaged", content);
        let error = project_credentials(&project.0).unwrap_err();
        assert!(matches!(error, Error::Broken(_)), "{error}");
    }
}

#[test]
fn a_project_without_saved_passwords_has_none() {
    let missing = std::env::temp_dir().join("bobr-secrets-no-such-project");
    assert!(project_credentials(&missing).unwrap().is_empty());
}

#[test]
fn reads_secure_storage() {
    let storage = SecureStorage::read(&fixtures().join("secure_storage")).unwrap();
    let get = |key: &str| {
        let value = storage.get("dbeaver/values", key, &master()).unwrap();
        value.map(|v| v.expose().to_owned())
    };
    assert_eq!(get("empty").as_deref(), Some(""));
    assert_eq!(get("plain").as_deref(), Some("not-encrypted"));
    assert_eq!(get("ключ=и пробел").as_deref(), Some("test-secret"));
    assert_eq!(get("absent"), None);
}

#[test]
fn reads_a_global_network_profile() {
    let storage = SecureStorage::read(&fixtures().join("secure_storage")).unwrap();
    // The first master password is wrong, as an old one left in a keyring would be.
    let masters = [Secret::new("wrong"), master()];
    let handlers = storage.network_profile("jump", &masters).unwrap();
    assert_eq!(handlers.len(), 1);
    assert_eq!(handlers[0].owner, "profile:jump");
    assert_eq!(handlers[0].node, "network/ssh_tunnel");
    assert_eq!(
        values(&handlers[0]),
        [
            ("password", "test-ssh-пароль-😀"),
            ("properties.keyPassphrase", "test-phrase"),
            ("user", "ssh-user"),
        ]
    );
    assert!(
        storage
            .network_profile("other", &masters)
            .unwrap()
            .is_empty()
    );
    let error = storage.network_profile("jump", &masters[..1]).unwrap_err();
    assert!(matches!(error, Error::Broken(_)), "{error}");
}
