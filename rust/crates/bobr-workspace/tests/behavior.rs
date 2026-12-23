use std::path::Path;

use bobr_workspace::behavior::{behavior, connection_types, system_types};
use serde_json::json;

/// The values of the system types are compared with the source of DBeaver, so that a change there
/// is noticed.
#[test]
fn system_types_match_the_java_source() {
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join(
        "../../../plugins/org.jkiss.dbeaver.model/src/org/jkiss/dbeaver/model/connection/DBPConnectionType.java",
    );
    let source = std::fs::read_to_string(source).unwrap();
    for kind in system_types() {
        let start = format!("{} = new DBPConnectionType(", kind.id.to_uppercase());
        let block = source
            .split(&start)
            .nth(1)
            .unwrap()
            .split(");")
            .next()
            .unwrap();
        let arguments: Vec<String> = block
            .lines()
            .map(|line| {
                line.split("//")
                    .next()
                    .unwrap()
                    .trim()
                    .trim_end_matches(',')
                    .to_owned()
            })
            .filter(|line| !line.is_empty())
            .collect();
        let expected = [
            format!("\"{}\"", kind.color),
            format!("\"{}\"", kind.color_dark),
        ];
        assert_eq!(arguments[2..4], expected, "{}", kind.id);
        let flags = [
            kind.auto_commit.to_string(),
            kind.confirm_execute.to_string(),
            kind.confirm_data_change.to_string(),
            kind.smart_commit.to_string(),
            kind.smart_commit_recover.to_string(),
            kind.auto_close_transactions.to_string(),
            kind.close_transactions_period.to_string(),
            kind.auto_close_connections.to_string(),
            kind.close_connections_period.to_string(),
        ];
        assert_eq!(arguments[5..14], flags, "{}", kind.id);
    }
}

#[test]
fn a_connection_without_settings_is_a_development_one() {
    let types = connection_types(&json!({}));
    let read = behavior(&json!({ "configuration": { "type": "gone" } }), &types);
    assert_eq!(read.kind.id, "dev");
    assert!(read.auto_commit && !read.read_only);
    assert_eq!(read.keep_alive, None);
    assert_eq!(read.idle_disconnect, Some(14400));
}

#[test]
fn settings_of_the_connection_override_its_type() {
    let types = connection_types(&json!({}));
    let profile = json!({
        "read-only": true,
        "configuration": {
            "type": "prod",
            "color": "1,2,3",
            "keepAlive": 30,
            "closeIdle": "60",
            "bootstrap": {
                "autocommit": true,
                "txnIsolation": 8,
                "defaultSchema": "sales",
                "ignoreErrors": "TRUE",
                "query": ["set a = 1", "", "set b = 2"]
            }
        }
    });
    let read = behavior(&profile, &types);
    assert!(read.read_only && read.auto_commit && read.ignore_errors);
    assert!(read.kind.confirm_execute);
    assert_eq!(read.color, "1,2,3");
    assert_eq!(read.isolation, Some(8));
    assert_eq!(read.default_schema.as_deref(), Some("sales"));
    assert_eq!(read.init_queries, ["set a = 1", "set b = 2"]);
    assert_eq!(
        (read.keep_alive, read.idle_disconnect),
        (Some(30), Some(60))
    );
}

#[test]
fn idle_connections_stay_open_when_switched_off() {
    let types = connection_types(&json!({}));
    let profile = json!({ "configuration": { "type": "prod", "closeIdleConnection": false,
        "closeIdle": 60 } });
    let read = behavior(&profile, &types);
    assert!(!read.auto_commit);
    assert_eq!(read.idle_disconnect, None);
}

#[test]
fn custom_types_are_read_and_do_not_replace_system_ones() {
    let types = connection_types(&json!({ "connection-types": {
        "qa": { "name": "QA", "color": "9,9,9", "auto-commit": false, "confirm-execute": true,
            "auto-close-connections": true, "close-connections-period": "120" },
        "prod": { "auto-commit": true }
    } }));
    assert!(!types["prod"].auto_commit);
    let read = behavior(&json!({ "configuration": { "type": "qa" } }), &types);
    assert_eq!(
        (read.kind.name.as_str(), read.color.as_str()),
        ("QA", "9,9,9")
    );
    assert!(!read.auto_commit && read.kind.confirm_execute);
    assert_eq!(read.idle_disconnect, Some(120));
}
