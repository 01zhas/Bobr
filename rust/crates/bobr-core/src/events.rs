//! What a job tells its consumer.

use crate::Error;

/// One message from a job. [`Event::Finished`] comes exactly once and is the last one.
#[derive(Debug)]
pub enum Event<T> {
    /// A portion of the result, in the order the job published it.
    Data(T),
    Finished(Outcome),
}

/// The final state of a job.
#[derive(Debug)]
pub enum Outcome {
    Completed,
    /// The job was canceled before it finished, whatever its work returned afterwards.
    Canceled,
    Failed(Error),
}

/// The last progress a job reported. Only the latest value is kept, so it never fills a queue.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Progress {
    pub done: u64,
    pub total: Option<u64>,
}
