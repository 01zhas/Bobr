//! The plan of one statement, from `EXPLAIN (FORMAT JSON)`.

use std::time::Duration;

use bobr_catalog::Answer;
use bobr_core::{Error, ErrorCode};
use bobr_jdbc::protocol::Message;
use bobr_jdbc::supervisor::{Session, Supervisor};
use serde_json::Value as Json;

use super::rows;

#[derive(Debug, Clone, PartialEq)]
pub struct Node {
    /// `Seq Scan`, `Hash Join` and so on.
    pub kind: String,
    /// Everything else the database says about the node, in its order.
    pub properties: Vec<(String, String)>,
    pub children: Vec<Node>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Plan {
    pub root: Node,
    /// Planning and execution times and whatever else stands beside the tree.
    pub summary: Vec<(String, String)>,
}

impl Plan {
    /// The tree as lines: a node below its parent, indented, with what the server says about it.
    pub fn lines(&self) -> Vec<String> {
        fn add(node: &Node, depth: usize, lines: &mut Vec<String>) {
            let property = |name: &str| {
                let found = node.properties.iter().find(|(key, _)| key == name);
                found.map(|(_, value)| value.as_str())
            };
            let mut label = "  ".repeat(depth) + &node.kind;
            if let Some(relation) = property("Relation Name") {
                label = format!("{label} on {relation}");
            }
            let rest: Vec<String> = node
                .properties
                .iter()
                .filter(|(key, value)| {
                    !["Relation Name", "Parent Relationship"].contains(&key.as_str())
                        && value != "false"
                        && value != "0"
                })
                .map(|(key, value)| format!("{key}: {value}"))
                .collect();
            lines.push(format!("{label}  ({})", rest.join("; ")));
            for child in &node.children {
                add(child, depth + 1, lines);
            }
        }
        let mut found = Vec::new();
        add(&self.root, 0, &mut found);
        found.extend(
            self.summary
                .iter()
                .map(|(key, value)| format!("{key}: {value}")),
        );
        found
    }
}

pub(super) fn error_of(answer: Answer) -> Error {
    match answer {
        Answer::Denied(error) | Answer::Failed(error) => error,
        _ => Error::new(ErrorCode::Database, "The statement failed"),
    }
}

/// Bytes of the string, quoted name, comment or dollar quote which starts at `at`, or `Some(0)`
/// when none does. `None` when it does not end. These are the lexical rules of PostgreSQL with
/// `standard_conforming_strings` on, which the driver follows too; the splitter of the editor
/// follows DBeaver, which reads some dollar quotes differently.
fn skipped(text: &[u8], at: usize) -> Option<usize> {
    let rest = &text[at..];
    let word = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'_' || byte >= 0x80;
    let after_word = at > 0 && (word(text[at - 1]) || text[at - 1] == b'$');
    let until = |from: usize, end: &[u8]| {
        rest.get(from..)?
            .windows(end.len())
            .position(|window| window == end)
            .map(|found| from + found + end.len())
    };
    match rest {
        [b'-', b'-', ..] => Some(until(2, b"\n").unwrap_or(rest.len())),
        [b'/', b'*', ..] => {
            let (mut depth, mut i) = (0, 0);
            while i + 1 < rest.len() {
                match &rest[i..i + 2] {
                    b"/*" => depth += 1,
                    b"*/" => depth -= 1,
                    _ => {
                        i += 1;
                        continue;
                    }
                }
                i += 2;
                if depth == 0 {
                    return Some(i);
                }
            }
            None
        }
        [quote @ (b'\'' | b'"'), ..] => {
            let escapes = *quote == b'\''
                && at > 0
                && matches!(text[at - 1], b'e' | b'E')
                && !(at > 1 && word(text[at - 2]));
            let mut i = 1;
            while i < rest.len() {
                if escapes && rest[i] == b'\\' {
                    i += 2;
                } else if rest[i] != *quote {
                    i += 1;
                } else if rest.get(i + 1) == Some(quote) {
                    i += 2;
                } else {
                    return Some(i + 1);
                }
            }
            None
        }
        [b'$', ..] if !after_word => {
            let name = rest[1..].iter().take_while(|byte| word(**byte)).count();
            if rest.get(name + 1) != Some(&b'$') || rest[1].is_ascii_digit() {
                return Some(0);
            }
            until(name + 2, &rest[..name + 2])
        }
        _ => Some(0),
    }
}

/// The single statement of `sql`. The driver would run a second one for real.
fn single(sql: &str) -> Result<&str, Error> {
    let refused = || {
        Error::new(
            ErrorCode::InvalidArgument,
            "A plan is made for one complete statement",
        )
    };
    let text = sql.as_bytes();
    let (mut at, mut end, mut code) = (0, None, false);
    while at < text.len() {
        let length = skipped(text, at).ok_or_else(refused)?;
        let comment = length > 0 && matches!(text[at], b'-' | b'/');
        if !comment && !text[at].is_ascii_whitespace() {
            if text[at] == b';' {
                end.get_or_insert(at);
            } else if end.is_some() {
                return Err(refused());
            } else {
                code = true;
            }
        }
        at += length.max(1);
    }
    if !code {
        return Err(refused());
    }
    Ok(&sql[..end.unwrap_or(sql.len())])
}

fn properties(object: &serde_json::Map<String, Json>, skip: &str) -> Vec<(String, String)> {
    object
        .iter()
        .filter(|(key, _)| *key != skip && *key != "Node Type")
        .map(|(key, value)| {
            let text = match value {
                Json::String(text) => text.clone(),
                other => other.to_string(),
            };
            (key.clone(), text)
        })
        .collect()
}

fn node(json: &Json) -> Option<Node> {
    let object = json.as_object()?;
    let children = match object.get("Plans") {
        Some(plans) => plans
            .as_array()?
            .iter()
            .map(node)
            .collect::<Option<Vec<_>>>()?,
        None => Vec::new(),
    };
    Some(Node {
        kind: object.get("Node Type")?.as_str()?.to_owned(),
        properties: properties(object, "Plans"),
        children,
    })
}

/// The plan in the answer of `EXPLAIN (FORMAT JSON)`.
pub fn parse(text: &str) -> Option<Plan> {
    let json: Json = serde_json::from_str(text).ok()?;
    let top = json.as_array()?.first()?.as_object()?;
    Some(Plan {
        root: node(top.get("Plan")?)?,
        summary: properties(top, "Plan"),
    })
}

/// Sends one of the transaction messages and waits for it.
fn transaction(
    worker: &Supervisor,
    session: Session,
    message: impl FnOnce(u64, u64) -> Message,
    timeout: Duration,
) -> Result<(), Error> {
    let lost = || {
        Error::new(
            ErrorCode::Database,
            "The connection to the database driver is gone",
        )
    };
    let mut request = worker.on(session, message).map_err(|_| lost())?;
    loop {
        match request.next_timeout(timeout) {
            Some(Ok(Message::Done { .. })) => return Ok(()),
            Some(Ok(Message::Warnings { .. })) => {}
            _ => return Err(lost()),
        }
    }
}

fn run(worker: &Supervisor, session: Session, sql: &str, timeout: Duration) -> Result<(), Error> {
    rows::run(worker, session, sql.to_owned(), timeout)
        .map(drop)
        .map_err(error_of)
}

fn read(
    worker: &Supervisor,
    session: Session,
    sql: String,
    timeout: Duration,
) -> Result<Plan, Error> {
    let found = rows::run(worker, session, sql, timeout).map_err(error_of)?;
    found
        .rows
        .first()
        .and_then(|row| parse(&rows::text(row.first()?)?))
        .ok_or_else(|| Error::new(ErrorCode::Database, "The query plan could not be read"))
}

/// What [`analyze_sql`] puts before the statement.
pub const ANALYZE: &str = "explain (analyze, buffers, format json) ";

/// The text which runs `sql`, one complete statement, and tells its plan with the real times. A
/// shell which sends it itself has to roll back what the statement changed.
pub fn analyze_sql(sql: &str) -> Result<String, Error> {
    Ok(format!("{ANALYZE}{}", single(sql)?))
}

/// The plan of `sql`. With `analyze` the statement really runs and is then rolled back, with a
/// savepoint inside the transaction of the user or a transaction of its own when `auto_commit`
/// says that there is none. Sequences and effects outside the database are not rolled back.
pub fn explain(
    worker: &Supervisor,
    session: Session,
    sql: &str,
    analyze: bool,
    auto_commit: bool,
    timeout: Duration,
) -> Result<Plan, Error> {
    let statement = single(sql)?;
    if !analyze {
        let sql = format!("explain (format json) {statement}");
        return read(worker, session, sql, timeout);
    }
    let sql = format!("{ANALYZE}{statement}");
    let switch = |on| {
        move |request, session| Message::AutoCommit {
            request,
            session,
            on,
        }
    };
    if auto_commit {
        transaction(worker, session, switch(false), timeout)?;
        let plan = read(worker, session, sql, timeout);
        let back = transaction(
            worker,
            session,
            |request, session| Message::Rollback { request, session },
            timeout,
        )
        // Never switch back on an open transaction: that would commit it.
        .and_then(|()| transaction(worker, session, switch(true), timeout));
        back.and(plan)
    } else {
        run(worker, session, "savepoint bobr_explain", timeout)?;
        let plan = read(worker, session, sql, timeout);
        let back = run(
            worker,
            session,
            "rollback to savepoint bobr_explain",
            timeout,
        )
        .and_then(|()| run(worker, session, "release savepoint bobr_explain", timeout));
        back.and(plan)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_tree_of_a_plan() {
        let plan = parse(
            r#"[{"Plan": {"Node Type": "Hash Join", "Total Cost": 2.5, "Plans": [
                {"Node Type": "Seq Scan", "Relation Name": "t"}]}, "Planning Time": 0.1}]"#,
        )
        .unwrap();
        assert_eq!(plan.root.kind, "Hash Join");
        assert_eq!(plan.root.properties, [("Total Cost".into(), "2.5".into())]);
        assert_eq!(plan.root.children[0].kind, "Seq Scan");
        assert_eq!(plan.summary, [("Planning Time".into(), "0.1".into())]);
        assert!(parse("[{\"Plan\": {").is_none());
    }

    #[test]
    fn only_one_complete_statement_is_explained() {
        assert_eq!(single("select ';' ; -- ;").unwrap(), "select ';' ");
        for sql in [
            "select $a$ ; $b$ ; $a$",
            "select $x$a;b$x$, 1",
            "select E'\\';' , \";\" /* ; /* ; */ */",
            "select a$b$ from t where x = $1",
        ] {
            assert_eq!(single(sql).unwrap(), sql);
        }
        for sql in [
            "select 1; delete from t",
            "select $a$ $b$ $a$; delete from t",
            "select 'a\\'; delete from t --'",
            "select 'open",
            "-- only a comment",
            "",
        ] {
            assert!(single(sql).is_err(), "{sql}");
        }
    }
}
