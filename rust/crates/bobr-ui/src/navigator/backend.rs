//! How the navigator reads a database. It asks the providers on the active connection of the
//! window, [`crate::connection`]; tests give their own answers.

use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::Duration;

use bobr_catalog::{Answer, Key};
use bobr_core::{Error, ErrorCode};
use bobr_providers::{generic, pg};

use crate::connection::Active;

const TIMEOUT: Duration = Duration::from_secs(60);

/// Called once, from any thread.
pub type Reply<T> = Box<dyn FnOnce(T) + Send>;

/// The calls return at once and answer later.
pub trait Backend: Send + Sync {
    fn load(&self, provider: String, key: Key, reply: Reply<Answer>);
    /// The connection which the next loads use.
    fn active(&self, _: Option<Arc<Active>>) {}
}

#[derive(Default)]
pub struct ActiveBackend(Mutex<Option<Arc<Active>>>);

impl ActiveBackend {
    fn current(&self) -> Option<Arc<Active>> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

impl Backend for ActiveBackend {
    fn load(&self, provider: String, key: Key, reply: Reply<Answer>) {
        let active = self.current();
        // The worker runs the requests of one session in turn, so this waits for a statement
        thread::spawn(move || {
            reply(match active {
                Some(active) if provider == pg::ID => {
                    pg::load(&active.worker, active.session, &key, TIMEOUT)
                }
                Some(active) => generic::load(&active.worker, active.session, &key, TIMEOUT),
                None => Answer::Failed(Error::new(ErrorCode::Database, "Not connected")),
            });
        });
    }

    fn active(&self, active: Option<Arc<Active>>) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = active;
    }
}
