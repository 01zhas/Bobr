use std::sync::{Arc, Barrier};
use std::thread;
use std::time::Duration;

use bobr_catalog::{Answer, Catalog, ConnectionId, Key, Object, ObjectKind, Request, Segment};
use bobr_core::{Error, ErrorCode};

const LONG: Duration = Duration::from_secs(10);

fn path(parts: &[(ObjectKind, &str)]) -> Vec<Segment> {
    parts
        .iter()
        .map(|&(kind, name)| Segment::new(kind, name))
        .collect()
}

fn key(connection: u64, schema: &str, request: Request) -> Key {
    Key {
        connection: ConnectionId(connection),
        access: "reader".into(),
        path: path(&[(ObjectKind::Schema, schema)]),
        request,
    }
}

fn tables(connection: u64, schema: &str) -> Key {
    key(connection, schema, Request::List(ObjectKind::Table))
}

fn columns(connection: u64, schema: &str, table: &str) -> Key {
    let mut key = key(connection, schema, Request::List(ObjectKind::Column));
    key.path.push(Segment::new(ObjectKind::Table, table));
    key
}

fn list(names: &[&str]) -> Answer {
    Answer::Complete(
        names
            .iter()
            .map(|&name| Object {
                kind: ObjectKind::Table,
                name: name.into(),
                properties: vec![("remarks".into(), "synthetic".into())],
            })
            .collect(),
    )
}

fn names(answer: &Answer) -> Vec<&str> {
    match answer {
        Answer::Complete(objects) | Answer::Partial(objects) => {
            objects.iter().map(|object| &*object.name).collect()
        }
        other => panic!("no objects in {other:?}"),
    }
}

/// Loads a key that must not be cached yet.
fn fill(catalog: &Catalog, key: Key, answer: Answer) {
    catalog
        .request(key)
        .1
        .expect("already cached")
        .finish(answer);
}

fn cached(catalog: &Catalog, key: Key) -> bool {
    // An unused load is dropped at once, which fails it and caches nothing.
    catalog.request(key).1.is_none()
}

#[test]
fn ten_parallel_requests_read_once_and_a_canceled_reader_does_not_stop_the_others() {
    let catalog = Catalog::new(1 << 20);
    let barrier = Arc::new(Barrier::new(11));
    let readers: Vec<_> = (0..10)
        .map(|reader| {
            let catalog = catalog.clone();
            let barrier = Arc::clone(&barrier);
            thread::spawn(move || {
                let (ticket, load) = catalog.request(tables(1, "public"));
                barrier.wait();
                // The first reader gives up; its load, if it has one, still has to finish.
                let answer = (reader != 0).then_some(ticket);
                (answer, load)
            })
        })
        .collect();
    barrier.wait();
    let (tickets, loads): (Vec<_>, Vec<_>) = readers
        .into_iter()
        .map(|reader| reader.join().unwrap())
        .unzip();
    let mut loads: Vec<_> = loads.into_iter().flatten().collect();
    assert_eq!(loads.len(), 1);
    let load = loads.pop().unwrap();
    let waiters: Vec<_> = tickets
        .into_iter()
        .flatten()
        .map(|ticket| thread::spawn(move || ticket.wait(LONG).expect("no answer")))
        .collect();
    assert_eq!(waiters.len(), 9);
    load.finish(list(&["orders"]));
    for waiter in waiters {
        assert_eq!(names(&waiter.join().unwrap()), ["orders"]);
    }
    assert!(cached(&catalog, tables(1, "public")));
}

#[test]
fn equal_names_do_not_mix() {
    let catalog = Catalog::new(1 << 20);
    let mut admin = tables(1, "public");
    admin.access = "admin".into();
    let keys = [
        tables(1, "public"),
        tables(1, "s1"),
        tables(2, "public"),
        admin,
    ];
    for (number, key) in keys.iter().enumerate() {
        fill(&catalog, key.clone(), list(&[&format!("orders{number}")]));
    }
    for (number, key) in keys.into_iter().enumerate() {
        let answer = catalog.request(key).0.get().unwrap();
        assert_eq!(names(&answer), [format!("orders{number}")]);
    }
}

