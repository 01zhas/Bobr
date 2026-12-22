//! The history file: one JSON object per line.

use std::fs;
use std::io::Write;
use std::path::Path;

use serde_json::{Value, json};

use super::{Entry, Outcome, Policy, Purpose, QueryLog};
use crate::{Error, ErrorCode};

const PURPOSES: [(Purpose, &str); 6] = [
    (Purpose::User, "user"),
    (Purpose::UserFiltered, "user-filtered"),
    (Purpose::UserScript, "user-script"),
    (Purpose::Util, "util"),
    (Purpose::Meta, "meta"),
    (Purpose::MetaDdl, "meta-ddl"),
];

impl QueryLog {
    /// Writes the history, or removes the file when it is not to be kept. A running query is
    /// written too, with an unknown end, so a crash does not hide that it was sent.
    pub fn save(&self, path: &Path) -> Result<(), Error> {
        if !self.policy.persist {
            return match fs::remove_file(path) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(failed("remove", &e)),
                _ => Ok(()),
            };
        }
        let temp = path.with_extension("tmp");
        let write = || -> std::io::Result<()> {
            let mut file = std::io::BufWriter::new(fs::File::create(&temp)?);
            for entry in &self.entries {
                writeln!(file, "{}", encode(entry))?;
            }
            file.into_inner()?.sync_all()?;
            fs::rename(&temp, path)
        };
        write().map_err(|e| failed("save", &e))
    }

    /// Reads what [`QueryLog::save`] wrote and applies `policy` to it. A broken line, for example
    /// after a damaged disk, is skipped: history is not worth refusing to start.
    pub fn load(path: &Path, policy: Policy, now_ms: u64) -> Result<Self, Error> {
        let mut log = Self::new(policy);
        if !log.policy.persist {
            return Ok(log);
        }
        let text = match fs::read(path) {
            Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(log),
            Err(e) => return Err(failed("read", &e)),
        };
        for entry in text.lines().filter_map(decode) {
            // Ids must grow for the lookup by id.
            if entry.id > log.last_id && (entry.purpose.is_user() || log.policy.background) {
                log.last_id = entry.id;
                log.push(entry);
            }
        }
        log.trim(now_ms);
        Ok(log)
    }
}

fn encode(e: &Entry) -> Value {
    let outcome = match &e.outcome {
        Outcome::Unknown => json!("unknown"),
        Outcome::Success { rows } => json!({ "success": rows }),
        Outcome::Failed { code, message } => json!({ "failed": [code, message] }),
        Outcome::Cancelled => json!("cancelled"),
    };
    let purpose = PURPOSES
        .iter()
        .find(|(p, _)| *p == e.purpose)
        .map(|(_, name)| *name);
    json!({
        "id": e.id,
        "profile": e.profile,
        "session": e.session,
        "purpose": purpose,
        "sql": e.sql,
        "masked": e.masked,
        "started": e.started_ms,
        "duration": e.duration_ms,
        "outcome": outcome,
    })
}

fn decode(line: &str) -> Option<Entry> {
    let value: Value = serde_json::from_str(line).ok()?;
    let text = |name: &str| value[name].as_str().map(str::to_owned);
    let purpose = value["purpose"].as_str()?;
    let outcome = &value["outcome"];
    Some(Entry {
        id: value["id"].as_u64()?,
        profile: text("profile")?,
        session: text("session")?,
        purpose: PURPOSES.iter().find(|(_, name)| *name == purpose)?.0,
        sql: text("sql")?,
        masked: value["masked"].as_bool()?,
        started_ms: value["started"].as_u64()?,
        duration_ms: value["duration"].as_u64(),
        outcome: if let Some(rows) = outcome.get("success") {
            Outcome::Success {
                rows: rows.as_u64(),
            }
        } else if let Some(failed) = outcome.get("failed") {
            Outcome::Failed {
                code: failed[0].as_str()?.to_owned(),
                message: failed[1].as_str()?.to_owned(),
            }
        } else if outcome == "cancelled" {
            Outcome::Cancelled
        } else {
            Outcome::Unknown
        },
    })
}

fn failed(action: &str, cause: &std::io::Error) -> Error {
    Error::new(
        ErrorCode::Internal,
        format!("Cannot {action} the query history"),
    )
    .with_cause(cause)
}
