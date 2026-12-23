//! Both languages as two processes. Needs Java, so it runs only through
//! `jdbc-worker/protocol/test.sh`, which compiles the test peer and names its classes.

use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::Duration;

use bobr_jdbc::protocol::{Hidden, Message, Outcome, Receiver, Sender, open};

struct Peer(Child);

impl Drop for Peer {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

type Channel = (Sender<ChildStdin>, Receiver<ChildStdout, ChildStdin>);

fn start(mode: &str) -> (Peer, Result<Channel, bobr_core::Error>) {
    let classes = std::env::var("BOBR_JDBC_PEER_CLASSES").expect("BOBR_JDBC_PEER_CLASSES");
    let mut child = Command::new("java")
        .args([
            // stdout is the channel: what the JVM itself has to say goes to stderr, as with the
            // worker of the client
            "-Xlog:disable",
            "-Xlog:all=warning:stderr",
            "-XX:+DisplayVMOutputToStderr",
            "-cp",
            &classes,
            "org.jkiss.bobr.jdbc.protocol.TestPeer",
            mode,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("java");
    let input = child.stdin.take().expect("stdin");
    let output = child.stdout.take().expect("stdout");
    (Peer(child), open(output, input))
}

fn execute(rows: u64, max_rows: u64, max_bytes: u64) -> Message {
    Message::Execute {
        request: 2,
        session: 7,
        sql: Hidden(rows.to_string()),
        max_rows,
        max_bytes,
        whole: false,
    }
}

fn page(message: Message) -> (u64, bool, usize) {
    match message {
        Message::Page {
            page, more, rows, ..
        } => (page, more, rows.0.len()),
        other => panic!("not a page: {other:?}"),
    }
}

#[test]
#[ignore = "needs Java"]
fn pages_are_bounded_and_come_only_when_asked() {
    let (_peer, channel) = start("serve");
    let (sender, mut receiver) = channel.expect("open");
    sender
        .send(&Message::Connect {
            request: 1,
            driver: String::new(),
            jars: Vec::new(),
            url: Hidden("jdbc:test:".to_owned()),
            properties: Hidden::default(),
            auto_commit: true,
        })
        .expect("connect");
    assert_eq!(
        receiver.receive().expect("connected"),
        Message::Connected {
            request: 1,
            session: 7
        }
    );
    sender.send(&execute(5, 2, 1 << 20)).expect("execute");
    assert!(matches!(
        receiver.receive().expect("columns"),
        Message::Columns { .. }
    ));
    assert_eq!(page(receiver.receive().expect("page")), (1, true, 2));
    // the reader is slow: the next thing it finds is the reply to what it asks now, not a page
    std::thread::sleep(Duration::from_millis(200));
    sender
        .send(&Message::Disconnect {
            request: 3,
            session: 7,
        })
        .expect("disconnect");
    assert!(matches!(
        receiver.receive().expect("done"),
        Message::Done { request: 3, .. }
    ));
    let fetch = Message::Fetch {
        request: 2,
        max_rows: 100,
        max_bytes: 1,
    };
    sender.send(&fetch).expect("fetch");
    assert_eq!(page(receiver.receive().expect("page")), (2, true, 1));
    sender
        .send(&Message::Fetch {
            request: 2,
            max_rows: 100,
            max_bytes: 1 << 20,
        })
        .expect("fetch");
    assert_eq!(page(receiver.receive().expect("page")), (3, false, 2));
}

#[test]
#[ignore = "needs Java"]
fn a_worker_of_another_version_is_refused() {
    let (_peer, channel) = start("old-version");
    assert!(channel.is_err());
}

#[test]
#[ignore = "needs Java"]
fn a_worker_which_stops_leaves_a_statement_unknown() {
    for mode in ["die", "die-in-frame", "long-frame"] {
        let (_peer, channel) = start(mode);
        let (sender, mut receiver) = channel.expect("open");
        sender.send(&execute(1, 1, 1)).expect("execute");
        let lost = receiver.receive().expect_err(mode);
        assert_eq!(lost.requests, [(2, Outcome::Unknown)], "{mode}");
        assert!(sender.send(&execute(1, 1, 1)).is_err(), "{mode}");
    }
}
