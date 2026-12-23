//! How the navigator reads a database. It asks the providers on the open connections of the
//! window, [`crate::connection`]; tests give their own answers.

use std::sync::Arc;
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
    /// Reads from the open connection of the profile, if it has one.
    fn load(&self, from: Option<Arc<Active>>, provider: String, key: Key, reply: Reply<Answer>);
}

pub struct ActiveBackend;

impl Backend for ActiveBackend {
    fn load(&self, from: Option<Arc<Active>>, provider: String, key: Key, reply: Reply<Answer>) {
        // The worker runs the requests of one session in turn, so this waits for a statement
        thread::spawn(move || {
            reply(match from {
                Some(active) if provider == pg::ID => {
                    match active.session_of(pg::within(&key.path).0) {
                        Ok(session) => pg::load(&active.worker, session, &key, TIMEOUT),
                        Err(error) => Answer::Failed(Error::new(ErrorCode::Database, error)),
                    }
                }
                Some(active) => generic::load(&active.worker, active.session, &key, TIMEOUT),
                None => Answer::Failed(Error::new(ErrorCode::Database, "Not connected")),
            });
        });
    }
}
