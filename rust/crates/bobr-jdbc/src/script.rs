//! One statement of a script on a connection of the worker: what a [`Host`] of the script runner
//! does in its `execute`.
//!
//! [`Host`]: bobr_sql::script::Host

use std::time::Duration;

use bobr_sql::analysis::Grammar;
use bobr_sql::script::{Failure, Outcome};

use crate::execution::{End, Event, Execution, Problem, Statement};
use crate::protocol::Hidden;
use crate::supervisor::{Session, Supervisor};

/// How often a cancel is looked for while the statement runs.
const CANCEL_POLL: Duration = Duration::from_millis(50);

/// Where the statements of a script go.
pub struct Connection<'a> {
    pub worker: &'a Supervisor,
    pub session: Session,
    pub generation: u64,
    /// The number of the last statement; it grows with each one.
    pub operation: u64,
    pub grammar: Grammar,
    /// Rows read of one result. A script does not keep a longer one open.
    pub page_rows: u64,
}

impl Connection<'_> {
    /// Sends the statement and waits for its end. `events` gets the columns, the first page of
    /// rows and the warnings.
    ///
    /// The script runner has already asked about a dangerous statement, so it is sent as confirmed.
    pub fn execute(
        &mut self,
        sql: &str,
        cancelled: &dyn Fn() -> bool,
        events: &mut dyn FnMut(Event),
    ) -> Outcome {
        let (outcome, open) = self.execute_open(sql, cancelled, events);
        if let Some(mut open) = open {
            open.close();
        }
        outcome
    }

    /// As [`Connection::execute`], but a result with more rows than one page stays open: read on
    /// with [`next_page`], or close it.
    pub fn execute_open(
        &mut self,
        sql: &str,
        cancelled: &dyn Fn() -> bool,
        events: &mut dyn FnMut(Event),
    ) -> (Outcome, Option<Execution>) {
        self.start(sql, false, cancelled, events)
    }

    /// As [`Connection::execute_open`], with large values whole: what an export reads.
    pub fn execute_whole(
        &mut self,
        sql: &str,
        cancelled: &dyn Fn() -> bool,
        events: &mut dyn FnMut(Event),
    ) -> (Outcome, Option<Execution>) {
        self.start(sql, true, cancelled, events)
    }

    fn start(
        &mut self,
        sql: &str,
        whole: bool,
        cancelled: &dyn Fn() -> bool,
        events: &mut dyn FnMut(Event),
    ) -> (Outcome, Option<Execution>) {
        self.operation += 1;
        let statement = Statement {
            sql: Hidden(sql.to_owned()),
            grammar: self.grammar,
            page_rows: self.page_rows,
            confirmed: true,
            whole,
        };
        let started = Execution::start(
            self.worker,
            self.session,
            self.generation,
            self.operation,
            statement,
        );
        let Ok((execution, pending)) = started else {
            // only an unconfirmed statement is refused
            return (Outcome::Canceled, None);
        };
        wait(sql, execution, pending, cancelled, events)
    }
}

/// Reads the next page of a result which [`Connection::execute_open`] left open.
pub fn next_page(
    sql: &str,
    mut execution: Execution,
    cancelled: &dyn Fn() -> bool,
    events: &mut dyn FnMut(Event),
) -> (Outcome, Option<Execution>) {
    let pending = execution.next_page();
    wait(sql, execution, pending, cancelled, events)
}

/// Until the page or the statement ends. The execution comes back while it has more rows.
fn wait(
    sql: &str,
    mut execution: Execution,
    mut pending: Vec<Event>,
    cancelled: &dyn Fn() -> bool,
    events: &mut dyn FnMut(Event),
) -> (Outcome, Option<Execution>) {
    let mut updated = None;
    let mut cancel_sent = false;
    loop {
        for event in pending.drain(..) {
            match event {
                Event::Ended { end, error } => return (outcome(sql, end, error, updated), None),
                Event::Updated(count) => {
                    updated = Some(count);
                    events(Event::Updated(count));
                }
                Event::More => return (Outcome::Completed { updated }, Some(execution)),
                other => events(other),
            }
        }
        if !cancel_sent && cancelled() {
            cancel_sent = true;
            pending = execution.cancel();
            continue;
        }
        pending = execution.poll(CANCEL_POLL);
    }
}

fn outcome(sql: &str, end: End, error: Option<Problem>, updated: Option<u64>) -> Outcome {
    let (message, position) = match error {
        Some(Problem::Database(failure)) => (
            failure.message.0,
            // the database counts characters from 1, the runner UTF-16 code units from 0
            failure.position.and_then(|p| {
                let before = usize::try_from(p.checked_sub(1)?).ok()?;
                Some(sql.chars().take(before).map(char::len_utf16).sum())
            }),
        ),
        Some(Problem::Worker(gone)) => (gone.error.to_string(), None),
        None => (String::new(), None),
    };
    match end {
        // a cancel which came too late: the statement is done
        End::Completed | End::Canceled { applied: true } => Outcome::Completed { updated },
        End::Canceled { applied: false } => Outcome::Canceled,
        End::Failed => Outcome::Failed(Failure { message, position }),
        End::Unknown => Outcome::Unknown(message),
    }
}
