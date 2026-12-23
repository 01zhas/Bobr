//! One statement of the user on a connection of the worker, and the transaction around it.
//!
//! [`bobr_core::query_state::Query`] decides what may happen next; this module turns the replies of
//! the worker into its inputs and its intents into requests. A statement is sent once. Pages after
//! the first come from the open result of that one execution, never from running it again.

use std::time::Duration;

use bobr_core::query_state::{Input, Intent, Phase, Query};
use bobr_data::Value;
use bobr_sql::analysis::{Danger, Grammar, danger};

use crate::protocol::{Column, ErrorKind, Failure, Hidden, Message, Outcome};
use crate::supervisor::{Gone, Request, Session, Supervisor};

pub use bobr_core::query_state::Outcome as End;

/// The bytes of one page; the worker ends a page there whatever the row limit says.
const PAGE_BYTES: u64 = 4 << 20;
/// Pages asked for and not yet taken when a result is read to its end.
const AHEAD: u32 = 2;

/// What to run.
#[derive(Debug, Clone)]
pub struct Statement {
    pub sql: Hidden<String>,
    pub grammar: Grammar,
    /// Rows of one page.
    pub page_rows: u64,
    /// The user confirmed a statement which [`danger`] warns about.
    pub confirmed: bool,
    /// Large values come whole instead of as a preview, for an export.
    pub whole: bool,
}

#[derive(Debug)]
pub enum Event {
    Columns(Vec<Column>),
    /// The next rows, to be appended to the result.
    Rows(Vec<Vec<Value>>),
    Warnings(Hidden<Vec<String>>),
    /// The rows a change touched.
    Updated(u64),
    /// The page is complete and [`Execution::next_page`] has more.
    More,
    /// The end of the statement, with the reason when the database or the worker gave one.
    Ended {
        end: End,
        error: Option<Problem>,
    },
}

#[derive(Debug)]
pub enum Problem {
    Database(Failure),
    Worker(Gone),
}

/// The open request of a statement. The tests replace the worker with a recording.
pub trait Link {
    fn fetch(&mut self, max_rows: u64, max_bytes: u64) -> bool;
    fn cancel(&mut self);
    fn close(&mut self);
}

impl Link for Request {
    fn fetch(&mut self, max_rows: u64, max_bytes: u64) -> bool {
        Request::fetch(self, max_rows, max_bytes).is_ok()
    }

    fn cancel(&mut self) {
        // a broken channel ends the request anyway
        let _ = Request::cancel(self);
    }

    fn close(&mut self) {
        let _ = Request::close(self);
    }
}

pub struct Execution<L = Request> {
    query: Query,
    link: Option<L>,
    /// The final reply arrived, so nothing is left to close.
    answered: bool,
    page_rows: u64,
    /// Pages asked for whose reply was not handled yet.
    asked: u32,
    read_ahead: bool,
}

impl Execution<Request> {
    /// Sends the statement. `generation` changes with every connection and `operation` with every
    /// statement. A dangerous statement without confirmation is not sent.
    pub fn start(
        worker: &Supervisor,
        session: Session,
        generation: u64,
        operation: u64,
        statement: Statement,
    ) -> Result<(Self, Vec<Event>), Danger> {
        if !statement.confirmed
            && let Some(danger) = danger(statement.grammar, &statement.sql.0)
        {
            return Err(danger);
        }
        let page_rows = statement.page_rows.max(1);
        let sent = worker.on(session, |request, session| Message::Execute {
            request,
            session,
            sql: statement.sql,
            max_rows: page_rows,
            max_bytes: PAGE_BYTES,
            whole: statement.whole,
        });
        Ok(Self::sent(sent, generation, operation, page_rows))
    }

    /// Handles the next reply, if one arrives in time.
    pub fn poll(&mut self, timeout: Duration) -> Vec<Event> {
        if self.answered {
            return Vec::new();
        }
        let Some(reply) = self.link.as_mut().and_then(|r| r.next_timeout(timeout)) else {
            return Vec::new();
        };
        self.reply(reply)
    }
}

impl<L: Link> Execution<L> {
    fn sent(
        sent: Result<L, Gone>,
        generation: u64,
        operation: u64,
        page_rows: u64,
    ) -> (Self, Vec<Event>) {
        // The open result is the statement which "keep statement open" holds on to.
        let mut execution = Execution {
            query: Query::new(generation, operation, true, 1),
            link: None,
            answered: false,
            page_rows,
            asked: 1,
            read_ahead: false,
        };
        // The request is on its way already: the intent to execute is carried out.
        let _ = execution.query.apply(Input::Start);
        let events = match sent {
            Ok(link) => {
                execution.link = Some(link);
                Vec::new()
            }
            Err(gone) => execution.gone(gone),
        };
        (execution, events)
    }

