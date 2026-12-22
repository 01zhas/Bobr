//! Writing the planned changes of a result: all of them or none.
//!
//! Every statement must change exactly one row. One which changes none means that somebody else
//! changed or removed the row. Nothing is sent a second time.

use std::time::Duration;

use bobr_data::changes::Dml;
use bobr_sql::script::Outcome;

use crate::execution::{Transaction, transaction};
use crate::protocol::Outcome as Sent;
use crate::script::Connection;

const SAVEPOINT: &str = "bobr_save";
/// The worker is stopped when a commit or rollback takes longer, and the outcome is unknown.
const WAIT: Duration = Duration::from_secs(300);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Saved {
    /// Written. With manual commit the changes wait in the transaction of the user.
    All,
    /// Nothing is written. `index` is the statement which stopped it.
    Nothing { index: usize, reason: Reason },
    /// The connection broke, or the changes could not be taken back: the database may hold them.
    Unknown(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reason {
    /// The statement changed this many rows, or the driver did not say.
    Rows(Option<u64>),
    Failed(String),
    Canceled,
}

/// Runs the statements in a transaction of its own, or, when the user commits by hand
/// (`manual_commit`), behind a savepoint in theirs.
pub fn save(
    connection: &mut Connection<'_>,
    statements: &[Dml],
    manual_commit: bool,
    cancelled: &dyn Fn() -> bool,
) -> Saved {
    if statements.is_empty() {
        return Saved::All;
    }
    let begun = if manual_commit {
        run(connection, &format!("SAVEPOINT {SAVEPOINT}"))
    } else {
        end(connection, Transaction::AutoCommit(false))
    };
    if let Err(saved) = begun {
        return saved;
    }
    for (index, statement) in statements.iter().enumerate() {
        let outcome = connection.execute(&statement.sql, cancelled, &mut |_| {});
        let reason = match outcome {
            Outcome::Completed { updated: Some(1) } => continue,
            Outcome::Completed { updated } => Reason::Rows(updated),
            Outcome::Failed(failure) => Reason::Failed(failure.message),
            Outcome::Canceled => Reason::Canceled,
            Outcome::Unknown(message) => return Saved::Unknown(message),
        };
        return take_back(connection, manual_commit, index, reason);
    }
    let kept = if manual_commit {
        run(connection, &format!("RELEASE SAVEPOINT {SAVEPOINT}"))
    } else {
        end(connection, Transaction::Commit)
    };
    match kept {
        Err(Saved::Nothing { reason, .. }) => {
            take_back(connection, manual_commit, statements.len() - 1, reason)
        }
        Err(saved) => saved,
        Ok(()) => {
            if !manual_commit {
                // the changes are committed whether or not the setting comes back
                let _ = end(connection, Transaction::AutoCommit(true));
            }
            Saved::All
        }
    }
}

fn take_back(
    connection: &mut Connection<'_>,
    manual_commit: bool,
    index: usize,
    reason: Reason,
) -> Saved {
    let back = if manual_commit {
        run(connection, &format!("ROLLBACK TO SAVEPOINT {SAVEPOINT}"))
            .and_then(|()| run(connection, &format!("RELEASE SAVEPOINT {SAVEPOINT}")))
    } else {
        // Auto commit comes back only after the rollback: switching it on commits
        end(connection, Transaction::Rollback)
            .and_then(|()| end(connection, Transaction::AutoCommit(true)))
    };
    match back {
        Ok(()) => Saved::Nothing { index, reason },
        Err(_) => Saved::Unknown(format!("The changes were not taken back: {reason:?}")),
    }
}

/// A statement around the changes.
fn run(connection: &mut Connection<'_>, sql: &str) -> Result<(), Saved> {
    let failed = |reason| Saved::Nothing { index: 0, reason };
    match connection.execute(sql, &|| false, &mut |_| {}) {
        Outcome::Completed { .. } => Ok(()),
        Outcome::Failed(failure) => Err(failed(Reason::Failed(failure.message))),
        Outcome::Canceled => Err(failed(Reason::Canceled)),
        Outcome::Unknown(message) => Err(Saved::Unknown(message)),
    }
}

fn end(connection: &Connection<'_>, action: Transaction) -> Result<(), Saved> {
    match transaction(connection.worker, connection.session, action, WAIT) {
        Ok(()) | Err((Sent::Applied, _)) => Ok(()),
        Err((Sent::Unknown, problem)) => Err(Saved::Unknown(format!("{problem:?}"))),
        Err((_, problem)) => Err(Saved::Nothing {
            index: 0,
            reason: Reason::Failed(format!("{problem:?}")),
        }),
    }
}
