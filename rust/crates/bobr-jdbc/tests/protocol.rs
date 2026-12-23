//! The corpus of `jdbc-worker/protocol`, recorded by Java, and the behaviour when the pipe breaks.

use std::collections::BTreeMap;
use std::io::Cursor;

use bobr_data::{Date, DateTime, Lob, LobPreview, Opaque, Time, UtcOffset, Value};
use bobr_jdbc::protocol::{
    Column, ErrorKind, Failure, Hidden, MAX_FRAME, Message, Outcome, VERSION, open, read_frame,
    write_frame,
};

fn corpus() -> BTreeMap<String, Vec<u8>> {
    include_str!("../../../../jdbc-worker/protocol/corpus.tsv")
        .lines()
        .map(|line| {
            let (name, hex) = line.split_once('\t').expect("name and bytes");
            let bytes = (0..hex.len())
                .step_by(2)
                .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).expect("hex"))
                .collect();
            (name.to_owned(), bytes)
        })
        .collect()
}

fn values(name: &str) -> Vec<Value> {
    match Message::decode(&corpus()[name]).expect(name) {
        Message::Page { rows, .. } => rows.0.into_iter().flatten().collect(),
        other => panic!("{name} is {other:?}"),
    }
}

fn text(value: &str) -> Value {
    Value::Text(value.to_owned())
}

fn decimal(value: &str) -> Value {
    Value::Decimal(value.parse().expect("decimal"))
}

#[test]
fn every_message_of_the_corpus_is_read_and_written_with_the_same_bytes() {
    for (name, bytes) in corpus() {
        let message = Message::decode(&bytes).expect(&name);
        assert_eq!(message.encode().expect(&name), bytes, "{name}");
        for length in 0..bytes.len() {
            assert!(Message::decode(&bytes[..length]).is_err(), "{name} cut");
        }
        let longer = [bytes.as_slice(), &[0]].concat();
        assert!(Message::decode(&longer).is_err(), "{name} with a tail");
    }
}

#[test]
fn messages_have_the_meaning_java_gave_them() {
    let decoded = |name: &str| Message::decode(&corpus()[name]).expect(name);
    let hidden = |s: &str| Hidden(s.to_owned());
    assert_eq!(
        decoded("connect"),
        Message::Connect {
            request: 1,
            driver: "org.test.Driver".to_owned(),
            jars: vec!["/drivers/a.jar".to_owned()],
            url: hidden("jdbc:test:db"),
            properties: Hidden(vec![
                ("user".to_owned(), "bench".to_owned()),
                ("password".to_owned(), "synthetic".to_owned()),
            ]),
            auto_commit: false,
        }
    );
    assert_eq!(
        decoded("execute"),
        Message::Execute {
            request: 2,
            session: 7,
            sql: hidden("select 1"),
            max_rows: 200,
            max_bytes: 1 << 20,
            whole: false,
        }
    );
    let Message::Columns { columns, .. } = decoded("columns") else {
        panic!("not columns");
    };
    assert_eq!(
        columns[1],
        Column {
            name: "сумма".to_owned(),
            jdbc_type: 2,
            type_name: "numeric".to_owned(),
            precision: 1000,
            scale: -2,
        }
    );
    assert_eq!(
        decoded("failed"),
        Message::Failed(Failure {
            request: 2,
            kind: ErrorKind::QueryFailed,
            outcome: Outcome::NotApplied,
            sql_state: Some("42601".to_owned()),
            vendor_code: 0,
            message: hidden("syntax error"),
            position: Some(8),
        })
    );
}

#[test]
fn values_cross_the_channel_without_loss() {
    assert_eq!(
        values("nulls"),
        [
            Value::Null,
            text(""),
            Value::Bytes(vec![]),
            Value::Array(vec![])
        ]
    );
    let integers = values("integers");
    assert_eq!(integers[0], Value::Bool(true));
    assert_eq!(
        integers[12..14],
        [Value::Int(i64::MIN), Value::Int(i64::MAX)]
    );
    assert_eq!(integers[14], decimal("18446744073709551616"));
    // the scale is part of the value
    assert_eq!(
        values("decimals"),
        [
            decimal("12345678901234567890123456789012345678.90"),
            decimal("1.00"),
            decimal("-1E+3"),
            decimal("1E-20"),
        ]
    );
    let floats = values("floats");
    assert!(matches!(floats[0], Value::Float(v) if v.to_bits() == (-0.0f32).to_bits()));
    assert!(matches!(floats[1], Value::Float(v) if v.is_nan()));
    assert_eq!(floats[2], Value::Double(1.0e23));
    assert_eq!(floats[3], Value::Double(f64::NEG_INFINITY));
    assert_eq!(values("text")[0], text("Ünï\0 😀"));
    assert_eq!(
        values("text")[4],
        Value::Uuid(0x0011_2233_4455_6677_8899_aabb_ccdd_eeff)
    );

    let date = |y, m, d| Date::new(y, m, d).expect("date");
    let time = |h, m, s, n| Time::new(h, m, s, n).expect("time");
    let offset = |s| UtcOffset::new(s).expect("offset");
    let at = |d, t| DateTime { date: d, time: t };
    assert_eq!(
        values("times"),
        [
            Value::Date(date(-44, 3, 15)),
            Value::Time(time(23, 59, 59, 999_999_999)),
            Value::TimeTz(time(1, 2, 3, 4000), offset(-34_200)),
            Value::Timestamp(at(date(2026, 12, 22), time(14, 5, 6, 7000))),
            Value::TimestampTz {
                local: at(date(2026, 1, 1), time(0, 0, 0, 0)),
                offset: offset(18_000),
                zone: None,
            },
            Value::TimestampTz {
                local: at(date(2026, 10, 25), time(2, 30, 0, 0)),
                offset: offset(3600),
                zone: Some("Europe/Berlin".to_owned()),
            },
        ]
    );
    let opaque = |type_name: &str, value: Option<&str>| {
        Value::Opaque(Opaque {
            provider: "postgresql".to_owned(),
            type_name: type_name.to_owned(),
            text: value.map(str::to_owned),
        })
    };
    assert_eq!(
        values("nested"),
        [
            Value::Array(vec![
                Value::Null,
                Value::Int(1),
                Value::Array(vec![text("a")])
            ]),
            Value::Struct {
                type_name: "point".to_owned(),
                fields: vec![
                    ("x".to_owned(), Value::Double(1.5)),
                    ("y".to_owned(), Value::Null)
                ],
            },
            opaque("tsvector", Some("'a':1")),
            opaque("internal", None),
        ]
    );
    assert_eq!(
        values("lobs"),
        [
            Value::Lob(Lob {
                id: 1,
                length: Some(1_000_000),
                preview: LobPreview::Text("beginning".to_owned()),
            }),
            Value::Lob(Lob {
                id: 2,
                length: None,
                preview: LobPreview::Bytes(vec![1, 2]),
            }),
        ]
    );
}

