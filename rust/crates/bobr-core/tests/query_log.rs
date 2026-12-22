//! The history of queries.

use bobr_core::query_log::{Filter, Outcome, Policy, Purpose, QueryLog};

const NOW: u64 = 100 * 24 * 60 * 60 * 1000;
const MARKER: &str = "s3cretMARKER";

fn persisted() -> Policy {
    Policy {
        persist: true,
        ..Policy::default()
    }
}

fn success() -> Outcome {
    Outcome::Success { rows: Some(1) }
}

fn all(log: &QueryLog) -> Vec<String> {
    log.filter(&Filter::default())
        .map(|e| e.sql.clone())
        .collect()
}

fn temp(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("bobr-log-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir.join("history.jsonl")
}

#[test]
fn parallel_queries_and_cancels_do_not_mix() {
    let mut log = QueryLog::default();
    let slow = log.start("p", "s1", Purpose::User, "select slow", NOW);
    let fast = log.start("p", "s2", Purpose::User, "select fast", NOW + 1);
    log.finish(fast, success(), NOW + 3);
    log.finish(slow, Outcome::Cancelled, NOW + 9);
    // The driver answers after the cancel.
    log.finish(slow, success(), NOW + 20);

    let slow = log.entry(slow).unwrap();
    assert_eq!(slow.outcome, Outcome::Cancelled);
    assert_eq!(slow.duration_ms, Some(9));
    assert_eq!(log.entry(fast).unwrap().duration_ms, Some(2));
    let second = Filter {
        session: Some("s2"),
        ..Filter::default()
    };
    assert_eq!(log.filter(&second).count(), 1);
}

#[test]
fn passwords_in_sql_and_errors_are_masked() {
    let mut log = QueryLog::default();
    for sql in [
        format!("ALTER USER bob PASSWORD '{MARKER}'"),
        format!("create role r with encrypted password E'a\\'{MARKER}'"),
        format!("CREATE USER u IDENTIFIED BY {MARKER}"),
        format!("CREATE USER u IDENTIFIED WITH mysql_native_password BY '{MARKER}'"),
        format!("SET PASSWORD FOR 'u'@'%' = '{MARKER}'"),
        format!("select password('{MARKER}')"),
        format!("select dblink('host=db user=u password={MARKER}', 'q')"),
        format!("alter user u password $${MARKER}$$"),
        format!("alter user u password '{MARKER}"),
    ] {
        let id = log.start("p", "s", Purpose::User, &sql, NOW);
        let error = Outcome::Failed {
            code: "42601".into(),
            message: format!("syntax error near {MARKER}"),
        };
        log.finish(id, error, NOW);
        let entry = log.entry(id).unwrap();
        assert!(entry.masked, "{sql}");
        assert!(!format!("{entry:?}").contains(MARKER), "{entry:?}");
    }
    // Ordinary queries stay as they were.
    let sql = "select password_hash from users where host = 'a' and user = 'bob'";
    let id = log.start("p", "s", Purpose::User, sql, NOW);
    assert_eq!(log.entry(id).unwrap().sql, sql);
    assert!(!log.entry(id).unwrap().masked);
}

#[test]
fn diagnostics_have_no_sql_and_no_messages() {
    let mut log = QueryLog::default();
    let sql = format!("select * from t where name = '{MARKER}'");
    let id = log.start(MARKER, MARKER, Purpose::User, &sql, NOW);
    let error = Outcome::Failed {
        code: MARKER.repeat(2),
        message: format!("no such name {MARKER}"),
    };
    log.finish(id, error, NOW + 5);
    assert_eq!(log.diagnostics(), "1 User 5ms failed -\n");
}

#[test]
fn background_queries_are_recorded_only_on_request() {
    let mut log = QueryLog::default();
    let meta = log.start("p", "s", Purpose::Meta, "select from pg_class", NOW);
    assert!(log.entry(meta).is_none());
    log.set_policy(
        Policy {
            background: true,
            ..Policy::default()
        },
        NOW,
    );
    log.start("p", "s", Purpose::Meta, "select from pg_class", NOW);
    let user_only = Filter {
        user_only: true,
        ..Filter::default()
    };
    assert_eq!(all(&log).len(), 1);
    assert_eq!(log.filter(&user_only).count(), 0);
}

#[test]
fn age_count_and_size_are_limited() {
    let mut log = QueryLog::new(Policy {
        days: 1,
        max_entries: 3,
        max_bytes: 12,
        ..Policy::default()
    });
    log.start("p", "s", Purpose::User, "old", 0);
    for sql in ["aaaa", "bbbb", "cccc"] {
        log.start("p", "s", Purpose::User, sql, NOW);
    }
    assert_eq!(all(&log), ["cccc", "bbbb", "aaaa"]);
    let id = log.start("p", "s", Purpose::User, "dd", NOW);
    assert_eq!(all(&log), ["dd", "cccc", "bbbb"]);
    log.finish(
        id,
        Outcome::Failed {
            code: "1".into(),
            message: "too long".into(),
        },
        NOW,
    );
    assert_eq!(all(&log), ["dd"]);
}

#[test]
fn only_allowed_entries_survive_a_restart() {
    let path = temp("restart");
    let mut log = QueryLog::new(persisted());
    let one = log.start("a", "s", Purpose::User, "select 1", NOW);
    log.finish(one, success(), NOW);
    log.start("b", "s", Purpose::User, "delete from t", NOW);
    log.save(&path).unwrap();
    let mut text = std::fs::read(&path).unwrap();
    text.extend_from_slice(b"{broken");
    std::fs::write(&path, text).unwrap();

    let mut after = QueryLog::load(&path, persisted(), NOW).unwrap();
    assert_eq!(all(&after), ["delete from t", "select 1"]);
    assert_eq!(after.entry(2).unwrap().outcome, Outcome::Unknown);
    assert_eq!(after.entry(1).unwrap().outcome, success());
    // Ids go on, and clearing one profile leaves the other.
    assert_eq!(after.start("b", "s", Purpose::User, "x", NOW), 3);
    after.clear(Some("b"));
    after.save(&path).unwrap();
    let after = QueryLog::load(&path, persisted(), NOW).unwrap();
    assert_eq!(all(&after), ["select 1"]);
    std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
}

#[test]
fn a_history_that_is_off_leaves_no_text_on_disk() {
    let path = temp("off");
    let mut log = QueryLog::new(persisted());
    log.start("p", "s", Purpose::User, "select 1", NOW);
    log.save(&path).unwrap();
    log.set_policy(Policy::default(), NOW);
    log.save(&path).unwrap();
    assert!(!path.exists());
    log.save(&path).unwrap();
    std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
}
