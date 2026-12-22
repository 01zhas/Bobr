//! The history of executed queries.
//!
//! Each query gets an [`OperationId`] when it starts, so queries that run side by side cannot take
//! each other's result. Values of query parameters have no way in. Passwords written into the SQL
//! itself are masked, and [`QueryLog::diagnostics`] has no SQL and no server messages at all.
//!
//! The history is written to disk only when [`Policy::persist`] is on. Time is given by the caller
//! as milliseconds since 1970.

mod file;
mod mask;

use std::collections::VecDeque;

use crate::redact;

const DAY_MS: u64 = 24 * 60 * 60 * 1000;

/// Why a query ran, as `DBCExecutionPurpose` of DBeaver.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Purpose {
    User,
    UserFiltered,
    UserScript,
    /// A utility query that a user action started.
    Util,
    /// Metadata read in the background.
    Meta,
    MetaDdl,
}

impl Purpose {
    pub fn is_user(self) -> bool {
        matches!(self, Self::User | Self::UserFiltered | Self::UserScript)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// Running, or its end was never seen: Bobr or the worker stopped.
    Unknown,
    Success {
        rows: Option<u64>,
    },
    /// `code` is the error code of the database, `message` its text.
    Failed {
        code: String,
        message: String,
    },
    Cancelled,
}

/// An id that is never used again in one log.
pub type OperationId = u64;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub id: OperationId,
    /// Connection profile.
    pub profile: String,
    /// Session of that profile.
    pub session: String,
    pub purpose: Purpose,
    /// The text to open again. It is never executed from here.
    pub sql: String,
    /// A password was replaced in `sql`, so the text no longer does what it did.
    pub masked: bool,
    pub started_ms: u64,
    pub duration_ms: Option<u64>,
    pub outcome: Outcome,
}

/// What is kept. The defaults are those of DBeaver: 90 days, user queries, nothing on disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Policy {
    pub persist: bool,
    /// Record utility and metadata queries too.
    pub background: bool,
    pub days: u32,
    pub max_entries: usize,
    /// Limit of the SQL and message text together.
    pub max_bytes: usize,
}

impl Default for Policy {
    fn default() -> Self {
        Self {
            persist: false,
            background: false,
            days: 90,
            max_entries: 10_000,
            max_bytes: 8 << 20,
        }
    }
}

/// What to show. An empty filter shows everything.
#[derive(Debug, Clone, Default)]
pub struct Filter<'a> {
    pub profile: Option<&'a str>,
    pub session: Option<&'a str>,
    /// Part of the SQL, ignoring case.
    pub text: Option<&'a str>,
    pub failed_only: bool,
    /// Leave out utility and metadata queries.
    pub user_only: bool,
}

#[derive(Debug, Default)]
pub struct QueryLog {
    policy: Policy,
    /// Oldest first, so ids grow.
    entries: VecDeque<Entry>,
    bytes: usize,
    last_id: OperationId,
}

impl QueryLog {
    pub fn new(policy: Policy) -> Self {
        Self {
            policy,
            ..Self::default()
        }
    }

    pub fn policy(&self) -> &Policy {
        &self.policy
    }

    pub fn set_policy(&mut self, policy: Policy, now_ms: u64) {
        self.policy = policy;
        self.trim(now_ms);
    }

    /// Records a query that starts now. The id is returned also when the policy does not keep
    /// this query.
    pub fn start(
        &mut self,
        profile: &str,
        session: &str,
        purpose: Purpose,
        sql: &str,
        now_ms: u64,
    ) -> OperationId {
        self.last_id += 1;
        if purpose.is_user() || self.policy.background {
            let (sql, masked) = mask::mask(sql);
            self.push(Entry {
                id: self.last_id,
                profile: profile.to_owned(),
                session: session.to_owned(),
                purpose,
                sql,
                masked,
                started_ms: now_ms,
                duration_ms: None,
                outcome: Outcome::Unknown,
            });
            self.trim(now_ms);
        }
        self.last_id
    }

