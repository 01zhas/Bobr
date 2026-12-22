//! Background jobs for windows and the command line, in place of Eclipse Jobs.
//!
//! A [`Dispatcher`] runs a fixed number of jobs at once and holds a fixed number more. Use one
//! dispatcher for blocking input and output and another one for computations, so that slow
//! databases do not stop the computations.
//!
//! Cancellation is cooperative, as for `AbstractJob` in DBeaver: it sets a flag, stops publication
//! and runs the hooks of the job. The job is over only when its work returns. A thread that does
//! not return cannot be killed, [`Dispatcher::shutdown`] reports it instead.

mod mailbox;

use std::collections::{HashMap, VecDeque};
use std::panic::{self, AssertUnwindSafe};
use std::sync::{Arc, Condvar, Mutex, PoisonError, Weak};
use std::thread;
use std::time::{Duration, Instant};

use crate::events::{Event, Outcome, Progress};
use crate::{Error, ErrorCode};
use mailbox::{Cancel, Mailbox, lock};

#[derive(Debug, Clone, Copy)]
pub struct Limits {
    /// Jobs that run at the same time.
    pub workers: usize,
    /// Jobs that wait for a worker.
    pub queued: usize,
    /// Results of one job that its consumer has not taken yet.
    pub events: usize,
}

/// Why a job was not accepted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rejected {
    /// All workers are busy and the queue is full.
    Full,
    /// The dispatcher is shut down.
    ShutDown,
}

/// The job was canceled and must stop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Canceled;

struct Pending {
    id: u64,
    mailbox: Arc<dyn Cancel>,
    run: Box<dyn FnOnce() + Send>,
}

struct Pool {
    pending: VecDeque<Pending>,
    running: HashMap<u64, Arc<dyn Cancel>>,
    /// Jobs accepted and not ended, at most `workers + queued`.
    accepted: usize,
    next_id: u64,
    shut_down: bool,
}

struct Shared {
    pool: Mutex<Pool>,
    /// A job was queued, a job ended or the dispatcher is shutting down.
    changed: Condvar,
}

pub struct Dispatcher {
    shared: Arc<Shared>,
    limits: Limits,
}

impl Dispatcher {
    /// Starts the workers. `name` is the name of their threads.
    pub fn new(name: &str, limits: Limits) -> Result<Self, Error> {
        if limits.workers == 0 || limits.events == 0 {
            return Err(Error::new(
                ErrorCode::InvalidArgument,
                "A dispatcher needs at least one worker and room for one event",
            ));
        }
        let shared = Arc::new(Shared {
            pool: Mutex::new(Pool {
                pending: VecDeque::new(),
                running: HashMap::new(),
                accepted: 0,
                next_id: 1,
                shut_down: false,
            }),
            changed: Condvar::new(),
        });
        // Dropping the dispatcher stops the workers that did start
        let dispatcher = Self { shared, limits };
        for _ in 0..limits.workers {
            let shared = dispatcher.shared.clone();
            thread::Builder::new()
                .name(name.to_owned())
                .spawn(move || work(&shared))
                .map_err(|e| {
                    Error::new(ErrorCode::Internal, "Cannot start a worker").with_cause(&e)
                })?;
        }
        Ok(dispatcher)
    }

