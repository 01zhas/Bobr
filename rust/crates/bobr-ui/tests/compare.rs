//! "Compare objects" without a window: what is read for the selected objects and what the report
//! then says.

use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

use bobr_catalog::compare::Schema;
use bobr_catalog::compare::objects::Options;
use bobr_catalog::{Answer, Object, ObjectKind, Request, Segment};
use bobr_core::Error;
use bobr_ui::objects::compare::{Target, report};
use bobr_ui::objects::{ObjectRef, Source};

/// Two tables: `a.t` has the columns `id` and `name`, `b.t` only `id`.
#[derive(Default)]
struct Fake {
    partial: bool,
    scripts: Mutex<Vec<String>>,
}

fn object(kind: ObjectKind, name: &str, properties: &[(&str, &str)]) -> Object {
    Object {
        kind,
        name: name.into(),
        properties: properties
            .iter()
            .map(|(key, value)| ((*key).into(), (*value).into()))
            .collect(),
    }
}

impl Source for Fake {
    fn load(&self, path: Vec<Segment>, request: Request) -> Answer {
        let schema = path.first().map_or("", |segment| &segment.name);
        let found = match request {
            Request::Named(kind, name) => vec![object(kind, &name, &[("owner", "me")])],
            Request::List(ObjectKind::Column) => {
                let mut columns = vec![object(ObjectKind::Column, "id", &[("type", "int4")])];
                if schema == "a" {
                    columns.push(object(ObjectKind::Column, "name", &[("type", "text")]));
                }
                columns
            }
            Request::List(ObjectKind::Trigger) => {
                return Answer::Denied(Error::new(bobr_core::ErrorCode::Database, "no"));
            }
            Request::List(_) => Vec::new(),
        };
        if self.partial {
            Answer::Partial(found)
        } else {
            Answer::Complete(found)
        }
    }

    fn ddl(&self, object: &ObjectRef) -> Result<String, Error> {
        let name = format!("{}.{}", object.schema, object.name);
        self.scripts.lock().unwrap().push(name.clone());
        Ok(format!("CREATE TABLE {name} ();"))
    }

    fn apply(&self, _: &str) -> Result<(), Error> {
        panic!("a comparison changes nothing")
    }

    fn snapshot(&self, _: &str) -> Result<Schema, Error> {
        panic!("objects are compared by their properties")
    }
}

fn targets(source: &Arc<Fake>) -> Vec<Target> {
    ["a", "b"]
        .into_iter()
        .map(|schema| {
            let source = source.clone();
            Target {
                open: Box::new(move || Ok(source.clone() as Arc<dyn Source>)),
                path: vec![
                    Segment::new(ObjectKind::Schema, schema),
                    Segment::new(ObjectKind::Table, "t"),
                ],
                folder: None,
                full_name: format!("local/{schema}/t"),
            }
        })
        .collect()
}

#[test]
fn a_column_which_one_side_lacks_is_marked() {
    let source = Arc::new(Fake::default());
    let going = AtomicBool::new(false);
    let html = report(&targets(&source), Options::default(), &going).unwrap();
    assert!(html.contains("<th>local/a/t</th>"), "{html}");
    assert!(html.contains("<td class=\"missing\">N/A</td>"), "{html}");
    assert!(html.contains("<td>Column</td>"), "{html}");
    // the DDL is read only when it is asked for
    assert!(source.scripts.lock().unwrap().is_empty());
    assert!(!html.contains("CREATE TABLE"));

    let scripts = Options {
        scripts: true,
        only_differences: true,
        ..Options::default()
    };
    let html = report(&targets(&source), scripts, &going).unwrap();
    assert_eq!(*source.scripts.lock().unwrap(), ["a.t", "b.t"]);
    assert!(html.contains("CREATE TABLE b.t ();"), "{html}");
    // what is equal is left out
    assert!(!html.contains("<td>id</td>"), "{html}");
}

#[test]
fn a_part_of_a_list_and_a_closed_dialog_end_the_comparison() {
    let partial = Arc::new(Fake {
        partial: true,
        ..Fake::default()
    });
    let going = AtomicBool::new(false);
    assert!(report(&targets(&partial), Options::default(), &going).is_err());
    let stopped = AtomicBool::new(true);
    let source = Arc::new(Fake::default());
    assert!(report(&targets(&source), Options::default(), &stopped).is_err());
}
