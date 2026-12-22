//! The properties window of BOBR-127, with a source which is not a database.

use std::sync::{Arc, Mutex};

use bobr_catalog::{Answer, Object, ObjectKind, Request, Segment};
use bobr_core::{Error, ErrorCode};
use bobr_ui::layout::{self, MainWindow, data::Data};
use bobr_ui::objects::{Content, ObjectRef, ObjectView, Page, Sheet, Source, key_columns};
use gpui_kit::prelude::*;
use gpui_kit::{Entity, TestAppContext, px, size};

fn object(name: &str, kind: ObjectKind, properties: &[(&str, &str)]) -> Object {
    Object {
        kind,
        name: name.into(),
        properties: properties
            .iter()
            .map(|(name, value)| ((*name).into(), (*value).into()))
            .collect(),
    }
}

fn table() -> ObjectRef {
    ObjectRef::new(ObjectKind::Table, "public", "orders")
}

/// Answers like a session without the right to see the rights, and remembers what was asked.
#[derive(Default)]
struct Fake {
    asked: Mutex<Vec<(Vec<String>, Request)>>,
    scripts: Mutex<u32>,
}

impl Source for Fake {
    fn load(&self, path: Vec<Segment>, request: Request) -> Answer {
        let names = path
            .iter()
            .map(|segment| segment.name.to_string())
            .collect();
        self.asked.lock().unwrap().push((names, request.clone()));
        match request {
            Request::Named(kind, name) => Answer::Complete(vec![object(
                &name,
                kind,
                &[("owner", "ann"), ("comment", "All orders")],
            )]),
            Request::List(ObjectKind::Column) => Answer::Complete(vec![
                object("id", ObjectKind::Column, &[("type", "integer")]),
                object("note", ObjectKind::Column, &[("type", "text")]),
            ]),
            Request::List(ObjectKind::Key) => Answer::Complete(vec![object(
                "orders_pkey",
                ObjectKind::Key,
                &[("definition", "PRIMARY KEY (id)")],
            )]),
            Request::List(ObjectKind::Privilege) => {
                Answer::Denied(Error::new(ErrorCode::Database, "permission denied"))
            }
            Request::List(_) => Answer::Complete(Vec::new()),
        }
    }

    fn ddl(&self, _: &ObjectRef) -> Result<String, Error> {
        *self.scripts.lock().unwrap() += 1;
        Ok("CREATE TABLE public.orders (\n    id integer\n);\n".to_owned())
    }
}

#[test]
fn a_sheet_has_every_property_of_its_objects() {
    let sheet = Sheet::new(&[
        object("a", ObjectKind::Column, &[("type", "integer")]),
        object(
            "b",
            ObjectKind::Column,
            &[("type", "text"), ("comment", "c")],
        ),
    ]);
    assert_eq!(sheet.columns, ["name", "type", "comment"]);
    assert_eq!(sheet.rows, [["a", "integer", ""], ["b", "text", "c"]]);
}

#[test]
fn a_refusal_and_an_empty_list_stay_different() {
    let denied = Answer::Denied(Error::new(ErrorCode::Database, "no"));
    assert!(matches!(
        Content::of(Page::Privileges, denied),
        Content::Denied(_)
    ));
    assert_eq!(
        Content::of(Page::Privileges, Answer::Complete(Vec::new())),
        Content::Empty
    );
    assert!(matches!(
        Content::of(Page::Keys, Answer::Partial(Vec::new())),
        Content::Rows { partial: true, .. }
    ));
}

