//! The fixture follows the workspace recorded in BOBR-67: two profiles with one name, two
//! scripts with one file name, a Unicode folder and two open tabs. Everything is synthetic.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use bobr_workspace::{Buffer, Error, Store, legacy};

const DEV: &str = "Scripts/Отчёты/query.sql";
const PROD: &str = "Scripts/archive/query.sql";

/// An empty directory which is removed when the test ends.
struct Directory(PathBuf);

impl Directory {
    fn new(name: &str) -> Self {
        let path =
            std::env::temp_dir().join(format!("bobr-workspace-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Directory(path)
    }
}

impl Drop for Directory {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn put(root: &Path, path: &str, content: &str) {
    let file = root.join(path);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(file, content).unwrap();
}

fn tab(path: &str, caret: usize, tags: &str) -> String {
    let memento = format!(
        "&lt;editor>&lt;input path=\"/General/{path}\"/>&lt;editorState selectionOffset=\"{caret}\"/>&lt;/editor>"
    )
    .replace('"', "&quot;");
    format!(
        "<children contributionURI=\"bundleclass://x/y.CompatibilityEditor\">\
         <persistedState key=\"memento\" value=\"{memento}\"/>{tags}</children>"
    )
}

fn fixture(name: &str) -> Directory {
    let directory = Directory::new(name);
    let root = &directory.0;
    put(root, "General/.project", "<projectDescription/>");
    put(root, &format!("General/{DEV}"), "SELECT 'dev';\n");
    put(root, &format!("General/{PROD}"), "SELECT 'prod';\n");
    let profile = |folder: &str, extra: &str| {
        format!(
            r#"{{"provider":"sqlite","name":"Данные","folder":"{folder}",{extra}
               "configuration":{{"database":"/db","password":"MARKER-1",
               "url":"jdbc:x://u:MARKER-2@h/db","properties":{{"apiToken":"MARKER-3"}}}}}}"#
        )
    };
    let sources = format!(
        r#"{{"folders":{{"Dev":{{}},"Prod":{{}}}},"connections":{{"a":{},"b":{}}}}}"#,
        profile("Dev", r#""new-field":"x","#),
        profile("Prod", "")
    );
    put(root, "General/.dbeaver/data-sources.json", &sources);
    put(
        root,
        "General/.dbeaver/project-metadata.json",
        &format!(
            r#"{{"resources":{{"{DEV}":{{"default-datasource":"a"}},
                "{PROD}":{{"default-datasource":"gone"}},"Scripts/lost.sql":{{}}}}}}"#
        ),
    );
    put(root, "General/.dbeaver/credentials-config.json", "MARKER-4");
    let workbench = format!(
        "<app>{}{}{}</app>",
        tab(DEV, 3, ""),
        tab(PROD, 5, "<tags>active</tags>"),
        tab("Scripts/lost.sql", 0, "")
    );
    put(
        root,
        ".metadata/.plugins/org.eclipse.e4.workbench/workbench.xmi",
        &workbench,
    );
    directory
}

/// Every file under `root` with its content.
fn snapshot(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut files = BTreeMap::new();
    let mut directories = vec![root.to_owned()];
    while let Some(directory) = directories.pop() {
        for entry in fs::read_dir(directory).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                directories.push(path);
            } else {
                files.insert(path.clone(), fs::read(&path).unwrap());
            }
        }
    }
    files
}

#[test]
fn two_imports_copy_once_and_leave_the_source_alone() {
    let source = fixture("import-source");
    let target = Directory::new("import-store");
    let before = snapshot(&source.0);
    let store = Store::open(&target.0).unwrap();

    let first = store.import(&source.0).unwrap();
    assert_eq!((first.profiles, first.scripts), (2, 2));
    let state = store.state().unwrap();
    let second = store.import(&source.0).unwrap();
    assert_eq!((second.profiles, second.scripts), (0, 0));
    assert_eq!(second.kept, Vec::<String>::new());
    assert_eq!(store.state().unwrap(), state);
    assert_eq!(snapshot(&source.0), before);

    assert_eq!(
        store.read_script("General", DEV).unwrap().0,
        b"SELECT 'dev';\n"
    );
    let tabs = store.tabs().unwrap();
    assert_eq!(tabs.len(), 2);
    assert_eq!((tabs[0].path.as_str(), tabs[0].caret), (DEV, 3));
    assert!(tabs[1].active);
    let report = first.problems.join("\n");
    for expected in [
        "new-field",
        "a secret was left out",
        "uses a profile which does not exist",
        "Scripts/lost.sql is linked but missing",
        "the tab of Scripts/lost.sql has no script",
    ] {
        assert!(report.contains(expected), "{expected}: {report}");
    }
    for (path, content) in snapshot(&target.0) {
        let text = String::from_utf8_lossy(&content);
        assert!(!text.contains("MARKER"), "{}: {text}", path.display());
    }
}

#[test]
fn an_import_never_replaces_what_changed_here() {
    let source = fixture("again-source");
    let target = Directory::new("again-store");
    let store = Store::open(&target.0).unwrap();
    store.import(&source.0).unwrap();

    let (_, dev) = store.read_script("General", DEV).unwrap();
    store
        .save_script("General", DEV, b"mine", Some(dev))
        .unwrap();
    store.delete("General", PROD, true).unwrap();
    put(&source.0, &format!("General/{DEV}"), "theirs");
    let again = store.import(&source.0).unwrap();
    assert_eq!(again.kept, [format!("General/{DEV}")]);
    assert_eq!(store.read_script("General", DEV).unwrap().0, b"mine");
    assert!(matches!(
        store.read_script("General", PROD),
        Err(Error::Missing(_))
    ));
}