    pub fn phase(&self) -> Phase {
        self.query.phase()
    }

    /// For a result which is read to its end: the worker is asked for further pages before
    /// this one is used, so that it does not wait for the client. A page holds at most
    /// [`PAGE_BYTES`], which bounds what is kept.
    pub fn read_ahead(&mut self) {
        self.read_ahead = true;
        self.ask(AHEAD);
    }

    /// Asks until `pages` replies are on the way. `false` when the worker cannot be asked.
    fn ask(&mut self, pages: u32) -> bool {
        while !self.answered && self.asked < pages {
            let Some(link) = self.link.as_mut() else {
                return false;
            };
            if !link.fetch(self.page_rows, PAGE_BYTES) {
                return false;
            }
            self.asked += 1;
        }
        true
    }

    /// Asks the database to stop. The statement ends only with the reply of the driver, which may
    /// still report that it ran to its end. While a page is shown nothing runs: use [`close`].
    ///
    /// [`close`]: Execution::close
    pub fn cancel(&mut self) -> Vec<Event> {
        self.apply(Input::Cancel, None)
    }

    /// The tab closes or runs something else. No event follows.
    pub fn close(&mut self) -> Vec<Event> {
        self.apply(Input::Close, None)
    }

    /// Reads on in the open result.
    pub fn next_page(&mut self) -> Vec<Event> {
        self.apply(Input::NextPage, None)
    }

    /// Handles one reply of the worker.
    pub fn reply(&mut self, reply: Result<Message, Gone>) -> Vec<Event> {
        let message = match reply {
            Ok(message) => message,
            Err(gone) => {
                self.answered = true;
                return self.gone(gone);
            }
        };
        let id = self.query.id();
        match message {
            Message::Columns { columns, .. } => self.shown(Event::Columns(columns)),
            Message::Warnings { texts, .. } => self.shown(Event::Warnings(texts)),
            Message::Page { more, rows, .. } => {
                self.answered = !more;
                self.asked = self.asked.saturating_sub(1);
                let mut events = self.apply(Input::Block(id), Some(rows.0));
                events.extend(self.apply(Input::Taken(id), None));
                events.extend(self.apply(Input::Returned { id, more }, None));
                if more && self.query.phase() == Phase::Waiting {
                    // a failure to ask shows when the next page is wanted
                    if self.read_ahead {
                        self.ask(AHEAD);
                    }
                    events.push(Event::More);
                }
                events
            }
            Message::Done { updated, .. } => {
                self.answered = true;
                let mut events = Vec::new();
                if let Some(updated) = updated {
                    events.extend(self.shown(Event::Updated(updated)));
                }
                events.extend(self.apply(Input::Returned { id, more: false }, None));
                events
            }
            Message::Cancelled { applied, .. } => {
                self.answered = true;
                let input = if applied {
                    Input::Returned { id, more: false }
                } else {
                    Input::Failed(id)
                };
                self.apply(input, None)
            }
            Message::Failed(failure) => {
                self.answered = true;
                let lost = failure.kind == ErrorKind::ConnectionLost
                    || failure.outcome == Outcome::Unknown;
                let input = if lost {
                    Input::ConnectionLost(id)
                } else {
                    Input::Failed(id)
                };
                self.ended(input, Problem::Database(failure))
            }
            // the channel refuses what only the client sends
            _ => Vec::new(),
        }
    }

    /// The event, unless the user no longer wants to see anything of the statement.
    fn shown(&self, event: Event) -> Vec<Event> {
        if self.query.phase() == Phase::Over {
            Vec::new()
        } else {
            vec![event]
        }
    }

    fn gone(&mut self, gone: Gone) -> Vec<Event> {
        self.answered = true;
        let id = self.query.id();
        let input = if gone.outcome == Outcome::Unknown {
            Input::ConnectionLost(id)
        } else {
            Input::Failed(id)
        };
        self.ended(input, Problem::Worker(gone))
    }

    fn ended(&mut self, input: Input, problem: Problem) -> Vec<Event> {
        let mut events = self.apply(input, None);
        for event in &mut events {
            if let Event::Ended { error, .. } = event {
                *error = Some(problem);
                break;
            }
        }
        events
    }