    /// Queues a job. Never blocks on a running job.
    ///
    /// `generation` is the version of the document or window that asked for the job: a consumer
    /// compares it with its current version before it shows a result. `notify` is called after
    /// something new can be taken from the handle, mostly from a job thread, and from the
    /// canceling thread for a job that never started. A UI wakes its event loop there, so it
    /// never waits for a job.
    pub fn submit<T: Send + 'static>(
        &self,
        generation: u64,
        notify: impl Fn() + Send + Sync + 'static,
        work: impl FnOnce(&Context<T>) -> Result<(), Error> + Send + 'static,
    ) -> Result<Handle<T>, Rejected> {
        let mailbox = Arc::new(Mailbox::new(self.limits.events, Box::new(notify)));
        let mut pool = lock(&self.shared.pool);
        if pool.shut_down {
            return Err(Rejected::ShutDown);
        }
        if pool.accepted >= self.limits.workers.saturating_add(self.limits.queued) {
            return Err(Rejected::Full);
        }
        let id = pool.next_id;
        pool.next_id += 1;
        pool.accepted += 1;
        let context = Context {
            id,
            generation,
            mailbox: mailbox.clone(),
        };
        let shared = Arc::downgrade(&self.shared);
        let run = Box::new(move || {
            // Cancellation may arrive after a worker took the job and before the work starts
            if context.mailbox.is_canceled() {
                drop(work);
                release(&shared);
                context.mailbox.finish(Outcome::Canceled);
                return;
            }
            // A panic ends this job only, the worker goes on
            let result = panic::catch_unwind(AssertUnwindSafe(|| work(&context)));
            let outcome = match result {
                Ok(Ok(())) => Outcome::Completed,
                Ok(Err(error)) => Outcome::Failed(error),
                Err(_) => Outcome::Failed(Error::new(ErrorCode::Internal, "The job panicked")),
            };
            // Before the consumer learns about the end, so that it can submit the next job
            release(&shared);
            context.mailbox.finish(outcome);
        });
        pool.pending.push_back(Pending {
            id,
            mailbox: mailbox.clone(),
            run,
        });
        drop(pool);
        self.shared.changed.notify_all();
        Ok(Handle {
            id,
            generation,
            mailbox,
            shared: Arc::downgrade(&self.shared),
        })
    }

    /// Rejects new jobs, cancels all jobs and waits at most `timeout` for the running ones.
    /// Returns the number of jobs that are still running.
    pub fn shutdown(&self, timeout: Duration) -> usize {
        let (pending, running) = {
            let mut pool = lock(&self.shared.pool);
            pool.shut_down = true;
            let pending = std::mem::take(&mut pool.pending);
            (pending, pool.running.values().cloned().collect::<Vec<_>>())
        };
        self.shared.changed.notify_all();
        for job in pending {
            job.mailbox.cancel();
            end_unstarted(job);
        }
        running.iter().for_each(|job| job.cancel());

        let start = Instant::now();
        let mut pool = lock(&self.shared.pool);
        while !pool.running.is_empty() {
            let left = timeout.saturating_sub(start.elapsed());
            if left.is_zero() {
                break;
            }
            pool = self
                .shared
                .changed
                .wait_timeout(pool, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        pool.running.len()
    }
}

impl Drop for Dispatcher {
    fn drop(&mut self) {
        self.shutdown(Duration::ZERO);
    }
}

fn work(shared: &Shared) {
    let mut pool = lock(&shared.pool);
    loop {
        while pool.pending.is_empty() && !pool.shut_down {
            pool = shared
                .changed
                .wait(pool)
                .unwrap_or_else(PoisonError::into_inner);
        }
        let Some(job) = pool.pending.pop_front() else {
            return;
        };
        pool.running.insert(job.id, job.mailbox);
        drop(pool);
        // A panic of a `notify` callback must not take the worker with it
        let _ = panic::catch_unwind(AssertUnwindSafe(job.run));
        pool = lock(&shared.pool);
        pool.running.remove(&job.id);
        shared.changed.notify_all();
    }
}

/// Frees the slot of a job which is about to end.
fn release(shared: &Weak<Shared>) {
    if let Some(shared) = shared.upgrade() {
        lock(&shared.pool).accepted -= 1;
    }
}

/// Ends a job that no worker took. Its work is dropped first, so its resources are free when the
/// consumer learns that the job is over.
fn end_unstarted(job: Pending) {
    let Pending { run, mailbox, .. } = job;
    drop(run);
    mailbox.finish_canceled();
}

/// What the work of a job sees.
pub struct Context<T> {
    id: u64,
    generation: u64,
    mailbox: Arc<Mailbox<T>>,
}

impl<T: Send + 'static> Context<T> {
    pub fn id(&self) -> u64 {
        self.id
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn is_canceled(&self) -> bool {
        self.mailbox.is_canceled()
    }

    /// Hands a portion of the result to the consumer. Blocks while the consumer is behind by the
    /// whole event limit, until it takes one or the job is canceled.
    pub fn publish(&self, item: T) -> Result<(), Canceled> {
        self.mailbox.publish(item).map_err(|_| Canceled)
    }

    pub fn progress(&self, done: u64, total: Option<u64>) {
        self.mailbox.set_progress(Progress { done, total });
    }

    /// Runs `hook` once if the job is canceled while the returned guard lives: the way to
    /// interrupt a blocking call. A hook that already started may still run after the guard
    /// is gone.
    pub fn on_cancel(&self, hook: impl FnOnce() + Send + 'static) -> HookGuard<'_, T> {
        HookGuard {
            mailbox: &self.mailbox,
            key: self.mailbox.add_hook(Box::new(hook)),
        }
    }
}

pub struct HookGuard<'a, T> {
    mailbox: &'a Mailbox<T>,
    key: Option<u64>,
}

impl<T> Drop for HookGuard<'_, T> {
    fn drop(&mut self) {
        if let Some(key) = self.key {
            self.mailbox.remove_hook(key);
        }
    }
}

/// The consumer side of a job. Dropping it, as a closing window does, cancels the job.
pub struct Handle<T: Send + 'static> {
    id: u64,
    generation: u64,
    mailbox: Arc<Mailbox<T>>,
    shared: Weak<Shared>,
}

impl<T: Send + 'static> Handle<T> {
    pub fn id(&self) -> u64 {
        self.id
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Asks the job to stop. A job that waits for a worker ends here, a running one ends when
    /// its work returns. A finished job does not change.
    pub fn cancel(&self) {
        self.mailbox.cancel();
        let Some(shared) = self.shared.upgrade() else {
            return;
        };
        let unstarted = {
            let mut pool = lock(&shared.pool);
            pool.pending
                .iter()
                .position(|job| job.id == self.id)
                .and_then(|at| pool.pending.remove(at))
        };
        if let Some(job) = unstarted {
            lock(&shared.pool).accepted -= 1;
            end_unstarted(job);
        }
    }

    /// The next event if one is ready.
    pub fn try_next(&self) -> Option<Event<T>> {
        self.mailbox.next(Duration::ZERO)
    }

    /// The next event, waiting for it at most `timeout`. Not for a UI thread.
    pub fn next_timeout(&self, timeout: Duration) -> Option<Event<T>> {
        self.mailbox.next(timeout)
    }

    pub fn progress(&self) -> Option<Progress> {
        self.mailbox.progress()
    }

    pub fn is_finished(&self) -> bool {
        self.mailbox.is_finished()
    }
}

impl<T: Send + 'static> Drop for Handle<T> {
    fn drop(&mut self) {
        self.cancel();
    }
}