#[test]
fn passwords_sql_and_rows_do_not_show_in_debug_output() {
    for name in ["connect", "execute", "nested", "failed"] {
        let shown = format!("{:?}", Message::decode(&corpus()[name]).expect(name));
        for secret in ["synthetic", "jdbc:", "select", "tsvector", "syntax"] {
            assert!(!shown.contains(secret), "{name}: {shown}");
        }
    }
}

fn frames(messages: &[Message]) -> Vec<u8> {
    let mut bytes = Vec::new();
    for message in messages {
        write_frame(&mut bytes, message).expect("write");
    }
    bytes
}

fn hello(version: u64) -> Message {
    Message::Hello {
        version,
        capabilities: vec![],
    }
}

#[test]
fn broken_frames_and_other_versions_are_refused() {
    let whole = frames(&[hello(VERSION)]);
    assert!(read_frame(&mut Cursor::new(&[])).expect("closed").is_none());
    for length in 1..whole.len() {
        assert!(read_frame(&mut Cursor::new(&whole[..length])).is_err());
    }
    let too_long = (MAX_FRAME as u32 + 1).to_be_bytes();
    assert!(read_frame(&mut Cursor::new(too_long)).is_err());
    let other = frames(&[hello(VERSION + 1)]);
    let error = open(Cursor::new(other), Vec::new()).err().expect("refused");
    assert_eq!(
        error.to_string(),
        "The JDBC worker speaks another protocol version"
    );
}

/// Counts the bytes written, to show that nothing is sent again.
#[derive(Clone, Default)]
struct Wire(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

impl std::io::Write for Wire {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().expect("wire").extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn a_broken_channel_reports_each_request_and_sends_nothing_more() {
    let execute = |request| Message::Execute {
        request,
        session: 7,
        sql: Hidden("delete from t".to_owned()),
        max_rows: 1,
        max_bytes: 1,
        whole: false,
    };
    let mut replies = frames(&[
        hello(VERSION),
        Message::Done {
            request: 1,
            updated: Some(3),
        },
    ]);
    replies.extend([0, 0, 0, 9, 1]); // the worker dies inside the next frame
    let wire = Wire::default();
    let (sender, mut receiver) = open(Cursor::new(replies), wire.clone()).expect("open");
    sender.send(&execute(1)).expect("first");
    sender.send(&execute(2)).expect("second");
    sender
        .send(&Message::Commit {
            request: 3,
            session: 7,
        })
        .expect("commit");
    sender
        .send(&Message::Connect {
            request: 4,
            driver: String::new(),
            jars: Vec::new(),
            url: Hidden::default(),
            properties: Hidden::default(),
            auto_commit: true,
        })
        .expect("connect");
    assert!(matches!(
        receiver.receive(),
        Ok(Message::Done { request: 1, .. })
    ));
    let lost = receiver.receive().expect_err("broken");
    assert_eq!(
        lost.requests,
        [
            (2, Outcome::Unknown),
            (3, Outcome::Unknown),
            (4, Outcome::NotApplied)
        ]
    );
    let sent = wire.0.lock().expect("wire").len();
    assert!(sender.send(&execute(2)).is_err());
    assert!(sender.send(&Message::Cancel { request: 2 }).is_err());
    assert_eq!(wire.0.lock().expect("wire").len(), sent);
}

#[test]
fn replies_nobody_asked_for_break_the_channel() {
    let replies = frames(&[
        hello(VERSION),
        Message::Done {
            request: 9,
            updated: None,
        },
    ]);
    let (_sender, mut receiver) = open(Cursor::new(replies), Vec::new()).expect("open");
    assert!(receiver.receive().is_err());
}
