use bobr_providers::range::Range;

#[test]
fn matches_the_java_ranges() {
    let versions = [
        "0.9",
        "1",
        "1.0-rc1",
        "1.0",
        "1.0.1",
        "1.2",
        "1.5",
        "2.0-SNAPSHOT",
        "2.0",
        "2.5",
        "3.0",
        "4.1",
    ];
    let mut count = 0;
    for line in include_str!("fixtures/version-range/ranges.tsv").lines() {
        let (spec, java) = line.split_once('\t').unwrap();
        let rust = match Range::parse(spec) {
            None => "error\t".to_owned(),
            Some(range) => {
                let contained: String = versions
                    .iter()
                    .filter(|version| range.contains(version))
                    .map(|version| format!("{version} "))
                    .collect();
                format!(
                    "{}\t{contained}",
                    range.recommended.as_deref().unwrap_or("-")
                )
            }
        };
        assert_eq!(rust, java, "{spec:?}");
        count += 1;
    }
    assert_eq!(count, 39);
}
