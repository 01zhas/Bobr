//! Installing, updating, disabling and removing an extension from a folder.

#![cfg(unix)]

use std::fs;
use std::path::{Path, PathBuf};

use bobr_extensions::{ConnectionInfo, Host, Secret, Store};

const ID: &str = "sample.count-lines";
const COMMAND: &str = "sample.count-lines.run";

struct OneConnection;

impl Host for OneConnection {
    fn connection(&self) -> Option<ConnectionInfo> {
        Some(ConnectionInfo {
            name: "Sample".into(),
            driver: "postgresql".into(),
        })
    }

    fn secret(&self, _: &str, _: &str) -> Option<Secret> {
        None
    }

    fn script(&self) -> Option<String> {
        Some("select 1".into())
    }
}

fn scratch(name: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!("bobr-ext-{name}-{}", std::process::id()));
    _ = fs::remove_dir_all(&path);
    fs::create_dir_all(&path).unwrap();
    path
}

fn source(root: &Path, version: &str, script: &str) -> PathBuf {
    let sample = Path::new(env!("CARGO_MANIFEST_DIR")).join("sample");
    let source = root.join(format!("source-{version}"));
    fs::create_dir_all(&source).unwrap();
    let manifest = fs::read_to_string(sample.join("extension.json")).unwrap();
    let manifest = manifest.replace("\"1.0\"", &format!("\"{version}\""));
    fs::write(source.join("extension.json"), manifest).unwrap();
    fs::write(source.join("count.sh"), script).unwrap();
    source
}

#[test]
fn install_run_update_disable_remove() {
    let root = scratch("life");
    let workspace = root.join("workspace.txt");
    fs::write(&workspace, "kept").unwrap();
    let store = Store::new(&root);
    let sample = Path::new(env!("CARGO_MANIFEST_DIR")).join("sample");

    assert_eq!(store.install(&sample).unwrap(), ID);
    // new code does not run before it is enabled
    assert!(store.run(ID, COMMAND, &OneConnection).is_err());
    store.set_enabled(ID, true).unwrap();
    let answer = store.run(ID, COMMAND, &OneConnection).unwrap();
    assert!(answer.contains(r#""script":"select 1""#), "{answer}");
    assert!(answer.contains(r#""name":"Sample""#), "{answer}");

    store.install(&source(&root, "2.0", "echo two")).unwrap();
    assert!(!store.list()[0].enabled);
    store.set_enabled(ID, true).unwrap();
    assert_eq!(store.run(ID, COMMAND, &OneConnection).unwrap(), "two");

    // a broken update leaves the installed version
    let broken = source(&root, "3.0", "echo three");
    fs::remove_file(broken.join("count.sh")).unwrap();
    assert!(store.install(&broken).is_err());
    assert_eq!(store.run(ID, COMMAND, &OneConnection).unwrap(), "two");

    store.set_enabled(ID, false).unwrap();
    assert!(store.run(ID, COMMAND, &OneConnection).is_err());
    store.remove(ID).unwrap();
    assert!(store.list().is_empty());
    assert_eq!(fs::read_to_string(workspace).unwrap(), "kept");
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_failing_program_is_an_error_and_secrets_stay_out() {
    let root = scratch("fail");
    let store = Store::new(&root);
    store
        .install(&source(&root, "1.0", "echo broken >&2; exit 3"))
        .unwrap();
    store.set_enabled(ID, true).unwrap();
    let error = store.run(ID, COMMAND, &OneConnection).unwrap_err();
    assert!(format!("{error:?}").contains("broken"), "{error:?}");

    // the environment of Bobr does not reach the program
    store
        .install(&source(&root, "1.1", "echo \"[$CARGO_MANIFEST_DIR]\""))
        .unwrap();
    store.set_enabled(ID, true).unwrap();
    assert_eq!(store.run(ID, COMMAND, &OneConnection).unwrap(), "[]");

    // a manifest which cannot be read is listed with its error and can be removed
    fs::write(root.join("extensions").join(ID).join("extension.json"), "{").unwrap();
    assert!(store.list()[0].extension.is_err());
    store.remove(ID).unwrap();
    fs::remove_dir_all(root).unwrap();
}