    fn apply(&mut self, input: Input, mut rows: Option<Vec<Vec<Value>>>) -> Vec<Event> {
        let intents = self.query.apply(input);
        // "Release, then execute the next page" keeps the result: the next page is fetched.
        let next_page = intents
            .iter()
            .any(|intent| matches!(intent, Intent::Execute { .. }));
        let mut events = Vec::new();
        for intent in intents {
            match intent {
                Intent::Execute { id, .. } => {
                    // one is enough unless more were asked for already
                    if !self.ask(1) {
                        events.extend(self.apply(Input::ConnectionLost(id), None));
                    }
                }
                Intent::Publish(_) => events.extend(rows.take().map(Event::Rows)),
                Intent::CancelStatement(_) => {
                    if let Some(link) = self.link.as_mut().filter(|_| !self.answered) {
                        link.cancel();
                    }
                }
                Intent::Release(_) if next_page => {}
                Intent::Release(_) => {
                    if let Some(link) = self.link.as_mut().filter(|_| !self.answered) {
                        link.close();
                        self.answered = true;
                    }
                }
                Intent::Report(end) => events.push(Event::Ended { end, error: None }),
                // one block for each execution is shown at a time
                Intent::ReadMore(_) => {}
            }
        }
        events
    }
}

/// What ends or configures a transaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transaction {
    Commit,
    Rollback,
    /// Switching it on commits the open transaction.
    AutoCommit(bool),
}

/// Sends the request and waits for its end. After an error with [`Outcome::Unknown`] the change
/// may or may not be in the database, and it must not be sent again by itself.
pub fn transaction(
    worker: &Supervisor,
    session: Session,
    action: Transaction,
    timeout: Duration,
) -> Result<(), (Outcome, Problem)> {
    let sent = worker.on(session, |request, session| match action {
        Transaction::Commit => Message::Commit { request, session },
        Transaction::Rollback => Message::Rollback { request, session },
        Transaction::AutoCommit(on) => Message::AutoCommit {
            request,
            session,
            on,
        },
    });
    let mut request = sent.map_err(|gone| (gone.outcome, Problem::Worker(gone)))?;
    let reply = request.next_timeout(timeout);
    if reply.is_none() {
        // a worker which hangs is stopped, so that it cannot act later
        worker.kill();
    }
    finished(action, reply.unwrap_or_else(|| request.receive()))
}

/// Keeps the connection of the session alive; an error means that it no longer works. No
/// transaction is begun.
pub fn ping(worker: &Supervisor, session: Session, timeout: Duration) -> Result<(), String> {
    let mut request = worker
        .on(session, |request, session| Message::Ping {
            request,
            session,
        })
        .map_err(|gone| gone.error.to_string())?;
    match request.next_timeout(timeout) {
        Some(Ok(Message::Done { .. })) => Ok(()),
        Some(Ok(Message::Failed(failure))) => Err(failure.message.0),
        Some(Err(gone)) => Err(gone.error.to_string()),
        _ => Err("The connection did not answer".to_owned()),
    }
}

fn finished(action: Transaction, reply: Result<Message, Gone>) -> Result<(), (Outcome, Problem)> {
    match reply {
        Ok(Message::Done { .. }) => Ok(()),
        Ok(Message::Failed(failure)) => Err((failure.outcome, Problem::Database(failure))),
        Err(gone) => Err((gone.outcome, Problem::Worker(gone))),
        Ok(other) => {
            let gone = Gone {
                outcome: Outcome::Unknown,
                error: bobr_core::Error::new(
                    bobr_core::ErrorCode::Database,
                    format!("Unexpected reply to {action:?}: {other:?}"),
                ),
            };
            Err((gone.outcome, Problem::Worker(gone)))
        }
    }
}

#[cfg(test)]
mod tests {
    use bobr_core::{Error, ErrorCode};

    use super::*;

    /// What was asked of the worker.
    #[derive(Default)]
    struct Asked {
        fetches: u32,
        cancels: u32,
        closes: u32,
    }

    impl Link for Asked {
        fn fetch(&mut self, _: u64, _: u64) -> bool {
            self.fetches += 1;
            true
        }

        fn cancel(&mut self) {
            self.cancels += 1;
        }

        fn close(&mut self) {
            self.closes += 1;
        }
    }

    fn started() -> Execution<Asked> {
        Execution::sent(Ok(Asked::default()), 1, 1, 2).0
    }

    fn page(more: bool) -> Result<Message, Gone> {
        Ok(Message::Page {
            request: 1,
            page: 1,
            more,
            rows: Hidden(vec![vec![Value::Int(1)]]),
        })
    }

    fn asked(execution: &Execution<Asked>) -> (u32, u32, u32) {
        let link = execution.link.as_ref().expect("a link");
        (link.fetches, link.cancels, link.closes)
    }

