//! Value transformers, administrator restrictions and shared network profiles.

use std::ffi::OsString;
use std::path::PathBuf;

use bobr_core::credentials::{Secret, SecretStore, StoreUnavailable};
use bobr_data::{Table, Value, transform};
use bobr_ui::connection::model::{NETWORK_PROFILE, Saved, network_profiles};
use bobr_ui::grid::{CopyFormat, Grid};
use bobr_ui::policy::Policy;
use bobr_ui::tasks::saved::Action;

#[test]
fn a_copy_takes_what_the_transformer_shows() {
    let mut table = Table::new(2, usize::MAX);
    let row = vec![Value::Int(255), Value::Text("host".into())];
    assert!(table.append(vec![row]).is_ok());
    let mut grid = Grid::new(table, vec!["n".into(), "site".into()]);
    let radix = transform::Transform::new(transform::RADIX, "radix=16\nprefix=true");
    let url = transform::Transform::new(transform::URL, "");
    grid.transforms.insert(0, radix);
    grid.transforms.insert(1, url);
    grid.select_all();
    // the URL transformer changes the look only
    assert_eq!(grid.copy(CopyFormat::Tabs, false).unwrap(), "0xFF\thost");
}

#[test]
fn restrictions_are_taken_from_the_arguments() {
    let mut args: Vec<OsString> = [
        "-Dpolicy.data.export.disabled=true",
        "-Dconnection.credentials.save.restricted=Yes",
        "-Dpolicy.sql.execution.disabled=false",
        "--data",
        "-Dother=1",
    ]
    .map(OsString::from)
    .into();
    let policy = Policy::take(&mut args);
    assert!(policy.export && policy.credentials && !policy.sql && !policy.edit);
    assert_eq!(args, ["--data"], "no property is taken for a file");
    let restore = Action::Restore {
        path: PathBuf::new(),
        clean: false,
    };
    assert!(!policy.forbids(&restore));
}

struct NoStore;

impl SecretStore for NoStore {
    fn set(&self, _: &str, _: &Secret) -> Result<(), StoreUnavailable> {
        Ok(())
    }

    fn get(&self, _: &str) -> Result<Option<Secret>, StoreUnavailable> {
        Ok(None)
    }

    fn delete(&self, _: &str) -> Result<(), StoreUnavailable> {
        Ok(())
    }
}

#[test]
fn a_connection_can_use_a_network_profile_of_its_project() {
    let root = std::env::temp_dir().join(format!("bobr-registry-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("workspace")).unwrap();
    let mut saved = Saved::open(&root, Box::new(NoStore)).unwrap();
    let mut draft = saved.draft(None, "General").unwrap();
    draft
        .values
        .insert(NETWORK_PROFILE.to_owned(), "office".to_owned());
    let (id, _) = saved.save(&draft).unwrap();
    assert_eq!(
        saved.draft(Some(&id), "").unwrap().values[NETWORK_PROFILE],
        "office"
    );

    let mut state = serde_json::json!({"projects": {"General": {"network-profiles":
        {"office": {"handlers": {}}, "broken": {}}}}});
    bobr_ui::connection::model::merge(&root, &mut state);
    let merged = &state["projects"]["General"]["profiles"][&id]["configuration"];
    assert_eq!(merged["config-profile"], "office");
    assert!(network_profiles(&root, "General").is_empty());
    std::fs::remove_dir_all(root).unwrap();
}
