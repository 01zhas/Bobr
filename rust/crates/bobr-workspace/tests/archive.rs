use std::fs;
use std::path::PathBuf;

use bobr_workspace::archive;
use bobr_workspace::{Store, secrets};
use serde_json::json;

fn folder(name: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!("bobr-archive-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&path);
    fs::create_dir_all(&path).unwrap();
    path
}

#[test]
fn a_project_comes_back_from_its_archive_without_secrets() {
    let root = folder("from");
    let store = Store::open(&root).unwrap();
    store.create_project("Work & <play>").unwrap();
    store
        .save_script("Work & <play>", "Scripts/a/one.sql", b"SELECT 1;\n", None)
        .unwrap();
    store
        .save_script("Work & <play>", "Diagrams/d.erd", b"<diagram/>", None)
        .unwrap();
    let mut state = store.state().unwrap();
    state["projects"]["Work & <play>"]["profiles"]["p1"] = json!({
        "name": "local", "driver": "postgres-jdbc",
        "configuration": {"host": "db", "password": "hidden-one",
            "properties": {"apiToken": "hidden-two"}},
    });
    let out = root.join("out.dbp");
    archive::export(&store, &state, &["Work & <play>".to_owned()], &out).unwrap();
    assert_eq!(archive::projects(&out).unwrap(), ["Work & <play>"]);

    let unpacked = folder("unpacked");
    let names = [("Work & <play>".to_owned(), "Copy".to_owned())];
    archive::extract(&out, &names, &unpacked).unwrap();
    let text = fs::read_to_string(unpacked.join("Copy/.dbeaver/data-sources.json")).unwrap();
    assert!(!text.contains("hidden"), "{text}");
    assert!(
        secrets::project_credentials(&unpacked.join("Copy"))
            .unwrap()
            .is_empty()
    );

    let into = folder("into");
    let other = Store::open(&into).unwrap();
    let imported = other.import(&unpacked).unwrap();
    assert_eq!((imported.profiles, imported.scripts), (1, 1));
    archive::adopt_files(&other, &unpacked, &["Copy".to_owned()]).unwrap();
    assert_eq!(
        fs::read(into.join("projects/Copy/Diagrams/d.erd")).unwrap(),
        b"<diagram/>"
    );
    assert_eq!(
        fs::read(into.join("projects/Copy/Scripts/a/one.sql")).unwrap(),
        b"SELECT 1;\n"
    );

    // the scripts as files, without replacing anything
    let plain = folder("plain");
    let (written, kept) = archive::export_scripts(&other, "Copy", &plain).unwrap();
    assert_eq!((written, kept.len()), (1, 0));
    let (written, kept) = archive::import_scripts(&other, "Copy", &plain).unwrap();
    assert_eq!((written, kept), (0, vec!["a/one.sql".to_owned()]));

    for path in [root, unpacked, into, plain] {
        fs::remove_dir_all(path).unwrap();
    }
}

#[test]
fn an_entry_which_leaves_its_project_is_refused() {
    use std::io::Write;
    let root = folder("bad");
    let path = root.join("bad.dbp");
    let mut zip = zip::ZipWriter::new(fs::File::create(&path).unwrap());
    zip.start_file(
        "projects/P/../../escape.sql",
        zip::write::SimpleFileOptions::default(),
    )
    .unwrap();
    zip.write_all(b"x").unwrap();
    zip.finish().unwrap();
    let names = [("P".to_owned(), "P".to_owned())];
    assert!(archive::extract(&path, &names, &root.join("into")).is_err());
    assert!(!root.join("escape.sql").exists());
    fs::remove_dir_all(root).unwrap();
}
