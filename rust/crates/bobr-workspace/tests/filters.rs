use bobr_workspace::filters::{ObjectFilter, filters};
use serde_json::json;

/// Every answer of the real `DBSObjectFilter`, see `fixtures/object-filter/record.sh`.
#[test]
fn masks_match_as_in_dbeaver() {
    let recorded = include_str!("fixtures/object-filter/matches.tsv");
    let mut differences = Vec::new();
    for line in recorded.lines() {
        let fields: Vec<&str> = line.split('\t').collect();
        let [case_sensitive, mask, name, answer] = fields[..] else {
            panic!("{line}");
        };
        let filter = ObjectFilter {
            enabled: true,
            include: vec![mask.to_owned()],
            case_sensitive: case_sensitive == "true",
            ..Default::default()
        };
        if filter.matches(name).to_string() != answer {
            differences.push(line);
        }
    }
    assert!(recorded.lines().count() > 2000);
    assert!(differences.is_empty(), "{differences:#?}");
}

#[test]
fn filters_of_a_connection_are_read_and_chosen() {
    let all = filters(&json!({ "filters": [
        { "type": "Schema", "enabled": true, "include": ["app%"], "exclude": ["app_old"] },
        { "type": "Table", "enabled": true, "exclude": ["tmp%"] },
        { "type": "Table", "id": "sales", "enabled": true, "include": ["order%"] },
        { "type": "Table", "id": "off", "include": ["x"] },
    ] }));
    let schema = all["Schema"].of(None).unwrap();
    assert!(schema.matches("app_new") && !schema.matches("app_old") && !schema.matches("other"));
    assert_eq!(all["Table"].of(Some("sales")).unwrap().include, ["order%"]);
    // a switched off filter of an object gives way to the global one
    assert_eq!(all["Table"].of(Some("off")).unwrap().exclude, ["tmp%"]);
    assert_eq!(all["Table"].of(Some("unknown")).unwrap().exclude, ["tmp%"]);
    assert!(!all["Schema"].of(None).unwrap().case_sensitive);
}
