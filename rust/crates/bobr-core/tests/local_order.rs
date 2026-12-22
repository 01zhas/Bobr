//! Compares `order` with the orders that `RecordLocalOrder.java` recorded from `ResultSetModel`.

use std::{env, fs};

use bobr_core::local_order::{Key, order};

#[test]
fn orders_rows_as_java() {
    // BOBR_LOCAL_ORDER_CASES points to a longer recording, see rust/README.md.
    let path = env::var("BOBR_LOCAL_ORDER_CASES").unwrap_or_else(|_| {
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/local_order.tsv"
        )
        .to_owned()
    });
    let recorded = fs::read_to_string(path).unwrap();
    let (mut cases, mut moved) = (0, 0);
    for line in recorded.split_terminator('\n') {
        let mut fields = line.split('\t');
        let expected: Vec<i32> = list(fields.next().unwrap())
            .map(|row| row.parse().unwrap())
            .collect();
        // A key is its direction, "+" or "-", and the values, "n" is NULL
        let columns: Vec<(bool, Vec<i64>, Vec<u8>)> = fields
            .map(|field| {
                let (direction, values) = field.split_at(1);
                let nulls = list(values).map(|value| u8::from(value == "n")).collect();
                let values = list(values)
                    .map(|value| value.parse().unwrap_or(0))
                    .collect();
                (direction == "-", values, nulls)
            })
            .collect();
        let keys: Vec<Key> = columns
            .iter()
            .map(|(descending, values, nulls)| Key {
                values,
                nulls,
                descending: *descending,
            })
            .collect();
        let mut out = vec![-1; expected.len()];
        order(&keys, &mut out).unwrap();
        assert_eq!(out, expected, "{line}");
        cases += 1;
        moved += usize::from(!expected.is_sorted());
    }
    assert!(cases > 300, "only {cases} cases");
    assert!(moved > 100, "only {moved} cases change the order");
}

fn list(field: &str) -> impl Iterator<Item = &str> {
    field.split_terminator(',')
}

#[test]
fn rejects_keys_of_another_length_and_keeps_the_output() {
    let mut out = [-1; 2];
    for (values, nulls) in [(&[1][..], &[0, 0][..]), (&[1, 2], &[0])] {
        let key = Key {
            values,
            nulls,
            descending: false,
        };
        assert!(order(&[key], &mut out).is_err());
        assert_eq!(out, [-1, -1]);
    }
    order(&[], &mut out).unwrap();
    assert_eq!(out, [0, 1]);
}
