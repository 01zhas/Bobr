use bobr_workspace::folders::{add, list, remove, rename};
use serde_json::{Value, json};

fn project() -> Value {
    json!({
        "folders": { "work": { "description": "w" }, "work/old": {}, "workshop": {} },
        "profiles": {
            "a": { "folder": "work/old" },
            "b": { "folder": "home/lab" },
            "c": {}
        }
    })
}

#[test]
fn folders_come_from_the_list_and_from_connections() {
    let folders: Vec<String> = list(&project()).into_iter().collect();
    assert_eq!(
        folders,
        ["home", "home/lab", "work", "work/old", "workshop"]
    );
}

#[test]
fn a_folder_moves_with_its_contents() {
    let mut project = project();
    assert!(rename(&mut project, "work", "work/old/x").is_err());
    assert!(rename(&mut project, "work", "workshop").is_err());
    rename(&mut project, "work", "home/job").unwrap();
    assert_eq!(project["profiles"]["a"]["folder"], "home/job/old");
    assert_eq!(project["folders"]["home/job"]["description"], "w");
    assert!(list(&project).contains("workshop"));
}

#[test]
fn removing_keeps_or_drops_the_connections() {
    let mut kept = project();
    remove(&mut kept, "work", false).unwrap();
    assert_eq!(kept["profiles"]["a"], json!({}));
    assert!(!list(&kept).contains("work") && list(&kept).contains("workshop"));

    let mut nested = project();
    remove(&mut nested, "home/lab", false).unwrap();
    assert_eq!(nested["profiles"]["b"]["folder"], "home");

    let mut dropped = project();
    remove(&mut dropped, "work", true).unwrap();
    assert!(dropped["profiles"].get("a").is_none());
    assert!(dropped["profiles"].get("b").is_some());
}

#[test]
fn a_new_folder_has_a_plain_name_of_its_own() {
    let mut project = project();
    assert_eq!(add(&mut project, Some("work"), "new").unwrap(), "work/new");
    assert!(add(&mut project, None, "work").is_err());
    assert!(add(&mut project, None, "a/b").is_err());
}