#[test]
fn a_late_answer_after_refresh_is_dropped() {
    let catalog = Catalog::new(1 << 20);
    let (old, old_load) = catalog.request(tables(1, "public"));
    catalog.invalidate(ConnectionId(1), &[]);
    assert!(matches!(*old.wait(LONG).unwrap(), Answer::Stale));
    assert_eq!(catalog.generation(ConnectionId(1)), 1);
    assert_eq!(catalog.generation(ConnectionId(2)), 0);

    let (new, new_load) = catalog.request(tables(1, "public"));
    old_load.unwrap().finish(list(&["dropped_table"]));
    assert!(new.get().is_none());
    new_load.unwrap().finish(list(&["orders"]));
    assert_eq!(names(&new.get().unwrap()), ["orders"]);
    assert!(matches!(*old.get().unwrap(), Answer::Stale));
}

#[test]
fn invalidation_covers_the_subtree_and_the_parents_lists_of_the_same_kind() {
    let catalog = Catalog::new(1 << 20);
    let lookup = |name: &str| key(1, "public", Request::Named(ObjectKind::Table, name.into()));
    let gone = [
        columns(1, "public", "orders"),
        tables(1, "public"),
        lookup("renamed_to"),
    ];
    let kept = [
        columns(1, "public", "users"),
        columns(1, "s1", "orders"),
        columns(2, "public", "orders"),
        key(1, "public", Request::List(ObjectKind::Procedure)),
        tables(1, "s1"),
    ];
    for key in gone.iter().chain(&kept) {
        fill(&catalog, key.clone(), list(&[]));
    }
    catalog.invalidate(
        ConnectionId(1),
        &path(&[
            (ObjectKind::Schema, "public"),
            (ObjectKind::Table, "orders"),
        ]),
    );
    for key in kept {
        assert!(cached(&catalog, key.clone()), "lost {key:?}");
    }
    for key in gone {
        assert!(!cached(&catalog, key.clone()), "kept {key:?}");
    }
    catalog.invalidate(ConnectionId(1), &[]);
    catalog.invalidate(ConnectionId(2), &[]);
    assert_eq!(catalog.cached_bytes(), 0);
}

#[test]
fn refusal_empty_and_partial_stay_different_and_only_answers_are_cached() {
    let catalog = Catalog::new(1 << 20);
    let error = |text| Error::new(ErrorCode::Database, text);
    fill(&catalog, tables(1, "empty"), list(&[]));
    fill(
        &catalog,
        tables(1, "denied"),
        Answer::Denied(error("permission denied")),
    );
    fill(&catalog, tables(1, "partial"), Answer::Partial(vec![]));
    fill(
        &catalog,
        tables(1, "failed"),
        Answer::Failed(error("connection reset")),
    );

    let get = |schema| catalog.request(tables(1, schema)).0.get();
    assert!(names(&get("empty").unwrap()).is_empty());
    assert!(matches!(*get("denied").unwrap(), Answer::Denied(_)));
    assert!(!cached(&catalog, tables(1, "partial")));
    assert!(!cached(&catalog, tables(1, "failed")));
}

#[test]
fn an_abandoned_load_fails_its_readers() {
    let catalog = Catalog::new(1 << 20);
    let (ticket, load) = catalog.request(tables(1, "public"));
    drop(load);
    assert!(matches!(*ticket.get().unwrap(), Answer::Failed(_)));
    assert!(!cached(&catalog, tables(1, "public")));
}

#[test]
fn the_limit_evicts_the_least_recently_used() {
    let probe = Catalog::new(1 << 20);
    fill(&probe, tables(1, "s0"), list(&["orders"]));
    let one = probe.cached_bytes();

    let catalog = Catalog::new(one * 2);
    fill(&catalog, tables(1, "s0"), list(&["orders"]));
    fill(&catalog, tables(1, "s1"), list(&["orders"]));
    assert!(cached(&catalog, tables(1, "s0")));
    fill(&catalog, tables(1, "s2"), list(&["orders"]));
    assert_eq!(catalog.cached_bytes(), one * 2);
    assert!(cached(&catalog, tables(1, "s0")));
    assert!(!cached(&catalog, tables(1, "s1")));

    // An answer larger than the limit reaches its readers and is not kept.
    let (ticket, load) = catalog.request(tables(1, "huge"));
    load.unwrap().finish(list(&["orders"; 100]));
    assert_eq!(names(&ticket.get().unwrap()).len(), 100);
    assert!(!cached(&catalog, tables(1, "huge")));
    assert_eq!(catalog.cached_bytes(), one * 2);
}
