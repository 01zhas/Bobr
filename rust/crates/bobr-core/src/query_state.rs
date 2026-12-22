//! What a single query may do next: publish rows, cancel, release its statement, end.
//!
//! Java owns the connection, the statement and the result set. It reports what happened as an
//! [`Input`] and carries out the returned [`Intent`]s. This module calls nothing and keeps no SQL
//! and no values. The rules come from the lifecycle recorded in DBeaver (BOBR-60), with these
//! intended differences:
//!
//! - One execution per start or next page. A lost connection ends the query with an unknown
//!   outcome, nothing is executed again (DBeaver does, BOBR-181).
//! - Cancel also asks to cancel the statement while rows are read, and no rows are published
//!   after it (DBeaver does neither, BOBR-182).
//! - A canceled, failed or closed query releases its statement, also with "keep statement open".

/// The query which an input belongs to. Java echoes it from [`Intent::Execute`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Id {
    /// Changes with every new connection of the data source.
    pub generation: u64,
    pub operation: u64,
    /// The first page is 0.
    pub page: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Input {
    /// The user runs the query.
    Start,
    /// The user wants the rows after the last page.
    NextPage,
    /// The user cancels.
    Cancel,
    /// The editor closes or runs another query.
    Close,
    /// The consumer took a published block.
    Taken(Id),
    /// Java read a block of rows.
    Block(Id),
    /// The Java call returned normally. `more` tells whether rows are left.
    Returned { id: Id, more: bool },
    /// The Java call returned with an error of the statement.
    Failed(Id),
    /// The connection is gone, during a call or between calls.
    ConnectionLost(Id),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Intent {
    /// Execute the statement for this page. Java may send `blocks` blocks before it must wait
    /// for [`Intent::ReadMore`].
    Execute { id: Id, blocks: u32 },
    /// Java may send one more block.
    ReadMore(Id),
    /// Show the block which came with this input.
    Publish(Id),
    /// Call `Statement.cancel`. The query is over only when the Java call returns.
    CancelStatement(Id),
    /// Close the result set and the statement.
    Release(Id),
    /// Tell the user how the query ended. Comes at most once and not after [`Input::Close`].
    Report(Outcome),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Completed,
    /// `applied`: the statement still ran to its end, so its changes are in the database.
    Canceled {
        applied: bool,
    },
    Failed,
    /// The connection was lost while the statement ran: it may or may not have taken effect.
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    New,
    /// A Java call runs.
    Running,
    /// A page is complete and rows are left.
    Waiting,
    Over,
}

#[derive(Debug, Clone)]
pub struct Query {
    id: Id,
    keep_open: bool,
    limit: u32,
    phase: Phase,
    /// Published blocks which the consumer has not taken.
    pending: u32,
    /// Blocks Java may still send.
    credit: u32,
    statement: bool,
    canceled: bool,
    /// `CancelStatement` is already sent to the running call.
    stopped: bool,
    closed: bool,
    /// The outcome is already reported while the Java call still runs.
    reported: bool,
}

impl Query {
    /// `limit` is the number of blocks which may wait for the consumer, at least one.
    pub fn new(generation: u64, operation: u64, keep_open: bool, limit: u32) -> Self {
        Self {
            id: Id {
                generation,
                operation,
                page: 0,
            },
            keep_open,
            limit: limit.max(1),
            phase: Phase::New,
            pending: 0,
            credit: 0,
            statement: false,
            canceled: false,
            stopped: false,
            closed: false,
            reported: false,
        }
    }

    pub fn phase(&self) -> Phase {
        self.phase
    }

    /// The id of the page which runs or ran last.
    pub fn id(&self) -> Id {
        self.id
    }

    /// Applies one input. Inputs of another connection, query or page change nothing.
    pub fn apply(&mut self, input: Input) -> Vec<Intent> {
        let mut out = Vec::new();
        match input {
            Input::Start if self.phase == Phase::New && !self.closed => self.execute(&mut out),
            Input::NextPage if self.phase == Phase::Waiting && !self.closed => {
                // The statement of the last page goes before the next one
                self.release(&mut out);
                self.id.page += 1;
                self.execute(&mut out);
            }
            Input::Cancel if self.phase == Phase::Running => self.cancel(&mut out),
            Input::Close if !self.closed => {
                self.closed = true;
                if self.phase == Phase::Running {
                    self.cancel(&mut out);
                } else {
                    self.release(&mut out);
                    self.phase = Phase::Over;
                }
            }
            Input::Taken(id) if id == self.id && self.pending > 0 => {
                self.pending -= 1;
                if self.phase == Phase::Running && !self.stopping() {
                    self.credit += 1;
                    out.push(Intent::ReadMore(id));
                }
            }
            Input::Block(id) if id == self.id && self.phase == Phase::Running => {
                if self.stopping() {
                    // Late rows of a canceled query
                } else if self.credit == 0 {
                    // Java did not wait: stop instead of growing without bound
                    self.report(Outcome::Failed, &mut out);
                    self.cancel(&mut out);
                } else {
                    self.credit -= 1;
                    self.pending += 1;
                    out.push(Intent::Publish(id));
                }
            }
            Input::Returned { id, more } if id == self.id && self.phase == Phase::Running => {
                if self.canceled {
                    self.end(Outcome::Canceled { applied: true }, &mut out);
                } else if self.closed {
                    self.end(Outcome::Completed, &mut out);
                } else if more {
                    self.phase = Phase::Waiting;
                    if !self.keep_open {
                        self.release(&mut out);
                    }
                } else if self.keep_open {
                    // The statement stays until Close
                    self.phase = Phase::Over;
                    self.report(Outcome::Completed, &mut out);
                } else {
                    self.end(Outcome::Completed, &mut out);
                }
            }
            Input::Failed(id) if id == self.id && self.phase == Phase::Running => {
                let outcome = if self.canceled {
                    Outcome::Canceled { applied: false }
                } else {
                    Outcome::Failed
                };
                self.end(outcome, &mut out);
            }
            Input::ConnectionLost(id) if id.generation == self.id.generation => {
                if id.operation != self.id.operation {
                } else if self.phase == Phase::Running {
                    self.end(Outcome::Unknown, &mut out);
                } else {
                    // Nothing runs, so the outcome is known. The next page cannot be read.
                    if self.phase == Phase::Waiting {
                        self.report(Outcome::Failed, &mut out);
                    }
                    self.release(&mut out);
                    self.phase = Phase::Over;
                }
            }
            _ => {}
        }
        out
    }

    fn stopping(&self) -> bool {
        self.canceled || self.closed || self.reported
    }

    fn execute(&mut self, out: &mut Vec<Intent>) {
        self.phase = Phase::Running;
        self.statement = true;
        // Blocks which wait from the last page still count
        self.credit = self.limit.saturating_sub(self.pending);
        self.pending = 0;
        out.push(Intent::Execute {
            id: self.id,
            blocks: self.credit,
        });
    }

    fn cancel(&mut self, out: &mut Vec<Intent>) {
        // A query which failed by itself keeps that outcome
        self.canceled |= !self.reported;
        if !std::mem::replace(&mut self.stopped, true) {
            out.push(Intent::CancelStatement(self.id));
        }
    }

    fn release(&mut self, out: &mut Vec<Intent>) {
        if std::mem::take(&mut self.statement) {
            out.push(Intent::Release(self.id));
        }
    }

    fn report(&mut self, outcome: Outcome, out: &mut Vec<Intent>) {
        if !self.closed && !std::mem::replace(&mut self.reported, true) {
            out.push(Intent::Report(outcome));
        }
    }

    fn end(&mut self, outcome: Outcome, out: &mut Vec<Intent>) {
        self.phase = Phase::Over;
        self.release(out);
        self.report(outcome, out);
    }
}
