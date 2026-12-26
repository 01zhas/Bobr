//! The navigator, headless: a real window and real files, with a database which answers when
//! the test says so.

// No glob import of `gpui_kit`: `gpui_kit::test` would replace the `#[test]` of its own macro
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use bobr_catalog::{Answer, Key, Object, ObjectKind, Request, Segment};
use bobr_ui::connection::Active;
use bobr_ui::layout::{self, MainWindow, Source, data::Data};
use bobr_ui::navigator::backend::{Backend, Reply};
use bobr_ui::navigator::model::{
    Catalogs, Filtered, List, Node, Note, Options, Snapshot, Tree, View,
};
use bobr_ui::navigator::{self, TreePanel};
use bobr_ui::settings::model::Scope;
use gpui_kit::component::WindowExt as _;
use gpui_kit::prelude::*;
use gpui_kit::{AnyWindowHandle, Entity, TestAppContext, px, size};

#[derive(Default)]
struct Fake {
    held: Mutex<Vec<(Key, Reply<Answer>)>>,
}

impl Backend for Fake {
    fn load(&self, _: Option<Arc<Active>>, _: String, key: Key, reply: Reply<Answer>) {
        self.held.lock().unwrap().push((key, reply));
    }
}

/// Two schemas, `a` and `b`, each with a table `orders`, and the databases `other` and `closed`.
fn answer_of(key: &Key) -> Answer {
    let Request::List(kind) = key.request else {
        panic!("only lists are asked")
    };
    // more than one portion of a long list
    if kind == ObjectKind::Sequence {
        let many = (0..150).map(|n| Object {
            kind,
            name: format!("s{n:03}").into(),
            properties: Vec::new(),
        });
        return Answer::Complete(many.collect());
    }
    let names: &[&str] = match kind {
        ObjectKind::Schema => &["a", "b"],
        ObjectKind::Table => &["orders"],
        ObjectKind::Database => &["closed", "other"],
        ObjectKind::Column => &["id", "Total"],
        _ => &[],
    };
    Answer::Complete(
        names
            .iter()
            .map(|name| Object {
                kind,
                name: (*name).into(),
                properties: match *name {
                    "closed" => vec![("connectable".into(), "false".into())],
                    "orders" => vec![("size".into(), "16 kB".into())],
                    "id" => vec![("type".into(), "int4".into())],
                    _ => Vec::new(),
                },
            })
            .collect(),
    )
}

/// Answers everything which is asked, also what an answer leads to.
fn answer_all(cx: &mut TestAppContext, fake: &Fake) {
    loop {
        cx.run_until_parked();
        let held = std::mem::take(&mut *fake.held.lock().unwrap());
        if held.is_empty() {
            return;
        }
        for (key, reply) in held {
            reply(answer_of(&key));
        }
    }
}

/// A workspace with one connection and two scripts.
fn workspace(name: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!("bobr-navigator-{name}-{}", Data::buffer_id()));
    let project = root.join("source/General");
    fs::create_dir_all(project.join(".dbeaver")).unwrap();
    fs::create_dir_all(project.join("Scripts/old")).unwrap();
    fs::write(project.join(".project"), "<projectDescription/>").unwrap();
    fs::write(
        project.join(".dbeaver/data-sources.json"),
        r#"{"connections":{"pg-1":{"provider":"postgresql","driver":"postgres-jdbc",
            "name":"Local","configuration":{"host":"localhost","user":"me","type":"prod"}}}}"#,
    )
    .unwrap();
    fs::write(project.join("Scripts/report.sql"), "select 1").unwrap();
    fs::write(project.join("Scripts/old/a.sql"), "select 2").unwrap();
    fs::write(
        project.join(".dbeaver/project-metadata.json"),
        r#"{"resources":{"Scripts/report.sql":{"default-datasource":"pg-1"}}}"#,
    )
    .unwrap();
    let data = Data::open(root.join("data")).unwrap();
    data.store.import(&root.join("source")).unwrap();
    root
}

fn start(
    cx: &mut TestAppContext,
    name: &str,
) -> (PathBuf, AnyWindowHandle, Entity<MainWindow>, Arc<Fake>) {
    let root = workspace(name);
    let fake = Arc::new(Fake::default());
    cx.update(|cx| {
        bobr_ui::init(cx);
        layout::init(cx);
        navigator::set_backend(fake.clone(), cx);
    });
    let data = Data::open(root.join("data")).unwrap();
    let mut main = None;
    let window = cx.open_window(size(px(1200.), px(800.)), |window, cx| {
        let view = cx.new(|cx| MainWindow::new(data, window, cx));
        main = Some(view.clone());
        gpui_kit::base::Root::new(view, window, cx)
    });
    cx.run_until_parked();
    (root, window.into(), main.unwrap(), fake)
}