    /// The first end wins: a late success does not overwrite a cancel. An entry that was cleared
    /// or dropped meanwhile stays gone.
    pub fn finish(&mut self, id: OperationId, mut outcome: Outcome, now_ms: u64) {
        let Ok(index) = self.entries.binary_search_by_key(&id, |e| e.id) else {
            return;
        };
        let entry = &mut self.entries[index];
        if entry.duration_ms.is_some() {
            return;
        }
        if let Outcome::Failed { message, .. } = &mut outcome {
            // A server quotes the statement in its errors, so a masked one keeps no message.
            *message = if entry.masked {
                String::new()
            } else {
                redact(&mask::mask(message).0)
            };
            self.bytes += message.len();
        }
        entry.duration_ms = Some(now_ms.saturating_sub(entry.started_ms));
        entry.outcome = outcome;
        self.trim(now_ms);
    }

    pub fn entry(&self, id: OperationId) -> Option<&Entry> {
        let index = self.entries.binary_search_by_key(&id, |e| e.id).ok()?;
        self.entries.get(index)
    }

    /// Matching entries, the newest first.
    pub fn filter<'a>(&'a self, filter: &'a Filter<'a>) -> impl Iterator<Item = &'a Entry> {
        let text = filter.text.map(str::to_lowercase);
        self.entries.iter().rev().filter(move |e| {
            filter.profile.is_none_or(|p| p == e.profile)
                && filter.session.is_none_or(|s| s == e.session)
                && (!filter.failed_only || matches!(e.outcome, Outcome::Failed { .. }))
                && (!filter.user_only || e.purpose.is_user())
                && text
                    .as_ref()
                    .is_none_or(|t| e.sql.to_lowercase().contains(t))
        })
    }

    /// Removes the history of one profile, or all of it. [`QueryLog::save`] removes it from disk.
    pub fn clear(&mut self, profile: Option<&str>) {
        self.entries
            .retain(|e| profile.is_some_and(|p| p != e.profile));
        self.bytes = self.entries.iter().map(size).sum();
    }

    /// For a bug report: what ran and how it ended, without SQL, names or server messages.
    pub fn diagnostics(&self) -> String {
        let mut report = String::new();
        for e in &self.entries {
            let outcome = match &e.outcome {
                Outcome::Unknown => "unknown".to_owned(),
                Outcome::Success { .. } => "success".to_owned(),
                // A code is short and has no spaces; anything else could be text.
                Outcome::Failed { code, .. } => format!(
                    "failed {}",
                    if code.len() <= 16 && code.bytes().all(|b| b.is_ascii_alphanumeric()) {
                        code
                    } else {
                        "-"
                    }
                ),
                Outcome::Cancelled => "cancelled".to_owned(),
            };
            let duration = e.duration_ms.map_or("-".to_owned(), |d| d.to_string());
            report.push_str(&format!(
                "{} {:?} {duration}ms {outcome}\n",
                e.id, e.purpose
            ));
        }
        report
    }

    fn push(&mut self, entry: Entry) {
        self.bytes += size(&entry);
        self.entries.push_back(entry);
    }

    /// Drops the oldest entries until the age, count and size limits hold.
    fn trim(&mut self, now_ms: u64) {
        let oldest = now_ms.saturating_sub(u64::from(self.policy.days) * DAY_MS);
        while let Some(first) = self.entries.front() {
            if first.started_ms >= oldest
                && self.entries.len() <= self.policy.max_entries
                && self.bytes <= self.policy.max_bytes
            {
                break;
            }
            self.bytes -= size(first);
            self.entries.pop_front();
        }
    }
}

fn size(entry: &Entry) -> usize {
    let message = match &entry.outcome {
        Outcome::Failed { message, .. } => message.len(),
        _ => 0,
    };
    entry.sql.len() + message
}
