//! `translate` prints what the `translateSQL` command of DBeaver prints: the answers recorded by
//! `SQLTranslatorRecorder`.

#[test]
fn matches_java() {
    let records = include_str!("fixtures/translate.txt");
    let mut checked = 0;
    for record in records.split("\n-----\n") {
        let (script, expected) = record.split_once("\n=====\n").unwrap();
        assert_eq!(bobr_sql::translate::translate(script), expected, "{script}");
        checked += 1;
    }
    assert_eq!(checked, 20);
}