    fn ends(events: &[Event]) -> Vec<End> {
        events
            .iter()
            .filter_map(|e| match e {
                Event::Ended { end, .. } => Some(*end),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn pages_come_from_one_execution() {
        let mut execution = started();
        let first = execution.reply(page(true));
        assert!(matches!(first[..], [Event::Rows(_), Event::More]));
        assert!(execution.next_page().is_empty());
        assert_eq!(asked(&execution), (1, 0, 0));
        let last = execution.reply(page(false));
        assert!(matches!(last[0], Event::Rows(_)));
        assert_eq!(ends(&last), [End::Completed]);
        assert!(execution.close().is_empty());
        assert_eq!(asked(&execution), (1, 0, 0), "nothing is left to release");
    }

    #[test]
    fn a_result_read_to_its_end_is_asked_for_ahead() {
        let mut execution = started();
        assert!(matches!(execution.reply(page(true))[..], [_, Event::More]));
        execution.read_ahead();
        assert_eq!(asked(&execution), (2, 0, 0));
        // the second of them is already on the way
        assert!(execution.next_page().is_empty());
        assert!(matches!(execution.reply(page(true))[..], [_, Event::More]));
        assert_eq!(asked(&execution), (3, 0, 0));
        assert!(execution.next_page().is_empty());
        assert_eq!(ends(&execution.reply(page(false))), [End::Completed]);
        assert_eq!(asked(&execution), (3, 0, 0));
    }

    #[test]
    fn a_canceled_statement_shows_no_late_rows_and_releases_once() {
        let mut execution = started();
        assert!(execution.cancel().is_empty());
        assert!(execution.cancel().is_empty());
        // the driver did not stop in time
        let late = execution.reply(page(true));
        assert!(!late.iter().any(|e| matches!(e, Event::Rows(_))));
        assert_eq!(ends(&late), [End::Canceled { applied: true }]);
        assert!(execution.close().is_empty());
        assert_eq!(asked(&execution), (0, 1, 1));
    }

    #[test]
    fn a_driver_which_does_not_cancel_reports_that_the_change_was_made() {
        let mut execution = started();
        execution.cancel();
        let events = execution.reply(Ok(Message::Done {
            request: 1,
            updated: Some(3),
        }));
        assert!(matches!(events[0], Event::Updated(3)));
        assert_eq!(ends(&events), [End::Canceled { applied: true }]);
    }

    #[test]
    fn a_closed_tab_releases_the_result_and_reports_nothing() {
        let mut execution = started();
        execution.reply(page(true));
        assert!(execution.close().is_empty());
        assert!(execution.close().is_empty());
        assert!(execution.next_page().is_empty());
        assert_eq!(asked(&execution), (0, 0, 1));

        let mut running = started();
        running.close();
        assert!(running.reply(page(false)).is_empty());
        assert_eq!(asked(&running), (0, 1, 0));
    }

    #[test]
    fn a_lost_connection_is_an_unknown_outcome_and_nothing_is_sent_again() {
        let gone = || Gone {
            outcome: Outcome::Unknown,
            error: Error::new(ErrorCode::Database, "lost"),
        };
        let mut execution = started();
        let events = execution.reply(Err(gone()));
        assert!(matches!(
            events[..],
            [Event::Ended {
                end: End::Unknown,
                error: Some(Problem::Worker(_))
            }]
        ));
        assert!(execution.next_page().is_empty());
        assert!(execution.cancel().is_empty());
        assert_eq!(asked(&execution), (0, 0, 0));

        let commit = finished(Transaction::Commit, Err(gone()));
        assert!(matches!(commit, Err((Outcome::Unknown, _))));
    }

    #[test]
    fn a_dangerous_statement_is_recognized() {
        for (sql, expected) in [
            ("delete from t", Some(Danger::AllRows)),
            ("update t set a = 1", Some(Danger::AllRows)),
            ("delete from t where id = 1", None),
            (
                "update t set a = (select max(a) from t where b) ",
                Some(Danger::AllRows),
            ),
            (
                "with d as (delete from t returning *) select * from d where 1 = 1",
                Some(Danger::AllRows),
            ),
            ("select * from t for update", None),
            (
                "insert into t values (1) on conflict do update set a = 1",
                None,
            ),
            ("drop table t", Some(Danger::Destroys)),
            ("truncate t", Some(Danger::Destroys)),
            ("select 'delete from t'", None),
        ] {
            assert_eq!(danger(Grammar::PostgreSql, sql), expected, "{sql}");
        }
    }
}
