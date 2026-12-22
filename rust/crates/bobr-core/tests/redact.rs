//! Compares `redact` with the output that `RecordRedact.java` recorded from the Java original.

use std::{env, fs};

use bobr_core::redact;

fn unescape(text: &str) -> String {
    let mut chars = text.chars();
    let mut result = String::new();
    while let Some(c) = chars.next() {
        result.push(match c {
            '\\' => match chars.next() {
                Some('t') => '\t',
                Some('n') => '\n',
                Some('r') => '\r',
                Some('\\') => '\\',
                other => panic!("unknown escape {other:?}"),
            },
            c => c,
        });
    }
    result
}

#[test]
fn matches_the_java_rules() {
    // BOBR_REDACT_CASES points to a longer recording, see rust/README.md.
    let path = env::var("BOBR_REDACT_CASES").unwrap_or_else(|_| {
        concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/redact.tsv").to_owned()
    });
    let recorded = fs::read_to_string(path).unwrap();
    let mut cases = 0;
    for line in recorded.split_terminator('\n') {
        let (input, expected) = line.split_once('\t').unwrap();
        assert_eq!(redact(&unescape(input)), unescape(expected), "{line}");
        cases += 1;
    }
    assert!(cases > 200, "only {cases} cases");
}
