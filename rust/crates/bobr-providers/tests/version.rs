use bobr_providers::version::Version;

/// The order of the real `ComparableVersion`, see `fixtures/maven-version/record.sh`.
#[test]
fn versions_are_ordered_as_in_dbeaver() {
    let recorded = include_str!("fixtures/maven-version/order.tsv");
    let differences: Vec<&str> = recorded
        .lines()
        .filter(|line| {
            let fields: Vec<&str> = line.split('\t').collect();
            let order = Version::parse(fields[0]).cmp(&Version::parse(fields[1]));
            (order as i8).to_string() != fields[2]
        })
        .collect();
    assert!(recorded.lines().count() > 3000);
    assert!(differences.is_empty(), "{differences:#?}");
}
