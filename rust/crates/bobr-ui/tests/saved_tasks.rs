//! Saved tasks: the store, and the tab without a connection.

// No glob import of `gpui_kit`: `gpui_kit::test` would replace the `#[test]` of its own macro
use std::fs;
use std::path::PathBuf;

use bobr_providers::pg::dump::{Format, Job};
use bobr_ui::tasks::saved::{Action, Store, Task};
use bobr_ui::tasks::{For, TasksView};
use gpui_kit::prelude::*;
use gpui_kit::{TestAppContext, px, size};

fn root(name: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!("bobr-tasks-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).unwrap();
    root
}

#[test]
fn a_task_is_kept_and_replaced_by_its_name() {
    let store = Store::new(root("store"));
    assert!(store.tasks().unwrap().is_empty());
    let job = Job::Backup {
        database: "shop".into(),
        path: "/tmp/shop.backup".into(),
        format: Format::Tar,
        schema_only: true,
        data_only: false,
        schemas: vec!["public".into()],
        tables: Vec::new(),
    };
    let mut task = Task {
        name: "nightly".into(),
        project: "General".into(),
        connection: "p1".into(),
        database: "shop".into(),
        programs: String::new(),
        folder: String::new(),
        action: Action::of(&job),
    };
    store.save(task.clone()).unwrap();
    task.database = "other".into();
    store.save(task.clone()).unwrap();
    assert_eq!(store.tasks().unwrap(), [task.clone()]);
    assert!(matches!(&task.action, Action::Backup { format, .. } if format == "tar"));

    task.name = " ".into();
    assert!(store.save(task).is_err());
    store.remove("nightly").unwrap();
    assert!(store.tasks().unwrap().is_empty());
}

#[gpui_kit::test]
fn a_script_task_is_made_and_asks_before_it_runs(cx: &mut TestAppContext) {
    let root = root("view");
    let store = Store::new(&root);
    cx.update(bobr_ui::init);
    let mut view = None;
    let window = cx.open_window(size(px(1200.), px(600.)), |window, cx| {
        let chosen = For {
            project: "General".into(),
            id: "p1".into(),
            name: "shop".into(),
        };
        let tasks = cx.new(|cx| TasksView::new(store.clone(), chosen, window, cx));
        view = Some(tasks.clone());
        gpui_kit::base::Root::new(tasks, window, cx)
    });
    let view = view.unwrap();
    cx.update_window(window.into(), |_, window, cx| {
        view.update(cx, |view, cx| {
            view.set_script("clean", "relative.sql", window, cx);
            view.add_script(window, cx);
            assert!(view.tasks().is_empty());
            view.set_script("clean", "/tmp/clean.sql", window, cx);
            view.add_script(window, cx);
            assert_eq!(view.tasks().len(), 1);
            view.start("clean", window, cx);
            assert!(view.asked().is_some());
            // the connection of the task is not open
            view.confirm(window, cx);
            assert!(view.message().is_some());
            // a copy in a folder of its own, also when the list is grouped by kind
            view.copy("clean", cx);
            view.set_folder("weekly", window, cx);
            view.move_task("clean 2", cx);
            let headers: Vec<String> = view.groups().into_iter().map(|(key, _)| key).collect();
            assert_eq!(headers, ["", "weekly"]);
            view.group_by_kind(true, cx);
            assert_eq!(view.groups().len(), 1);
            view.group_by_kind(false, cx);
        });
    })
    .unwrap();
    // the list is drawn with its folders
    cx.run_until_parked();
    cx.update_window(window.into(), |_, _, cx| {
        view.update(cx, |view, cx| {
            view.delete("clean 2", cx);
            view.remove_folder("weekly", cx);
            view.delete("clean", cx);
            assert!(view.tasks().is_empty());
        });
    })
    .unwrap();
    assert!(store.history().unwrap().is_empty());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn tasks_are_copied_moved_to_folders_and_their_runs_forgotten() {
    let store = Store::new(root("folders"));
    let task = Task {
        name: "one".into(),
        project: "General".into(),
        connection: "p1".into(),
        database: String::new(),
        programs: String::new(),
        folder: String::new(),
        action: Action::Sql {
            sql: "VACUUM".into(),
        },
    };
    store.save(task.clone()).unwrap();
    store.copy("one").unwrap();
    store.move_to("one 2", "nightly").unwrap();
    store.add_folder("empty").unwrap();
    assert_eq!(store.folders().unwrap(), ["empty", "nightly"]);
    // saved again from its form, a task stays where it was
    let mut again = store.tasks().unwrap()[1].clone();
    again.folder.clear();
    store.save(again).unwrap();
    assert_eq!(store.tasks().unwrap()[1].folder, "nightly");
    store.remove_folder("nightly").unwrap();
    assert!(store.tasks().unwrap().iter().all(|t| t.folder.is_empty()));
    assert!(store.add_folder(" ").is_err());
    store.clear_history(None).unwrap();
    assert!(store.history().unwrap().is_empty());
}