fn panel(cx: &mut TestAppContext, view: View) -> Entity<TreePanel> {
    cx.update(|cx| TreePanel::of(view, cx).expect("a panel"))
}

fn update<T>(
    cx: &mut TestAppContext,
    window: AnyWindowHandle,
    panel: &Entity<TreePanel>,
    act: impl FnOnce(&mut TreePanel, &mut gpui_kit::Window, &mut gpui_kit::Context<TreePanel>) -> T,
) -> T {
    let result = cx
        .update_window(window, |_, window, cx| {
            panel.update(cx, |panel, cx| {
                let result = act(panel, window, cx);
                panel.update_rows(cx);
                result
            })
        })
        .unwrap();
    cx.run_until_parked();
    result
}

/// The rows as indented names, notes in brackets.
fn shown(
    cx: &mut TestAppContext,
    window: AnyWindowHandle,
    panel: &Entity<TreePanel>,
) -> Vec<String> {
    update(cx, window, panel, |_, _, _| {});
    cx.update(|cx| {
        panel
            .read(cx)
            .rows()
            .iter()
            .map(|row| {
                let text = match &row.note {
                    Some(Note::Loading) => "(loading)".to_owned(),
                    Some(Note::Empty) => "(empty)".to_owned(),
                    Some(Note::Partial) => "(partial)".to_owned(),
                    Some(Note::More) => "(more)".to_owned(),
                    Some(Note::Error(error)) => format!("({error})"),
                    None => row.name.clone(),
                };
                format!("{}{text}", "  ".repeat(row.depth))
            })
            .collect()
    })
}

fn connection() -> Node {
    Node::Connection {
        project: "General".into(),
        id: "pg-1".into(),
    }
}

fn file(path: &str) -> Node {
    Node::File {
        project: "General".into(),
        path: path.into(),
    }
}

fn connect(cx: &mut TestAppContext) {
    cx.update(|cx| navigator::set_connected(&[("General", "pg-1")], cx));
    cx.run_until_parked();
}

fn press(cx: &mut TestAppContext, window: AnyWindowHandle, keys: &str) {
    cx.simulate_keystrokes(window, keys);
    cx.run_until_parked();
}

#[gpui_kit::test]
fn slow_loading_leaves_the_keys_working_and_the_search_jumps_to_the_exact_schema(
    cx: &mut TestAppContext,
) {
    let (root, window, _, fake) = start(cx, "jump");
    let tree = panel(cx, View::Connections);
    assert_eq!(shown(cx, window, &tree), ["Local"]);
    connect(cx);
    let rows = shown(cx, window, &tree);
    assert_eq!(rows[..2], ["Local", "  Databases"], "{rows:?}");
    assert!(rows.contains(&"  (loading)".to_owned()), "{rows:?}");

    // The answer is still out; the keys go on
    update(cx, window, &tree, |panel, window, cx| {
        panel.reveal(connection(), cx);
        gpui_kit::Focusable::focus_handle(panel, cx).focus(window, cx);
    });
    press(cx, window, "down");
    let cursor = cx.update(|cx| tree.read(cx).tree().cursor.clone());
    assert!(matches!(cursor, Some(Node::Group { .. })), "{cursor:?}");

    answer_all(cx, &fake);
    let rows = shown(cx, window, &tree);
    assert_eq!(rows[..3], ["Local", "  a", "  b"], "{rows:?}");

    // Read the tables of both schemas, then close the tree again
    let schemas: Vec<Node> = cx.update(|cx| {
        tree.read(cx)
            .rows()
            .iter()
            .filter(|row| row.name == "a" || row.name == "b")
            .map(|row| row.node.clone())
            .collect()
    });
    for schema in &schemas {
        let Node::Object { project, id, path } = schema else {
            panic!("a schema")
        };
        let tables = Node::Group {
            project: project.clone(),
            id: id.clone(),
            path: path.clone(),
            kind: ObjectKind::Table,
        };
        update(cx, window, &tree, |panel, window, cx| {
            panel.set_expanded(schema, true, window, cx);
            panel.set_expanded(&tables, true, window, cx);
        });
        answer_all(cx, &fake);
    }
    press(cx, window, "secondary-shift-d");
    assert!(
        cx.update_window(window, |_, window, cx| window.has_active_dialog(cx))
            .unwrap()
    );
    cx.simulate_input(window, "b.orders");
    press(cx, window, "enter");
    let cursor = cx.update(|cx| tree.read(cx).tree().cursor.clone());
    let Some(Node::Object { path, .. }) = cursor else {
        panic!("an object is selected, not {cursor:?}")
    };
    let path: Vec<&str> = path.iter().map(|segment| &*segment.name).collect();
    assert_eq!(path, ["b", "orders"]);

    // A refresh asks again and keeps what was open and selected
    update(cx, window, &tree, |panel, _, cx| {
        panel.reveal(connection(), cx);
        panel.refresh(cx);
    });
    assert!(shown(cx, window, &tree).contains(&"  (loading)".to_owned()));
    answer_all(cx, &fake);
    assert!(shown(cx, window, &tree).contains(&"      orders".to_owned()));
    cx.update(|cx| navigator::set_connected(&[], cx));
    cx.run_until_parked();
    assert_eq!(shown(cx, window, &tree), ["Local"]);
    fs::remove_dir_all(root).unwrap();
}

