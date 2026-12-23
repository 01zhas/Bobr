//! Compares the transformers with what `fixtures/RecordTransforms.java` recorded.

use bobr_data::Value;
use bobr_data::transform::{BINARY, Transform};

#[test]
fn shows_values_as_java_does() {
    let recorded = include_str!("fixtures/transforms.tsv");
    let mut checked = 0;
    for line in recorded.lines() {
        let mut fields = line.split('\t');
        let mut field = || fields.next().expect("four fields");
        let (id, options, value, shown) = (field(), field(), field(), field());
        let value = match value.split_once(':').expect("kind") {
            ("i", number) => Value::Int(number.parse().expect("long")),
            ("t", text) => Value::Text(text.to_owned()),
            (_, hex) => Value::Bytes(const_hex::decode(hex).expect("hex")),
        };
        let transform = Transform::new(id, &options.replace(';', "\n"));
        assert_eq!(
            transform.show(&value, "UTC").as_deref(),
            Some(shown),
            "{line}"
        );
        checked += 1;
    }
    assert!(checked > 250, "{checked}");
}

#[test]
fn shows_the_bytes_of_a_text() {
    let binary = |options| Transform::new(BINARY, options).show(&Value::Text("Ab".into()), "UTC");
    assert_eq!(binary(""), Some("4162".into()));
    assert_eq!(binary("format=base64"), Some("QWI=".into()));
    assert_eq!(binary("format=native"), Some("decode('4162','hex')".into()));
}
