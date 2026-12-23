//! The properties window of BOBR-127, with a source which is not a database.

use std::sync::{Arc, Mutex};

use bobr_catalog::compare::{Column, Name, Schema as Snapshot, Table};
use bobr_catalog::{Answer, Object, ObjectKind, Request, Segment};
use bobr_core::{Error, ErrorCode};
use bobr_ui::connection;
use bobr_ui::layout::{self, MainWindow, data::Data};
use bobr_ui::objects::{
    Action, Content, Matrix, ObjectRef, ObjectView, Page, Sheet, Source, compare, create,
    key_columns, source_text, statement,
};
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
    applied: Mutex<Vec<String>>,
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
                &[
                    ("type", "TABLE"),
                    ("owner", "ann"),
                    ("comment", "All orders"),
                ],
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

    fn snapshot(&self, schema: &str) -> Result<Snapshot, Error> {
        self.asked
            .lock()
            .unwrap()
            .push((vec![schema.to_owned()], Request::List(ObjectKind::Schema)));
        Ok(both())
    }

    fn apply(&self, sql: &str) -> Result<(), Error> {
        self.applied.lock().unwrap().push(sql.to_owned());
        if sql.contains("nobody") {
            return Err(Error::new(ErrorCode::Database, "role does not exist"));
        }
        Ok(())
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
    assert_eq!(sheet.rows[2], ["owner", "ann"]);

    assert!(matches!(
        show(cx, window, &view, Page::Columns),
        Content::Rows { .. }
    ));
    assert!(matches!(
        show(cx, window, &view, Page::Privileges),
        Content::Denied(_)
    ));
    assert_eq!(show(cx, window, &view, Page::Triggers), Content::Empty);
    // the fake snapshot has nothing which reads this table: still not called empty
    assert!(matches!(
        show(cx, window, &view, Page::Dependencies),
        Content::Rows { partial: true, .. }
    ));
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

#[test]
fn statements_stay_in_the_schema_and_quote_every_name() {
    let object = ObjectRef::new(ObjectKind::Table, "a\"b", "t; drop table x");
    let text = |action, fields: &[&str]| {
        let fields: Vec<String> = fields.iter().map(|field| (*field).to_owned()).collect();
        statement(&object, "TABLE", action, &fields)
    };
    let target = r#""a""b"."t; drop table x""#;
    assert_eq!(
        text(Action::Drop, &[]).unwrap(),
        format!("DROP TABLE {target}")
    );
    assert_eq!(
        text(Action::Rename, &["n\"ew"]).unwrap(),
        format!("ALTER TABLE {target} RENAME TO \"n\"\"ew\"")
    );
    assert_eq!(
        text(Action::Comment, &["it's"]).unwrap(),
        format!("COMMENT ON TABLE {target} IS E'it''s'")
    );
    assert_eq!(
        text(Action::Comment, &[""]).unwrap(),
        format!("COMMENT ON TABLE {target} IS NULL")
    );
    assert_eq!(
        text(Action::Grant, &["select", "ann\" , bob"]).unwrap(),
        format!("GRANT SELECT ON TABLE {target} TO \"ann\"\" , bob\"")
    );
    assert_eq!(
        text(Action::Revoke, &["SELECT", "public"]).unwrap(),
        format!("REVOKE SELECT ON TABLE {target} FROM PUBLIC")
    );
    assert!(text(Action::Grant, &["all; drop", "ann"]).is_err());
    assert!(text(Action::AddColumn, &["c", "int; drop table x"]).is_err());
    assert!(text(Action::Rename, &[" "]).is_err());
    let view = ObjectRef::new(ObjectKind::View, "s", "v");
    assert_eq!(
        statement(&view, "MATERIALIZED VIEW", Action::Drop, &[]).unwrap(),
        r#"DROP MATERIALIZED VIEW "s"."v""#
    );
    // the kind of a view is not guessed
    assert!(statement(&view, "", Action::Drop, &[]).is_err());
}

#[test]
fn roles_and_server_objects_are_changed_by_their_own_names() {
    let role = ObjectRef::new(ObjectKind::Role, "", "ann\"");
    let change = |object: &ObjectRef, action, fields: &[&str]| {
        let fields: Vec<String> = fields.iter().map(|field| (*field).to_owned()).collect();
        statement(object, "", action, &fields)
    };
    assert_eq!(
        change(&role, Action::Attributes, &["login  createdb"]).unwrap(),
        r#"ALTER ROLE "ann""" WITH LOGIN CREATEDB"#
    );
    assert!(change(&role, Action::Attributes, &["SUPERUSER; drop role x"]).is_err());
    assert_eq!(
        change(&role, Action::Join, &["staff"]).unwrap(),
        r#"GRANT "staff" TO "ann""""#
    );
    assert_eq!(
        change(&role, Action::Password, &["a'b"]).unwrap(),
        r#"ALTER ROLE "ann""" PASSWORD E'a''b'"#
    );
    let schema = ObjectRef::new(ObjectKind::Schema, "", "s");
    assert_eq!(
        change(&schema, Action::Grant, &["usage", "ann"]).unwrap(),
        r#"GRANT USAGE ON SCHEMA "s" TO "ann""#
    );
    assert!(change(&schema, Action::Grant, &["select", "ann"]).is_err());
    let server = ObjectRef::new(ObjectKind::ForeignServer, "wrapper", "far");
    assert_eq!(
        change(&server, Action::Drop, &[]).unwrap(),
        r#"DROP SERVER "far""#
    );
}

#[test]
fn a_new_object_is_one_statement() {
    use ObjectKind::*;
    let make = |kind, schema: &str, values: &[&str]| {
        let values: Vec<String> = values.iter().map(|value| (*value).to_owned()).collect();
        create::statement(kind, schema, "orders", &values)
    };
    assert_eq!(
        make(Role, "", &["ann", "p'w", "login", "a, b"]).unwrap(),
        r#"CREATE ROLE "ann" PASSWORD E'p''w' LOGIN IN ROLE "a", "b""#
    );
    assert_eq!(
        make(Schema, "", &["s", ""]).unwrap(),
        r#"CREATE SCHEMA "s""#
    );
    assert_eq!(
        make(Database, "", &["d", "ann"]).unwrap(),
        r#"CREATE DATABASE "d" OWNER "ann""#
    );
    assert_eq!(
        make(Table, "s", &["t", "id int primary key"]).unwrap(),
        r#"CREATE TABLE "s"."t" (id int primary key)"#
    );
    assert_eq!(
        make(View, "s", &["v", "select 1 as a"]).unwrap(),
        r#"CREATE VIEW "s"."v" AS select 1 as a"#
    );
    assert!(make(View, "s", &["v", "delete from t"]).is_err());
    assert!(make(Table, "s", &["t", "a int); drop table x; --"]).is_err());
    assert!(make(Sequence, "s", &[" "]).is_err());
    assert!(!create::creatable(Column));
}

#[gpui_kit::test]
fn the_dialog_hides_a_password_and_runs_the_real_statement(cx: &mut TestAppContext) {
    cx.update(bobr_ui::init);
    let source = Arc::new(Fake::default());
    let made = Arc::new(Mutex::new(0));
    let count = made.clone();
    let done: create::Done = Box::new(move |_, _| *count.lock().unwrap() += 1);
    let mut view = None;
    let window = cx.open_window(size(px(800.), px(600.)), |window, cx| {
        let form = cx.new(|cx| {
            create::CreateView::new(
                ObjectKind::Role,
                String::new(),
                String::new(),
                source.clone(),
                done,
                window,
                cx,
            )
        });
        view = Some(form.clone());
        gpui_kit::base::Root::new(form, window, cx)
    });
    let view = view.unwrap();
    cx.update_window(window.into(), |_, window, cx| {
        view.update(cx, |view, cx| {
            view.fill(0, "ann", window, cx);
            view.fill(1, "secret", window, cx);
            let shown = view.preview(cx).unwrap();
            assert!(
                shown.contains("'***'") && !shown.contains("secret"),
                "{shown}"
            );
            view.confirm(window, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();
    assert_eq!(
        *source.applied.lock().unwrap(),
        [r#"CREATE ROLE "ann" PASSWORD E'secret'"#]
    );
    assert_eq!(*made.lock().unwrap(), 1);
}

#[gpui_kit::test]
fn a_change_runs_only_when_confirmed(cx: &mut TestAppContext) {
    cx.update(bobr_ui::init);
    let source = Arc::new(Fake::default());
    let (window, view) = open(cx, &source);
    let act = |cx: &mut TestAppContext,
               change: &dyn Fn(
        &mut ObjectView,
        &mut gpui_kit::Window,
        &mut gpui_kit::Context<ObjectView>,
    )| {
        cx.update_window(window, |_, window, cx| {
            view.update(cx, |view, cx| change(view, window, cx));
        })
        .unwrap();
        cx.run_until_parked();
    };

    act(cx, &|view, window, cx| view.begin(Action::Drop, window, cx));
    assert_eq!(
        cx.update(|cx| view.read(cx).preview(cx)),
        Some(Ok(r#"DROP TABLE "public"."orders""#.to_owned()))
    );
    act(cx, &|view, _, cx| view.cancel(cx));
    act(cx, &|view, window, cx| view.confirm(window, cx));
    assert!(source.applied.lock().unwrap().is_empty());

    // a failure keeps the form and says why
    act(cx, &|view, window, cx| {
        view.begin(Action::Grant, window, cx);
        view.fill(0, "select", window, cx);
        view.fill(1, "nobody", window, cx);
        view.confirm(window, cx);
    });
    cx.update(|cx| {
        assert_eq!(view.read(cx).problem(), Some("role does not exist"));
        assert!(view.read(cx).preview(cx).is_some());
    });

    act(cx, &|view, window, cx| {
        view.begin(Action::Rename, window, cx);
        view.fill(0, "sales", window, cx);
        view.confirm(window, cx);
    });
    cx.update(|cx| {
        assert_eq!(view.read(cx).object().name, "sales");
        assert!(view.read(cx).preview(cx).is_none(), "the form is closed");
    });
    let asked = source.asked.lock().unwrap().last().cloned().unwrap();
    assert_eq!(asked.1, Request::Named(ObjectKind::Table, "sales".into()));

    act(cx, &|view, window, cx| {
        view.begin(Action::Drop, window, cx);
        view.confirm(window, cx);
    });
    assert!(cx.update(|cx| view.read(cx).is_dropped()));
}

/// Schemas `a` and `b` with the same table, `a` also with an index and another column.
fn both() -> Snapshot {
    let mut snapshot = Snapshot::default();
    for schema in ["a", "b"] {
        snapshot.namespaces.insert(schema.to_owned());
        let mut table = Table {
            columns: vec![Column {
                name: "id".into(),
                data_type: "integer".into(),
                ..Column::default()
            }],
            ..Table::default()
        };
        table.indexes.insert(
            "i".into(),
            format!("CREATE INDEX i ON {schema}.t USING btree (id)"),
        );
        snapshot.tables.insert(Name::new(schema, "t"), table);
    }
    snapshot
}

#[test]
fn equal_schemas_have_no_differences_whatever_their_names() {
    let text = compare(both(), "a", both(), "b");
    assert!(text.contains("-- No differences."), "{text}");
}

#[test]
fn differences_change_only_the_other_schema() {
    let mut this = both();
    let table = this.tables.get_mut(&Name::new("a", "t")).unwrap();
    table.columns.push(Column {
        name: "note".into(),
        data_type: "text".into(),
        ..Column::default()
    });
    let mut other = both();
    other.tables.insert(Name::new("b", "old"), Table::default());
    let text = compare(this, "a", other, "b");
    assert!(
        text.contains(r#"ALTER TABLE "b"."t" ADD COLUMN "note" text"#),
        "{text}"
    );
    assert!(text.contains("-- destroys data\nDROP TABLE"), "{text}");
    assert!(!text.contains(r#""a"."t""#), "{text}");
}

#[gpui_kit::test]
fn a_schema_is_compared_without_running_anything(cx: &mut TestAppContext) {
    cx.update(bobr_ui::init);
    let source = Arc::new(Fake::default());
    let mut view = None;
    let window = cx.open_window(size(px(900.), px(600.)), |window, cx| {
        let object = ObjectRef::new(ObjectKind::Schema, "a", "a");
        let new = cx.new(|cx| ObjectView::new(object, source.clone(), window, cx));
        view = Some(new.clone());
        gpui_kit::base::Root::new(new, window, cx)
    });
    let view = view.unwrap();
    assert_eq!(
        show(cx, window.into(), &view, Page::Compare),
        Content::Empty
    );
    cx.update_window(window.into(), |_, window, cx| {
        view.update(cx, |view, cx| view.compare_with("b", window, cx));
    })
    .unwrap();
    cx.run_until_parked();
    let Content::Script(text) = cx.update(|cx| view.read(cx).content().clone()) else {
        panic!("a script");
    };
    assert!(text.contains("-- No differences."), "{text}");
    assert!(source.applied.lock().unwrap().is_empty());
}

#[test]
fn a_column_and_what_hangs_on_a_table_are_changed_on_their_table() {
    let child = |kind, name: &str| {
        ObjectRef::new(kind, "public", name).under(Segment::new(ObjectKind::Table, "orders"))
    };
    let made = |object: &ObjectRef, type_name: &str, action, fields: &[&str]| {
        let fields: Vec<String> = fields.iter().map(|field| (*field).to_owned()).collect();
        assert!(
            Action::of(object, type_name).contains(&action),
            "{action:?}"
        );
        statement(object, type_name, action, &fields).unwrap()
    };
    let column = child(ObjectKind::Column, "Note");
    let trigger = child(ObjectKind::Trigger, "audit");
    let index = child(ObjectKind::Index, "orders_day");
    let key = child(ObjectKind::Key, "orders_pkey");
    let matview = ObjectRef::new(ObjectKind::View, "public", "totals");
    assert_eq!(
        [
            made(&column, "", Action::Type, &["varchar(10)"]),
            made(&column, "", Action::Default, &["'new'"]),
            made(&column, "", Action::Default, &[""]),
            made(&column, "", Action::SetNotNull, &[]),
            made(&column, "", Action::DropNotNull, &[]),
            made(&column, "", Action::Comment, &["it's"]),
            made(&column, "", Action::Rename, &["Text"]),
            made(&column, "", Action::Drop, &[]),
            made(&trigger, "", Action::Disable, &[]),
            made(&trigger, "", Action::Rename, &["log"]),
            made(&trigger, "", Action::Drop, &[]),
            made(&index, "", Action::Rename, &["orders_by_day"]),
            made(&index, "", Action::Drop, &[]),
            made(&key, "", Action::Comment, &[""]),
            made(&key, "", Action::Drop, &[]),
            made(&table(), "TABLE", Action::Owner, &["ann"]),
            made(&table(), "TABLE", Action::Vacuum, &[]),
            made(&table(), "TABLE", Action::Truncate, &[]),
            made(&matview, "MATERIALIZED VIEW", Action::Refresh, &[]),
        ],
        [
            r#"ALTER TABLE "public"."orders" ALTER COLUMN "Note" TYPE varchar(10)"#,
            r#"ALTER TABLE "public"."orders" ALTER COLUMN "Note" SET DEFAULT 'new'"#,
            r#"ALTER TABLE "public"."orders" ALTER COLUMN "Note" DROP DEFAULT"#,
            r#"ALTER TABLE "public"."orders" ALTER COLUMN "Note" SET NOT NULL"#,
            r#"ALTER TABLE "public"."orders" ALTER COLUMN "Note" DROP NOT NULL"#,
            r#"COMMENT ON COLUMN "public"."orders"."Note" IS E'it''s'"#,
            r#"ALTER TABLE "public"."orders" RENAME COLUMN "Note" TO "Text""#,
            r#"ALTER TABLE "public"."orders" DROP COLUMN "Note""#,
            r#"ALTER TABLE "public"."orders" DISABLE TRIGGER "audit""#,
            r#"ALTER TRIGGER "audit" ON "public"."orders" RENAME TO "log""#,
            r#"DROP TRIGGER "audit" ON "public"."orders""#,
            r#"ALTER INDEX "public"."orders_day" RENAME TO "orders_by_day""#,
            r#"DROP INDEX "public"."orders_day""#,
            r#"COMMENT ON CONSTRAINT "orders_pkey" ON "public"."orders" IS NULL"#,
            r#"ALTER TABLE "public"."orders" DROP CONSTRAINT "orders_pkey""#,
            r#"ALTER TABLE "public"."orders" OWNER TO "ann""#,
            r#"VACUUM "public"."orders""#,
            r#"TRUNCATE TABLE "public"."orders""#,
            r#"REFRESH MATERIALIZED VIEW "public"."totals""#,
        ]
    );
    let shut = ["1; drop table x".to_owned()];
    assert!(statement(&column, "", Action::Default, &shut).is_err());
    assert!(Action::Truncate.irreversible());
    let tooled = |action, typed: &str| statement(&table(), "TABLE", action, &[typed.into()]);
    assert_eq!(
        tooled(Action::Vacuum, "full, analyze").unwrap(),
        r#"VACUUM (FULL, ANALYZE) "public"."orders""#
    );
    assert_eq!(
        tooled(Action::Truncate, "cascade only restart").unwrap(),
        r#"TRUNCATE TABLE ONLY "public"."orders" RESTART IDENTITY CASCADE"#
    );
    assert!(tooled(Action::Analyze, "full").is_err());
}

#[test]
fn what_hangs_on_a_table_and_the_rest_of_the_server_can_be_made() {
    use ObjectKind::*;
    let made = |kind, values: &[&str]| {
        let values: Vec<String> = values.iter().map(|value| (*value).to_owned()).collect();
        assert!(create::creatable(kind), "{kind:?}");
        create::statement(kind, "public", "orders", &values).unwrap()
    };
    assert_eq!(
        [
            made(Index, &["i", "lower(note)", "unique", "btree"]),
            made(Key, &["positive", "CHECK (id > 0)"]),
            made(Trigger, &["audit", "BEFORE INSERT", "", "public.f"]),
            made(Policy, &["own", "SELECT", "", "id > 0", ""]),
            made(Partition, &["orders_1", "DEFAULT"]),
            made(Procedure, &["f", "a integer", "integer", "sql"]),
            made(DataType, &["mood", "ENUM ('a', 'b')"]),
            made(DataType, &["count", "domain integer CHECK (VALUE > 0)"]),
            made(Publication, &["p", ""]),
            made(Subscription, &["s", "password=x", "p, q"]),
            made(EventTrigger, &["e", "sql_drop", "public.g"]),
            made(Tablespace, &["fast", "/srv/fast"]),
            made(
                ForeignTable,
                &["far", "id integer", "srv", "table_name 't'"]
            ),
        ],
        [
            r#"CREATE UNIQUE INDEX "i" ON "public"."orders" USING btree (lower(note))"#,
            r#"ALTER TABLE "public"."orders" ADD CONSTRAINT "positive" CHECK (id > 0)"#,
            r#"CREATE TRIGGER "audit" BEFORE INSERT ON "public"."orders" FOR EACH ROW EXECUTE FUNCTION public.f()"#,
            r#"CREATE POLICY "own" ON "public"."orders" FOR SELECT USING (id > 0)"#,
            r#"CREATE TABLE "public"."orders_1" PARTITION OF "public"."orders" DEFAULT"#,
            "CREATE FUNCTION \"public\".\"f\"(a integer) RETURNS integer LANGUAGE sql AS $function$\nSELECT NULL::integer\n$function$",
            r#"CREATE TYPE "public"."mood" AS ENUM ('a', 'b')"#,
            r#"CREATE DOMAIN "public"."count" AS integer CHECK (VALUE > 0)"#,
            r#"CREATE PUBLICATION "p" FOR ALL TABLES"#,
            r#"CREATE SUBSCRIPTION "s" CONNECTION E'password=x' PUBLICATION "p", "q""#,
            r#"CREATE EVENT TRIGGER "e" ON sql_drop EXECUTE FUNCTION public.g()"#,
            r#"CREATE TABLESPACE "fast" LOCATION E'/srv/fast'"#,
            r#"CREATE FOREIGN TABLE "public"."far" (id integer) SERVER "srv" OPTIONS (table_name 't')"#,
        ]
    );
    let server: Vec<String> = vec!["srv".into(), "host 'h'".into()];
    assert_eq!(
        create::statement(ForeignServer, "postgres_fdw", "", &server).unwrap(),
        r#"CREATE SERVER "srv" FOREIGN DATA WRAPPER "postgres_fdw" OPTIONS (host 'h')"#
    );
}

#[test]
fn the_source_of_a_view_and_of_a_trigger_is_edited_and_run_as_written() {
    let pairs = |rows: &[(&str, &str)]| Sheet {
        columns: vec!["property".into(), "value".into()],
        rows: rows
            .iter()
            .map(|(name, value)| vec![(*name).into(), (*value).into()])
            .collect(),
    };
    let view = ObjectRef::new(ObjectKind::View, "public", "Totals");
    let properties = pairs(&[
        ("definition", " SELECT 1;"),
        ("options", "security_invoker=true"),
    ]);
    assert_eq!(
        source_text(&view, &properties),
        "CREATE OR REPLACE VIEW \"public\".\"Totals\" WITH (security_invoker=true) AS\n SELECT 1;"
    );
    let trigger = ObjectRef::new(ObjectKind::Trigger, "public", "audit")
        .under(Segment::new(ObjectKind::Table, "orders"));
    let properties = pairs(&[("definition", "CREATE TRIGGER audit BEFORE INSERT ON orders")]);
    let text = source_text(&trigger, &properties);
    assert!(
        text.starts_with("CREATE OR REPLACE TRIGGER audit"),
        "{text}"
    );
    assert!(Action::of(&trigger, "").contains(&Action::Source));
    let fields = [text.clone()];
    assert_eq!(
        statement(&trigger, "", Action::Source, &fields).unwrap(),
        text
    );
}

#[test]
fn several_rights_are_given_at_once_and_a_foreign_schema_is_imported() {
    let server = ObjectRef::new(ObjectKind::ForeignServer, "postgres_fdw", "srv");
    let fields = |values: &[&str]| -> Vec<String> {
        values.iter().map(|value| (*value).to_owned()).collect()
    };
    let grant = |right: &str| statement(&table(), "TABLE", Action::Grant, &fields(&[right, "ann"]));
    assert_eq!(
        grant("select, insert").unwrap(),
        r#"GRANT SELECT, INSERT ON TABLE "public"."orders" TO "ann""#
    );
    assert_eq!(
        grant("all").unwrap(),
        r#"GRANT ALL ON TABLE "public"."orders" TO "ann""#
    );
    assert!(grant("select, all").is_err());
    let asked = fields(&["far", "public", "a, b"]);
    assert_eq!(
        statement(&server, "", Action::ImportSchema, &asked).unwrap(),
        r#"IMPORT FOREIGN SCHEMA "far" LIMIT TO ("a", "b") FROM SERVER "srv" INTO "public""#
    );
}

#[test]
fn the_matrix_marks_the_rights_of_each_role() {
    let sheet = Sheet {
        columns: ["grantee", "privilege", "grantable", "column"]
            .map(str::to_owned)
            .to_vec(),
        rows: [
            ["ann", "SELECT", "true", ""],
            ["ann", "INSERT", "false", ""],
            ["bob", "UPDATE", "false", "price"],
        ]
        .map(|row| row.map(str::to_owned).to_vec())
        .to_vec(),
    };
    let roles = ["cat".to_owned()];
    let matrix = Matrix::new(ObjectKind::Table, &sheet, &roles).unwrap();
    let of = |name: &str| {
        let row = matrix.roles.iter().find(|(role, _)| role == name);
        row.unwrap().1[..3].to_vec()
    };
    assert_eq!(of("ann"), [Some(true), Some(false), None]);
    // a right on one column is not a right on the table
    assert_eq!(of("bob"), [None, None, None]);
    assert_eq!(of("cat"), of("PUBLIC"));
    assert!(Matrix::new(ObjectKind::Role, &sheet, &roles).is_none());
}

#[test]
fn the_query_of_a_materialized_view_is_changed_by_making_it_again() {
    let properties = Sheet {
        columns: ["property", "value"].map(str::to_owned).to_vec(),
        rows: [
            ["type", "MATERIALIZED VIEW"],
            ["definition", " SELECT 1 AS n;"],
        ]
        .map(|row| row.map(str::to_owned).to_vec())
        .to_vec(),
    };
    let view = ObjectRef::new(ObjectKind::View, "s", "v");
    assert!(Action::of(&view, "MATERIALIZED VIEW").contains(&Action::Source));
    assert!(source_text(&view, &properties).ends_with(
        "DROP MATERIALIZED VIEW \"s\".\"v\";\nCREATE MATERIALIZED VIEW \"s\".\"v\" AS\n SELECT 1 AS n"
    ));
}

#[gpui_kit::test]
fn a_maintenance_tool_is_saved_as_a_task_and_nothing_else_is(cx: &mut TestAppContext) {
    cx.update(bobr_ui::init);
    let source = Arc::new(Fake::default());
    let (window, view) = open(cx, &source);
    let kept = Arc::new(Mutex::new(Vec::new()));
    let into = kept.clone();
    cx.update_window(window, |_, window, cx| {
        view.update(cx, |view, cx| {
            view.set_keep(Arc::new(move |name, sql| {
                into.lock().unwrap().push((name.to_owned(), sql.to_owned()));
                Ok(())
            }));
            view.begin(Action::Drop, window, cx);
            view.save_task(cx);
            view.cancel(cx);
            view.begin(Action::Vacuum, window, cx);
            view.save_task(cx);
        });
    })
    .unwrap();
    let kept = kept.lock().unwrap();
    assert_eq!(kept.len(), 1, "{kept:?}");
    assert!(kept[0].0.ends_with(" public.orders"), "{kept:?}");
    assert_eq!(kept[0].1, r#"VACUUM "public"."orders""#);
    assert!(source.applied.lock().unwrap().is_empty());
}

#[gpui_kit::test]
fn a_server_of_a_known_wrapper_starts_with_its_options(cx: &mut TestAppContext) {
    cx.update(bobr_ui::init);
    let source = Arc::new(Fake::default());
    let mut view = None;
    cx.open_window(size(px(800.), px(600.)), |window, cx| {
        let form = cx.new(|cx| {
            create::CreateView::new(
                ObjectKind::ForeignServer,
                "postgres_fdw".into(),
                String::new(),
                source.clone(),
                Box::new(|_, _| {}),
                window,
                cx,
            )
        });
        view = Some(form.clone());
        gpui_kit::base::Root::new(form, window, cx)
    });
    let view = view.unwrap();
    let window = cx.windows()[0];
    cx.update_window(window, |_, window, cx| {
        view.update(cx, |view, cx| view.fill(0, "far", window, cx));
    })
    .unwrap();
    assert_eq!(
        view.read_with(cx, |view, cx| view.preview(cx)).unwrap(),
        "CREATE SERVER \"far\" FOREIGN DATA WRAPPER \"postgres_fdw\" \
         OPTIONS (host 'localhost', port '5432', dbname 'postgres')"
    );
}

#[gpui_kit::test]
fn a_foreign_server_takes_its_options_from_a_saved_connection(cx: &mut TestAppContext) {
    cx.update(bobr_ui::init);
    let source = Arc::new(Fake::default());
    let mut view = None;
    let window = cx.open_window(size(px(800.), px(600.)), |window, cx| {
        let form = cx.new(|cx| {
            create::CreateView::new(
                ObjectKind::ForeignServer,
                "postgres_fdw".into(),
                String::new(),
                source.clone(),
                Box::new(|_, _| {}),
                window,
                cx,
            )
        });
        view = Some(form.clone());
        gpui_kit::base::Root::new(form, window, cx)
    });
    let view = view.unwrap();
    let state = serde_json::json!({"projects": {"p": {"profiles": {"a": {
        "name": "far", "driver": "postgres-jdbc",
        "configuration": {"host": "db'host", "port": "6000", "database": "sales"}
    }}}}});
    cx.update_window(window.into(), |_, window, cx| {
        view.update(cx, |view, cx| {
            view.offer(&connection::profiles(&state));
            view.take_saved(window, cx);
            view.fill(0, "far", window, cx);
        });
    })
    .unwrap();
    let preview = view.read_with(cx, |view, cx| view.preview(cx)).unwrap();
    assert!(
        preview.ends_with("OPTIONS (host 'db''host', port '6000', dbname 'sales')"),
        "{preview}"
    );
}
