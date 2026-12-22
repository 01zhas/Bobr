//! The state that one job shares with its consumer: a bounded queue of results, cancellation
//! and the final outcome.

use std::collections::VecDeque;
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use crate::events::{Event, Outcome, Progress};

pub(super) type Hook = Box<dyn FnOnce() + Send>;

pub(super) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

struct State<T> {
    data: VecDeque<T>,
    progress: Option<Progress>,
    canceled: bool,
    finished: bool,
    /// Present from the end of the job until the consumer takes it.
    outcome: Option<Outcome>,
    hooks: Vec<(u64, Hook)>,
    next_hook: u64,
}

pub(super) struct Mailbox<T> {
    state: Mutex<State<T>>,
    changed: Condvar,
    capacity: usize,
    notify: Box<dyn Fn() + Send + Sync>,
}

/// The part of a mailbox that does not depend on the type of the results.
pub(super) trait Cancel: Send + Sync {
    fn cancel(&self);
    /// Ends a job whose work never started.
    fn finish_canceled(&self);
}

impl<T: Send> Cancel for Mailbox<T> {
    fn finish_canceled(&self) {
        self.finish(Outcome::Canceled);
    }

    fn cancel(&self) {
        let hooks = {
            let mut state = lock(&self.state);
            if state.canceled || state.finished {
                return;
            }
            state.canceled = true;
            // Nothing is published after cancellation, also not what already waits in the queue
            state.data.clear();
            std::mem::take(&mut state.hooks)
        };
        self.changed.notify_all();
        if !hooks.is_empty() {
            // A hook may block, as a driver call does, and the caller may be the UI thread.
            // If no thread can start, the job still sees the flag.
            let _ = thread::Builder::new()
                .name("job cancel".into())
                .spawn(move || hooks.into_iter().for_each(|(_, hook)| hook()));
        }
    }
}

impl<T> Mailbox<T> {
    pub(super) fn new(capacity: usize, notify: Box<dyn Fn() + Send + Sync>) -> Self {
        Self {
            state: Mutex::new(State {
                data: VecDeque::new(),
                progress: None,
                canceled: false,
                finished: false,
                outcome: None,
                hooks: Vec::new(),
                next_hook: 0,
            }),
            changed: Condvar::new(),
            capacity,
            notify,
        }
    }

    pub(super) fn is_canceled(&self) -> bool {
        lock(&self.state).canceled
    }

    pub(super) fn is_finished(&self) -> bool {
        lock(&self.state).finished
    }

    /// Waits for room in the queue. Gives the item back if the job is canceled.
    pub(super) fn publish(&self, item: T) -> Result<(), T> {
        let mut state = lock(&self.state);
        while !state.canceled && state.data.len() >= self.capacity {
            state = self
                .changed
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
        if state.canceled {
            return Err(item);
        }
        state.data.push_back(item);
        drop(state);
        self.changed.notify_all();
        (self.notify)();
        Ok(())
    }

    pub(super) fn set_progress(&self, progress: Progress) {
        let mut state = lock(&self.state);
        if !state.canceled {
            state.progress = Some(progress);
            drop(state);
            (self.notify)();
        }
    }

    pub(super) fn progress(&self) -> Option<Progress> {
        lock(&self.state).progress
    }

    /// Returns the key that removes the hook, or runs it at once if the job is already canceled.
    pub(super) fn add_hook(&self, hook: Hook) -> Option<u64> {
        let mut state = lock(&self.state);
        if state.canceled {
            drop(state);
            hook();
            return None;
        }
        let key = state.next_hook;
        state.next_hook += 1;
        state.hooks.push((key, hook));
        Some(key)
    }

    pub(super) fn remove_hook(&self, key: u64) {
        let removed = {
            let mut state = lock(&self.state);
            state
                .hooks
                .iter()
                .position(|(k, _)| *k == key)
                .map(|at| state.hooks.swap_remove(at))
        };
        // Dropped outside the lock: it may own something with a slow or re-entrant destructor
        drop(removed);
    }

    /// Records the only final state of the job. Later calls change nothing.
    pub(super) fn finish(&self, outcome: Outcome) {
        let hooks = {
            let mut state = lock(&self.state);
            if state.finished {
                return;
            }
            state.finished = true;
            state.outcome = Some(if state.canceled {
                Outcome::Canceled
            } else {
                outcome
            });
            std::mem::take(&mut state.hooks)
        };
        drop(hooks);
        self.changed.notify_all();
        (self.notify)();
    }

    /// The next event, waiting for it at most `timeout`.
    pub(super) fn next(&self, timeout: Duration) -> Option<Event<T>> {
        let deadline = Instant::now().checked_add(timeout);
        let mut state = lock(&self.state);
        loop {
            if let Some(item) = state.data.pop_front() {
                drop(state);
                self.changed.notify_all();
                return Some(Event::Data(item));
            }
            if state.finished {
                return state.outcome.take().map(Event::Finished);
            }
            let left = deadline.map_or(timeout, |d| d.saturating_duration_since(Instant::now()));
            if left.is_zero() {
                return None;
            }
            state = self
                .changed
                .wait_timeout(state, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }
}