#[test]
fn saving_notices_changes_and_removals_made_outside() {
    let target = Directory::new("save-store");
    let store = Store::open(&target.0).unwrap();
    let first = store.save_script("p", "Scripts/a.sql", b"1", None).unwrap();
    assert!(matches!(
        store.save_script("p", "Scripts/a.sql", b"2", None),
        Err(Error::Exists(_))
    ));
    put(&target.0, "projects/p/Scripts/a.sql", "outside");
    assert!(matches!(
        store.save_script("p", "Scripts/a.sql", b"2", Some(first)),
        Err(Error::Conflict(_))
    ));
    // The user chose to overwrite: the other version is kept.
    let outside = store.stamp("p", "Scripts/a.sql").unwrap();
    store
        .save_script("p", "Scripts/a.sql", b"2", Some(outside))
        .unwrap();
    let backup = target.0.join("backup/p/Scripts/a.sql");
    assert_eq!(fs::read(backup).unwrap(), b"outside");

    fs::remove_file(target.0.join("projects/p/Scripts/a.sql")).unwrap();
    assert!(matches!(
        store.save_script("p", "Scripts/a.sql", b"3", Some(outside)),
        Err(Error::Missing(_))
    ));
}

#[test]
fn renaming_keeps_links_and_tabs_and_deleting_needs_a_yes() {
    let source = fixture("rename-source");
    let target = Directory::new("rename-store");
    let store = Store::open(&target.0).unwrap();
    store.import(&source.0).unwrap();

    store
        .rename("General", "Scripts/Отчёты", "Scripts/Reports")
        .unwrap();
    let state = store.state().unwrap();
    let links = &state["projects"]["General"]["links"];
    assert_eq!(
        links["Scripts/Reports/query.sql"]["default-datasource"],
        "a"
    );
    assert!(links.get(DEV).is_none());
    assert_eq!(store.tabs().unwrap()[0].path, "Scripts/Reports/query.sql");
    assert_eq!(store.import(&source.0).unwrap().scripts, 0);
    assert!(matches!(
        store.rename("General", PROD, "Scripts/Reports/query.sql"),
        Err(Error::Exists(_))
    ));

    assert!(matches!(
        store.delete("General", PROD, false),
        Err(Error::Unconfirmed(_))
    ));
    store.delete("General", PROD, true).unwrap();
    store.save_script("General", PROD, b"again", None).unwrap();
    store.delete("General", PROD, true).unwrap();
    let trash = target.0.join("trash/General/Scripts/archive");
    assert_eq!(fs::read_dir(trash).unwrap().count(), 2);
}

#[test]
fn paths_cannot_leave_the_store() {
    let source = fixture("paths-source");
    let target = Directory::new("paths-store");
    let store = Store::open(&target.0).unwrap();
    for (project, path) in [
        ("p", "../x"),
        ("p", "/etc/passwd"),
        ("..", "x"),
        ("a/b", "x"),
    ] {
        assert!(
            matches!(
                store.save_script(project, path, b"", None),
                Err(Error::Unsafe(_))
            ),
            "{project} {path}"
        );
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&source.0, target.0.join("projects")).unwrap();
        assert!(matches!(
            store.save_script("General", DEV, b"", None),
            Err(Error::Unsafe(_))
        ));
    }
    let nested = Store::open(source.0.join("store")).unwrap();
    assert!(matches!(nested.import(&source.0), Err(Error::Unsafe(_))));
}

#[test]
fn unsaved_buffers_survive_and_broken_files_are_kept() {
    let target = Directory::new("recovery-store");
    let store = Store::open(&target.0).unwrap();
    let buffer = Buffer {
        id: "editor-1".into(),
        project: "General".into(),
        path: DEV.into(),
        text: "SELECT 'не сохранено 😀';".into(),
        base: None,
    };
    store.autosave(&buffer).unwrap();
    put(&target.0, "recovery/cut.json", "{\"project\":");

    let restarted = Store::open(&target.0).unwrap();
    let (buffers, broken) = restarted.recovered().unwrap();
    assert_eq!(buffers, [buffer]);
    assert_eq!(broken, [target.0.join("recovery/cut.json")]);
    restarted.discard("editor-1").unwrap();
    assert_eq!(restarted.recovered().unwrap().0, []);

    put(&target.0, "state.json", "{\"version\":2}");
    assert!(matches!(restarted.tabs(), Err(Error::Broken(_))));
    assert!(matches!(restarted.save_tabs(&[]), Err(Error::Broken(_))));
}

/// A write which fails leaves the last version and no temporary file.
#[cfg(unix)]
#[test]
fn a_read_only_directory_loses_nothing() {
    use std::os::unix::fs::PermissionsExt;

    let target = Directory::new("readonly-store");
    let store = Store::open(&target.0).unwrap();
    let stamp = store.save_script("p", "Scripts/a.sql", b"1", None).unwrap();
    let scripts = target.0.join("projects/p/Scripts");
    fs::set_permissions(&scripts, fs::Permissions::from_mode(0o500)).unwrap();
    // The superuser writes anyway, so there is nothing to check for it.
    if fs::write(scripts.join("probe"), b"").is_err() {
        assert!(matches!(
            store.save_script("p", "Scripts/a.sql", b"2", Some(stamp)),
            Err(Error::Io(..))
        ));
    }
    fs::set_permissions(&scripts, fs::Permissions::from_mode(0o700)).unwrap();
    let _ = fs::remove_file(scripts.join("probe"));
    assert_eq!(fs::read_dir(&scripts).unwrap().count(), 1);
    let _ = legacy::read(&target.0).unwrap();
}