#[test]
fn the_primary_key_of_a_definition() {
    assert_eq!(key_columns("PRIMARY KEY (id)"), ["id"]);
    assert_eq!(
        key_columns(r#"PRIMARY KEY (a, "B, ""c"")") INCLUDE (d)"#),
        ["a", r#"B, "c")"#]
    );
    assert!(key_columns("UNIQUE (id)").is_empty());
}

#[test]
fn every_request_names_the_schema_of_the_object() {
    for page in Page::of(ObjectKind::Table) {
        if let Some((path, _)) = page.request(&table()) {
            assert_eq!(&*path[0].name, "public");
        }
    }
}

fn open(
    cx: &mut TestAppContext,
    source: &Arc<Fake>,
) -> (gpui_kit::AnyWindowHandle, Entity<ObjectView>) {
    let mut view = None;
    let window = cx.open_window(size(px(900.), px(600.)), |window, cx| {
        let new = cx.new(|cx| ObjectView::new(table(), source.clone(), window, cx));
        view = Some(new.clone());
        gpui_kit::base::Root::new(new, window, cx)
    });
    cx.run_until_parked();
    (window.into(), view.unwrap())
}

fn show(
    cx: &mut TestAppContext,
    window: gpui_kit::AnyWindowHandle,
    view: &Entity<ObjectView>,
    page: Page,
) -> Content {
    cx.update_window(window, |_, window, cx| {
        view.update(cx, |view, cx| view.show(page, window, cx));
    })
    .unwrap();
    cx.run_until_parked();
    cx.update(|cx| view.read(cx).content().clone())
}

#[gpui_kit::test]
fn pages_are_read_when_shown_and_again_after_refresh(cx: &mut TestAppContext) {
    cx.update(bobr_ui::init);
    let source = Arc::new(Fake::default());
    let (window, view) = open(cx, &source);
    assert_eq!(source.asked.lock().unwrap().len(), 1, "only the first page");
    let Content::Rows { sheet, .. } = cx.update(|cx| view.read(cx).content().clone()) else {
        panic!("the properties");
    };
    assert_eq!(sheet.rows[1], ["owner", "ann"]);

    assert!(matches!(
        show(cx, window, &view, Page::Columns),
        Content::Rows { .. }
    ));
    assert!(matches!(
        show(cx, window, &view, Page::Privileges),
        Content::Denied(_)
    ));
    assert_eq!(show(cx, window, &view, Page::Triggers), Content::Empty);
    assert_eq!(
        show(cx, window, &view, Page::Dependencies),
        Content::Unsupported
    );
    assert_eq!(*source.scripts.lock().unwrap(), 0);
    assert!(matches!(
        show(cx, window, &view, Page::Ddl),
        Content::Script(_)
    ));

    let before = source.asked.lock().unwrap().len();
    show(cx, window, &view, Page::Columns);
    assert_eq!(source.asked.lock().unwrap().len(), before, "kept");
    cx.update_window(window, |_, window, cx| {
        view.update(cx, |view, cx| view.refresh(window, cx));
    })
    .unwrap();
    cx.run_until_parked();
    assert!(source.asked.lock().unwrap().len() > before);

    // the same object opens on the page it was left on
    let (_, again) = open(cx, &source);
    assert_eq!(cx.update(|cx| again.read(cx).page()), Page::Columns);
}

#[gpui_kit::test]
fn the_main_window_opens_one_tab_for_an_object(cx: &mut TestAppContext) {
    cx.update(|cx| {
        bobr_ui::init(cx);
        layout::init(cx);
    });
    let root = std::env::temp_dir().join(format!("bobr-objects-{}", Data::buffer_id()));
    let data = Data::open(&root).unwrap();
    let mut main = None;
    let window = cx.open_window(size(px(1200.), px(800.)), |window, cx| {
        let view = cx.new(|cx| MainWindow::new(data, window, cx));
        main = Some(view.clone());
        gpui_kit::base::Root::new(view, window, cx)
    });
    cx.run_until_parked();
    let main = main.unwrap();
    let source = Arc::new(Fake::default());
    let mut panels = Vec::new();
    for _ in 0..2 {
        let panel = cx
            .update_window(window.into(), |_, window, cx| {
                main.update(cx, |main, cx| {
                    main.open_object(table(), source.clone(), window, cx)
                })
            })
            .unwrap();
        cx.run_until_parked();
        panels.push(panel);
    }
    assert_eq!(panels[0], panels[1]);
    _ = std::fs::remove_dir_all(root);
}