#[gpui_kit::test]
fn another_database_is_browsed_under_its_name(cx: &mut TestAppContext) {
    let (root, window, _, fake) = start(cx, "database");
    let tree = panel(cx, View::Connections);
    connect(cx);
    answer_all(cx, &fake);
    let databases = Node::Group {
        project: "General".into(),
        id: "pg-1".into(),
        path: Vec::new(),
        kind: ObjectKind::Database,
    };
    update(cx, window, &tree, |panel, window, cx| {
        panel.set_expanded(&databases, true, window, cx);
    });
    answer_all(cx, &fake);
    let node_of = |cx: &mut TestAppContext, name: &str| {
        cx.update(|cx| {
            let rows = tree.read(cx).rows();
            let row = rows.iter().find(|row| row.name == name).expect("a row");
            (row.node.clone(), row.expanded)
        })
    };
    // a database which takes no connections cannot be opened
    assert_eq!(node_of(cx, "closed").1, None);
    let (other, open) = node_of(cx, "other");
    assert_eq!(open, Some(false));
    update(cx, window, &tree, |panel, window, cx| {
        panel.set_expanded(&other, true, window, cx);
    });
    // its schemas are asked under its own path
    let asked: Vec<_> = fake
        .held
        .lock()
        .unwrap()
        .iter()
        .map(|(key, _)| key.path.len())
        .collect();
    assert_eq!(asked, [1]);
    answer_all(cx, &fake);
    let rows = shown(cx, window, &tree);
    let at = rows
        .iter()
        .position(|row| row == "    other")
        .expect("{rows:?}");
    assert_eq!(rows[at + 1..at + 3], ["      a", "      b"], "{rows:?}");
    assert!(rows.contains(&"      Extensions".to_owned()), "{rows:?}");
    assert!(!rows.contains(&"      Roles".to_owned()), "{rows:?}");
    // a schema of the database is below the database, not below the connection
    let schema = cx.update(|cx| {
        let rows = tree.read(cx).rows();
        let at = rows.iter().position(|row| row.name == "other").unwrap();
        rows[at + 1].node.clone()
    });
    assert_eq!(schema.parent(), Some(other));
    fs::remove_dir_all(root).unwrap();
}

#[gpui_kit::test]
fn files_open_move_and_delete_with_their_editors(cx: &mut TestAppContext) {
    let (root, window, _, _) = start(cx, "files");
    let tree = panel(cx, View::Files);
    let rows = shown(cx, window, &tree);
    assert_eq!(
        rows,
        [
            "General",
            "  Bookmarks",
            "  Dashboards",
            "  Diagrams",
            "  Scripts",
            "    old",
            "    report.sql",
        ]
    );
    let linked = cx.update(|cx| {
        let row = tree.read(cx).rows().iter().find(|r| r.name == "report.sql");
        row.unwrap().detail.clone()
    });
    assert_eq!(linked, "Local");

    update(cx, window, &tree, |panel, window, cx| {
        panel.reveal(file("Scripts/report.sql"), cx);
        gpui_kit::Focusable::focus_handle(panel, cx).focus(window, cx);
    });
    press(cx, window, "enter");
    let editors = cx.update(sources);
    assert_eq!(editors, [script("Scripts/report.sql")]);

    // The new name is there at once, and the editor and the link follow
    update(cx, window, &tree, |panel, _, cx| {
        panel
            .move_file("General", "Scripts/report.sql", "Scripts/sales.sql", cx)
            .unwrap();
    });
    assert!(shown(cx, window, &tree).contains(&"    sales.sql".to_owned()));
    let editors = cx.update(sources);
    assert_eq!(editors, [script("Scripts/sales.sql")]);
    assert_eq!(
        Data::open(root.join("data"))
            .unwrap()
            .connection_of("General", "Scripts/sales.sql"),
        Some("Local".into())
    );

    // Deleting a folder shows its files first; nothing happens until it is confirmed
    let folder = Node::Dir {
        project: "General".into(),
        path: "Scripts/old".into(),
    };
    update(cx, window, &tree, |panel, window, cx| {
        panel.reveal(folder, cx);
        gpui_kit::Focusable::focus_handle(panel, cx).focus(window, cx);
    });
    assert_eq!(
        cx.update(|cx| tree.read(cx).delete_preview(cx)),
        ["General/Scripts/old/a.sql"]
    );
    press(cx, window, "delete");
    press(cx, window, "escape");
    assert!(
        root.join("data/workspace/projects/General/Scripts/old/a.sql")
            .exists()
    );
    update(cx, window, &tree, |panel, _, cx| panel.delete_selected(cx));
    assert!(
        !root
            .join("data/workspace/projects/General/Scripts/old")
            .exists()
    );
    assert!(
        root.join("data/workspace/trash/General/Scripts/old/a.sql")
            .exists()
    );
    fs::remove_dir_all(root).unwrap();
}

