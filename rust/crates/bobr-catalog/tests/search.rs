use bobr_catalog::search::{GapReason, Index, Rank, Target};
use bobr_catalog::{Answer, ConnectionId, Key, Object, ObjectKind, Request, Segment};
use bobr_core::{Error, ErrorCode};

const ONE: ConnectionId = ConnectionId(1);

fn path(parts: &[(ObjectKind, &str)]) -> Vec<Segment> {
    parts
        .iter()
        .map(|&(kind, name)| Segment::new(kind, name))
        .collect()
}

fn schema(name: &str) -> Vec<Segment> {
    path(&[(ObjectKind::Schema, name)])
}

fn key(parent: Vec<Segment>, request: Request) -> Key {
    Key {
        connection: ONE,
        access: "reader".into(),
        path: parent,
        request,
    }
}

fn objects(kind: ObjectKind, names: &[&str]) -> Vec<Object> {
    names
        .iter()
        .map(|&name| Object {
            kind,
            name: name.into(),
            properties: vec![],
        })
        .collect()
}

fn listing(index: &mut Index, parent: Vec<Segment>, kind: ObjectKind, names: &[&str]) {
    index.apply(
        &key(parent, Request::List(kind)),
        &Answer::Complete(objects(kind, names)),
    );
}

fn names(index: &Index, query: &str) -> Vec<String> {
    index
        .search(query, &[], 100)
        .hits
        .into_iter()
        .map(|hit| {
            hit.target
                .path
                .iter()
                .map(|s| &*s.name)
                .collect::<Vec<_>>()
                .join(".")
        })
        .collect()
}

fn index() -> Index {
    let mut index = Index::new();
    listing(&mut index, vec![], ObjectKind::Schema, &["hr", "sales"]);
    listing(
        &mut index,
        schema("hr"),
        ObjectKind::Table,
        &["TEST_RHUB_REPORT", "rhub", "rhub_log", "forhubs"],
    );
    listing(
        &mut index,
        schema("sales"),
        ObjectKind::Table,
        &["rhub", "Order"],
    );
    index
}

#[test]
fn exact_then_prefix_then_word_then_substring() {
    let found = index().search("RHUB", &[], 100);
    assert_eq!(found.total, 5);
    let ranks: Vec<(String, Rank)> = found
        .hits
        .iter()
        .map(|h| (h.target.path[1].name.to_string(), h.rank))
        .collect();
    let expected = [
        ("rhub", Rank::Exact),
        ("rhub", Rank::Exact),
        ("rhub_log", Rank::Prefix),
        ("TEST_RHUB_REPORT", Rank::Word),
        ("forhubs", Rank::Substring),
    ];
    assert_eq!(ranks, expected.map(|(n, r)| (n.to_owned(), r)));
    assert_eq!(found.hits[3].highlight, 5..9);
}

#[test]
fn the_same_name_in_two_schemas_has_two_targets() {
    let hits = index().search("rhub", &[ObjectKind::Table], 2).hits;
    let target = |schema: &str| Target {
        connection: ONE,
        path: path(&[(ObjectKind::Schema, schema), (ObjectKind::Table, "rhub")]),
    };
    assert_eq!(hits[0].target, target("hr"));
    assert_eq!(hits[1].target, target("sales"));
}

#[test]
fn a_dot_searches_the_path_and_kinds_narrow() {
    let index = index();
    assert_eq!(names(&index, "sal.rhu"), ["sales.rhub"]);
    assert!(names(&index, "nothing.rhub").is_empty());
    assert_eq!(index.search("s", &[ObjectKind::Schema], 100).total, 1);
    assert_eq!(index.search("  ", &[], 100).total, 0);
}

#[test]
fn highlight_counts_characters_also_when_lower_case_is_longer_in_bytes() {
    let mut index = Index::new();
    listing(&mut index, vec![], ObjectKind::Table, &["İȺ_Отчёт"]);
    let hit = &index.search("отч", &[], 1).hits[0];
    assert_eq!(hit.highlight, 3..6);
}

#[test]
fn a_revoked_object_and_everything_below_it_disappear() {
    let mut index = index();
    let mut table = schema("hr");
    table.push(Segment::new(ObjectKind::Table, "rhub_log"));
    listing(&mut index, table, ObjectKind::Column, &["rhub_id"]);
    assert_eq!(index.search("rhub_id", &[], 1).total, 1);
    listing(&mut index, schema("hr"), ObjectKind::Table, &["rhub"]);
    assert_eq!(names(&index, "rhub"), ["hr.rhub", "sales.rhub"]);
    // the whole schema is no longer listed
    listing(&mut index, vec![], ObjectKind::Schema, &["sales"]);
    assert_eq!(names(&index, "rhub"), ["sales.rhub"]);
    // a refusal removes what was seen before
    let refused = Answer::Denied(Error::new(ErrorCode::Database, "permission denied"));
    index.apply(
        &key(schema("sales"), Request::List(ObjectKind::Table)),
        &refused,
    );
    assert!(names(&index, "rhub").is_empty());
}

#[test]
fn one_object_is_added_and_removed_without_the_others() {
    let mut index = index();
    let named = Request::Named(ObjectKind::Table, "rhub_new".into());
    index.apply(
        &key(schema("hr"), named.clone()),
        &Answer::Complete(objects(ObjectKind::Table, &["rhub_new"])),
    );
    assert_eq!(index.search("rhub", &[], 100).total, 6);
    index.apply(&key(schema("hr"), named), &Answer::Complete(vec![]));
    assert_eq!(index.search("rhub", &[], 100).total, 5);
    index.remove(ONE, &schema("hr"));
    assert_eq!(names(&index, "rhub"), ["sales.rhub"]);
    index.remove(ONE, &[]);
    assert!(names(&index, "rhub").is_empty());
}

#[test]
fn incomplete_coverage_is_told() {
    let mut index = Index::new();
    listing(&mut index, vec![], ObjectKind::Schema, &["a", "b", "c"]);
    let tables = |schema_name: &str| key(schema(schema_name), Request::List(ObjectKind::Table));
    index.apply(
        &tables("a"),
        &Answer::Partial(objects(ObjectKind::Table, &["t"])),
    );
    index.apply(
        &tables("b"),
        &Answer::Denied(Error::new(ErrorCode::Database, "no")),
    );
    let mut gaps: Vec<(String, GapReason)> = index
        .gaps()
        .into_iter()
        .map(|g| (g.path[0].name.to_string(), g.reason))
        .collect();
    gaps.sort_by(|x, y| x.0.cmp(&y.0));
    let expected = [
        ("a", GapReason::Partial),
        ("b", GapReason::Denied),
        ("c", GapReason::NotListed),
    ];
    assert_eq!(gaps, expected.map(|(n, r)| (n.to_owned(), r)));
    assert_eq!(index.unlisted(10), [(ONE, schema("c"))]);
    // a failure changes nothing
    let failed = Answer::Failed(Error::new(ErrorCode::Database, "lost"));
    index.apply(&tables("a"), &failed);
    assert_eq!(index.search("t", &[ObjectKind::Table], 10).total, 1);
}