fn sources(cx: &mut gpui_kit::App) -> Vec<Source> {
    MainWindow::editors(cx)
        .iter()
        .map(|editor| editor.read(cx).source().clone())
        .collect()
}

fn script(path: &str) -> Source {
    Source::Script {
        project: "General".into(),
        path: path.into(),
    }
}

#[gpui_kit::test]
fn the_link_follows_the_editor_only_and_filter_and_favorites_narrow(cx: &mut TestAppContext) {
    let (root, window, main, _) = start(cx, "link");
    let tree = panel(cx, View::Files);
    update(cx, window, &tree, |panel, _, cx| panel.set_linked(true, cx));
    cx.update_window(window, |_, window, cx| {
        main.update(cx, |main, cx| {
            main.open(script("Scripts/old/a.sql"), window, cx)
        });
    })
    .unwrap();
    cx.run_until_parked();
    assert_eq!(
        cx.update(|cx| tree.read(cx).tree().cursor.clone()),
        Some(file("Scripts/old/a.sql"))
    );

    // Another selection stays through a refresh while the editor is the same
    update(cx, window, &tree, |panel, _, cx| {
        panel.reveal(file("Scripts/report.sql"), cx);
        panel.refresh(cx);
    });
    assert_eq!(
        cx.update(|cx| tree.read(cx).tree().cursor.clone()),
        Some(file("Scripts/report.sql"))
    );

    update(cx, window, &tree, |panel, _, cx| panel.toggle_favorite(cx));
    let favorites = fs::read_to_string(root.join("data/favorites.json")).unwrap();
    assert!(favorites.contains("report.sql"), "{favorites}");
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn every_open_connection_stays_connected_until_it_is_closed() {
    let mut catalogs = Catalogs::default();
    let (a, b) = (
        ("P".to_owned(), "a".to_owned()),
        ("P".to_owned(), "b".to_owned()),
    );
    let open =
        |all: &[(&(String, String), u64)]| all.iter().map(|(p, g)| ((*p).clone(), *g)).collect();
    assert_eq!(
        catalogs.set_open(open(&[(&a, 1)])),
        std::slice::from_ref(&a)
    );
    assert_eq!(
        catalogs.set_open(open(&[(&a, 1), (&b, 2)])),
        std::slice::from_ref(&b)
    );
    assert!(catalogs.connected("P", "a") && catalogs.connected("P", "b"));
    // A new generation is a new connection
    assert_eq!(
        catalogs.set_open(open(&[(&a, 3)])),
        std::slice::from_ref(&a)
    );
    assert!(!catalogs.connected("P", "b"));
}

#[gpui_kit::test]
fn folders_and_object_filters_are_changed_from_the_tree(cx: &mut TestAppContext) {
    let (root, window, _, fake) = start(cx, "folders");
    let tree = panel(cx, View::Connections);
    update(cx, window, &tree, |panel, window, cx| {
        panel.add_folder("General", "", "work", cx);
        panel.add_folder("General", "work", "new", cx);
        panel.move_folder("General", "work", "team", cx);
        let open = Node::ConnectionFolder {
            project: "General".into(),
            folder: "team".into(),
        };
        panel.set_expanded(&open, true, window, cx);
    });
    assert_eq!(shown(cx, window, &tree), ["team", "  new", "Local"]);
    update(cx, window, &tree, |panel, _, cx| {
        panel.remove_folder("General", "team", cx);
    });
    assert_eq!(shown(cx, window, &tree), ["Local"]);

    connect(cx);
    shown(cx, window, &tree);
    answer_all(cx, &fake);
    let rows = shown(cx, window, &tree);
    assert!(
        rows.contains(&"  a".to_owned()) && rows.contains(&"  b".to_owned()),
        "{rows:?}"
    );
    let schemas = List {
        project: "General".into(),
        id: "pg-1".into(),
        path: Vec::new(),
        kind: ObjectKind::Schema,
    };
    update(cx, window, &tree, |panel, _, cx| {
        panel.set_filter(&schemas, Vec::new(), vec!["b*".into()], cx);
    });
    let rows = shown(cx, window, &tree);
    assert!(
        rows.contains(&"  a".to_owned()) && !rows.contains(&"  b".to_owned()),
        "{rows:?}"
    );
    // it is kept with the connection
    let state = Data::open(root.join("data"))
        .unwrap()
        .store
        .state()
        .unwrap();
    let filter = &state["projects"]["General"]["profiles"]["pg-1"]["filters"][0];
    assert_eq!(filter["exclude"][0], "b*", "{state}");
}

#[gpui_kit::test]
fn the_simple_view_shows_objects_without_folders(cx: &mut TestAppContext) {
    let (root, window, _, fake) = start(cx, "simple");
    let data = Data::open(root.join("data")).unwrap();
    data.store
        .edit_projects(|projects| {
            let profile = &mut projects["General"]["profiles"]["pg-1"];
            profile["navigator-hide-folders"] = true.into();
            profile["navigator-show-only-entities"] = true.into();
        })
        .unwrap();
    let tree = panel(cx, View::Connections);
    connect(cx);
    shown(cx, window, &tree);
    answer_all(cx, &fake);
    let rows = shown(cx, window, &tree);
    assert!(
        rows.contains(&"  a".to_owned()) && rows.contains(&"  other".to_owned()),
        "{rows:?}"
    );
    assert!(
        !rows
            .iter()
            .any(|row| row.trim() == "Databases" || row.trim() == "Roles"),
        "{rows:?}"
    );
}

#[gpui_kit::test]
fn projects_and_files_are_made_bound_and_copied_from_the_tree(cx: &mut TestAppContext) {
    let (root, window, _, _) = start(cx, "projects");
    let tree = panel(cx, View::Files);
    let projects = root.join("data/workspace/projects");
    update(cx, window, &tree, |panel, window, cx| {
        panel.new_project("Work", cx);
        panel.new_file_folder("Work", "Scripts", "reports", cx);
        panel.new_file("Work", "Scripts/reports", "year", window, cx);
        panel.new_file_folder("Work", "", "notes", cx);
    });
    let rows = shown(cx, window, &tree);
    // An empty folder is shown, and so is the new script in its folder
    assert!(rows.contains(&"  notes".to_owned()), "{rows:?}");
    assert!(rows.contains(&"      year.sql".to_owned()), "{rows:?}");
    assert!(cx.update(sources).contains(&Source::Script {
        project: "Work".into(),
        path: "Scripts/reports/year.sql".into(),
    }));

    let outside = root.join("in.sql");
    fs::write(&outside, "select 3").unwrap();
    let copy = root.join("out.sql");
    update(cx, window, &tree, |panel, _, cx| {
        panel.load_files("General", "Scripts", std::slice::from_ref(&outside), cx);
        // A taken name is not replaced
        fs::write(&outside, "select 4").unwrap();
        panel.load_files("General", "Scripts", std::slice::from_ref(&outside), cx);
        panel.save_copy("General", "Scripts/in.sql", &copy, cx);
        panel.bind_file("General", "Scripts/in.sql", Some("pg-1"), cx);
    });
    assert_eq!(fs::read_to_string(&copy).unwrap(), "select 3");
    assert_eq!(
        fs::read_to_string(projects.join("General/Scripts/in.sql")).unwrap(),
        "select 3"
    );
    let data = || Data::open(root.join("data")).unwrap();
    assert_eq!(
        data().connection_of("General", "Scripts/in.sql"),
        Some("Local".into())
    );
    update(cx, window, &tree, |panel, _, cx| {
        panel.bind_file("General", "Scripts/in.sql", None, cx);
    });
    assert_eq!(data().connection_of("General", "Scripts/in.sql"), None);

    assert_eq!(data().default_project(), Some("General".into()));
    update(cx, window, &tree, |panel, _, cx| {
        panel.reveal(Node::Project("Work".into()), cx);
        panel.set_active_project(cx);
    });
    assert_eq!(data().default_project(), Some("Work".into()));
    fs::remove_dir_all(root).unwrap();
}

#[gpui_kit::test]
fn commands_on_the_selected_rows_filter_copy_and_move(cx: &mut TestAppContext) {
    let (root, window, _, fake) = start(cx, "selected");
    let tree = panel(cx, View::Connections);
    connect(cx);
    shown(cx, window, &tree);
    answer_all(cx, &fake);
    let schema = |name: &str| Node::Object {
        project: "General".into(),
        id: "pg-1".into(),
        path: vec![Segment::new(ObjectKind::Schema, name)],
    };

    update(cx, window, &tree, |panel, _, cx| {
        panel.reveal(schema("b"), cx);
        assert_eq!(panel.selected_names(true), "b");
        panel.filter_selected(true, cx);
    });
    let rows = shown(cx, window, &tree);
    assert!(
        rows.contains(&"  a".to_owned()) && !rows.contains(&"  b".to_owned()),
        "{rows:?}"
    );
    update(cx, window, &tree, |panel, _, cx| {
        panel.reveal(connection(), cx);
        panel.clear_filter(cx);
    });
    assert!(shown(cx, window, &tree).contains(&"  b".to_owned()));

    // A connection dropped on a folder goes into it, and back when dropped on the project
    update(cx, window, &tree, |panel, window, cx| {
        panel.add_folder("General", "", "work", cx);
        let work = Node::ConnectionFolder {
            project: "General".into(),
            folder: "work".into(),
        };
        panel.drop_row(&connection(), &work, window, cx);
        panel.set_expanded(&work, true, window, cx);
    });
    let rows = shown(cx, window, &tree);
    assert_eq!(rows[..2], ["work", "  Local"], "{rows:?}");
    update(cx, window, &tree, |panel, window, cx| {
        panel.drop_row(&connection(), &Node::Project("General".into()), window, cx);
    });
    assert_eq!(
        shown(cx, window, &tree)[..3],
        ["work", "  (empty)", "Local"]
    );

    // A column becomes the list of a new index, quoted as a statement needs it
    let column = Node::Object {
        project: "General".into(),
        id: "pg-1".into(),
        path: vec![
            Segment::new(ObjectKind::Schema, "a"),
            Segment::new(ObjectKind::Table, "orders"),
            Segment::new(ObjectKind::Column, "Total"),
        ],
    };
    update(cx, window, &tree, |panel, _, cx| {
        assert_eq!(panel.selected_columns(), None);
        panel.reveal(column, cx);
    });
    shown(cx, window, &tree);
    answer_all(cx, &fake);
    update(cx, window, &tree, |panel, _, _| {
        let columns = panel.selected_columns().map(|(_, text)| text);
        assert_eq!(columns, Some("\"Total\"".to_owned()));
        assert_eq!(panel.selected_names(true), "a.orders.\"Total\"");
    });

    // The text of the filter can be compared with one kind of rows only
    let data = Data::open(root.join("data")).unwrap();
    let snapshot = Snapshot::read(&data);
    for (filtered, found) in [(Filtered::Connections, true), (Filtered::Containers, false)] {
        let filter = Tree {
            filter: "loc".into(),
            filtered,
            ..Tree::default()
        };
        let (rows, _) = filter.rows(
            View::Connections,
            &snapshot,
            &Catalogs::default(),
            &Default::default(),
        );
        assert_eq!(rows.iter().any(|row| row.name == "Local"), found);
    }

    // A file dropped on a folder of files moves there
    let files = panel(cx, View::Files);
    update(cx, window, &files, |panel, window, cx| {
        let folder = Node::Dir {
            project: "General".into(),
            path: "Scripts/old".into(),
        };
        panel.drop_row(&file("Scripts/report.sql"), &folder, window, cx);
        // a folder does not go into itself
        panel.drop_row(&folder, &folder, window, cx);
    });
    assert!(
        root.join("data/workspace/projects/General/Scripts/old/report.sql")
            .exists()
    );
    fs::remove_dir_all(root).unwrap();
}

#[gpui_kit::test]
fn preferences_toggles_and_paste_change_the_tree(cx: &mut TestAppContext) {
    let (root, window, _, fake) = start(cx, "preferences");
    let data = || Data::open(root.join("data")).unwrap();
    let tree = panel(cx, View::Connections);
    let detail = |cx: &mut TestAppContext, name: &str| {
        cx.update(|cx| {
            let rows = tree.read(cx).rows();
            rows.iter()
                .find(|r| r.name == name)
                .map(|r| r.detail.clone())
        })
    };
    // The host is shown next to the connection by default
    assert_eq!(detail(cx, "Local"), Some("localhost".into()));
    let mut values = data().values();
    values.set(
        &Scope::Global,
        "navigator.show.connection.host",
        Some(false.into()),
    );
    data().save_values(values).unwrap();
    update(cx, window, &tree, |_, _, _| {});
    assert_eq!(detail(cx, "Local"), Some(String::new()));

    update(cx, window, &tree, |panel, _, cx| panel.toggle_connected(cx));
    assert_eq!(shown(cx, window, &tree), Vec::<String>::new());
    update(cx, window, &tree, |panel, _, cx| panel.toggle_connected(cx));

    // A switched off filter keeps its masks and hides nothing
    connect(cx);
    shown(cx, window, &tree);
    answer_all(cx, &fake);
    let schemas = List {
        project: "General".into(),
        id: "pg-1".into(),
        path: Vec::new(),
        kind: ObjectKind::Schema,
    };
    update(cx, window, &tree, |panel, _, cx| {
        panel.set_filter(&schemas, Vec::new(), vec!["b".into()], cx);
        panel.reveal(connection(), cx);
        panel.toggle_filter(cx);
    });
    assert!(shown(cx, window, &tree).contains(&"  b".to_owned()));
    update(cx, window, &tree, |panel, _, cx| panel.toggle_filter(cx));
    assert!(!shown(cx, window, &tree).contains(&"  b".to_owned()));

    update(cx, window, &tree, |panel, _, cx| {
        panel.set_simple_view(true, cx);
    });
    let state = data().store.state().unwrap();
    let profile = &state["projects"]["General"]["profiles"]["pg-1"];
    assert_eq!(profile["navigator-hide-folders"], true, "{state}");

    update(cx, window, &tree, |panel, _, cx| {
        panel.reveal(connection(), cx);
        panel.copy_names(false, cx);
        panel.paste(cx);
        panel.paste(cx);
    });
    let rows = shown(cx, window, &tree);
    assert!(
        rows.contains(&"Local 2".to_owned()) && rows.contains(&"Local 3".to_owned()),
        "{rows:?}"
    );

    let files = panel(cx, View::Files);
    update(cx, window, &files, |panel, _, cx| {
        panel.reveal(file("Scripts/report.sql"), cx);
        panel.copy_names(false, cx);
        panel.paste(cx);
        panel.expand_all(cx);
    });
    let rows = shown(cx, window, &files);
    assert!(rows.contains(&"    report 2.sql".to_owned()), "{rows:?}");
    assert!(rows.contains(&"      a.sql".to_owned()), "{rows:?}");
    fs::remove_dir_all(root).unwrap();
}

#[gpui_kit::test]
fn linked_files_are_read_in_place_and_only_the_link_is_deleted(cx: &mut TestAppContext) {
    let (root, window, _, _) = start(cx, "linked");
    let tree = panel(cx, View::Files);
    let outside = root.join("outside");
    fs::create_dir_all(&outside).unwrap();
    fs::write(outside.join("far.sql"), "select 5").unwrap();
    let link = Node::Dir {
        project: "General".into(),
        path: "Scripts/outside".into(),
    };
    update(cx, window, &tree, |panel, _, cx| {
        panel.link_resource("General", "Scripts", &outside, cx);
        panel.expand_all(cx);
    });
    let rows = shown(cx, window, &tree);
    assert!(rows.contains(&"      far.sql".to_owned()), "{rows:?}");
    let store = Data::open(root.join("data")).unwrap().store;
    let (content, _) = store
        .read_script("General", "Scripts/outside/far.sql")
        .unwrap();
    assert_eq!(content, b"select 5");
    // Nothing behind the link is deleted from the tree
    assert!(
        store
            .delete("General", "Scripts/outside/far.sql", true)
            .is_err()
    );

    update(cx, window, &tree, |panel, _, cx| {
        panel.reveal(link, cx);
        assert_eq!(
            panel.delete_preview(cx),
            ["General/Scripts/outside (only the link is removed)"]
        );
        panel.delete_selected(cx);
    });
    assert!(outside.join("far.sql").exists());
    let rows = shown(cx, window, &tree);
    assert!(!rows.iter().any(|row| row.contains("outside")), "{rows:?}");
    fs::remove_dir_all(root).unwrap();
}

#[gpui_kit::test]
fn the_other_navigator_preferences_are_read_and_used(cx: &mut TestAppContext) {
    let (root, window, _, fake) = start(cx, "more-preferences");
    let data = || Data::open(root.join("data")).unwrap();
    let set = |settings: &[(&str, serde_json::Value)]| {
        let mut values = data().values();
        for (key, value) in settings {
            values.set(&Scope::Global, key, Some(value.clone()));
        }
        data().save_values(values).unwrap();
    };
    // the defaults
    let options = Options::read(&data());
    assert!(options.statistics && options.node_actions && options.placeholders);
    assert!(options.localize_folders && options.object_tips && options.sql_preview);
    assert!(!options.file_tooltips && !options.table_grid);
    assert!(!options.sync_editor && !options.refresh_editors);
    assert_eq!((options.fetch_size, options.restore_depth), (5000, 0));
    for key in [
        "navigator.show.node.actions",
        "navigator.localize.folder.names",
        "navigator.editor.show.preview",
    ] {
        set(&[(key, false.into())]);
    }
    for key in [
        "navigator.show.contents.tooltips",
        "navigator.editor.show.table.grid",
        "navigator.sync.editor.datasource",
        "navigator.refresh.editor.open",
    ] {
        set(&[(key, true.into())]);
    }
    let options = Options::read(&data());
    assert!(!options.node_actions && !options.localize_folders && !options.sql_preview);
    assert!(options.file_tooltips && options.table_grid);
    assert!(options.sync_editor && options.refresh_editors);

    // The size of a table stands next to it
    let tree = panel(cx, View::Connections);
    let detail = |cx: &mut TestAppContext, name: &str| {
        cx.update(|cx| {
            let rows = tree.read(cx).rows();
            rows.iter()
                .find(|r| r.name == name)
                .map(|r| r.detail.clone())
        })
    };
    connect(cx);
    shown(cx, window, &tree);
    answer_all(cx, &fake);
    let table = Node::Object {
        project: "General".into(),
        id: "pg-1".into(),
        path: vec![
            Segment::new(ObjectKind::Schema, "a"),
            Segment::new(ObjectKind::Table, "orders"),
        ],
    };
    update(cx, window, &tree, |panel, _, cx| {
        panel.reveal(table.clone(), cx)
    });
    answer_all(cx, &fake);
    shown(cx, window, &tree);
    assert_eq!(detail(cx, "orders"), Some("16 kB".into()));
    set(&[("navigator.show.statistics.info", false.into())]);
    update(cx, window, &tree, |_, _, _| {});
    assert_eq!(detail(cx, "orders"), Some(String::new()));

    // A long list is cut and shown portion by portion
    set(&[("navigator.long.list.fetch.size", 100.into())]);
    let sequences = Node::Group {
        project: "General".into(),
        id: "pg-1".into(),
        path: vec![Segment::new(ObjectKind::Schema, "a")],
        kind: ObjectKind::Sequence,
    };
    update(cx, window, &tree, |panel, window, cx| {
        panel.reveal(sequences.clone(), cx);
        panel.set_expanded(&sequences, true, window, cx);
    });
    answer_all(cx, &fake);
    let rows = shown(cx, window, &tree);
    assert!(rows.iter().any(|row| row.ends_with("(more)")), "{rows:?}");
    assert!(!rows.iter().any(|row| row.ends_with("s100")), "{rows:?}");
    update(cx, window, &tree, |panel, _, cx| {
        panel.show_more(&sequences, cx);
    });
    let rows = shown(cx, window, &tree);
    assert!(rows.iter().any(|row| row.ends_with("s149")), "{rows:?}");
    assert!(!rows.iter().any(|row| row.ends_with("(more)")), "{rows:?}");

    // Empty folders of the project are hidden
    let files = panel(cx, View::Files);
    assert!(
        shown(cx, window, &files)
            .iter()
            .any(|r| r.trim() == "Dashboards")
    );
    set(&[("navigator.show.folder.placeholders", false.into())]);
    let rows = shown(cx, window, &files);
    assert!(rows.iter().any(|r| r.trim() == "Scripts"), "{rows:?}");
    assert!(!rows.iter().any(|r| r.trim() == "Dashboards"), "{rows:?}");

    // What was open is open again in a new window
    set(&[("navigator.restore.state.depth", 5.into())]);
    update(cx, window, &files, |panel, _, cx| panel.expand_all(cx));
    let stored = fs::read_to_string(root.join("data/navigator-expanded.json")).unwrap();
    assert!(stored.contains("Scripts/old"), "{stored}");
    let mut main = None;
    cx.open_window(size(px(1200.), px(800.)), |window, cx| {
        let view = cx.new(|cx| MainWindow::new(data(), window, cx));
        main = Some(view.clone());
        gpui_kit::base::Root::new(view, window, cx)
    });
    cx.run_until_parked();
    let again = panel(cx, View::Files);
    let open = cx.update(|cx| again.read(cx).tree().expanded.len());
    assert!(open > 0);
    fs::remove_dir_all(root).unwrap();
}
