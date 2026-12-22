//! The pages of a PostgreSQL connection, read by the provider on the worker process.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use bobr_catalog::{Answer, ConnectionId, Key, Request, Segment};
use bobr_core::Error;
use bobr_jdbc::supervisor::{Session, Supervisor};
use bobr_providers::pg;

use super::{ObjectRef, Source};

pub struct PgSource {
    worker: Arc<Supervisor>,
    /// A session of its own: reading DDL changes its search path for a moment.
    session: Session,
    /// One read at a time, so that no list is read while the search path is changed.
    reading: Mutex<()>,
    timeout: Duration,
}

impl PgSource {
    pub fn new(worker: Arc<Supervisor>, session: Session, timeout: Duration) -> Self {
        Self {
            worker,
            session,
            reading: Mutex::new(()),
            timeout,
        }
    }
}

impl Source for PgSource {
    fn load(&self, path: Vec<Segment>, request: Request) -> Answer {
        let _reading = self.reading.lock().unwrap_or_else(PoisonError::into_inner);
        let key = Key {
            // no catalog caches these answers, so the connection is not told apart
            connection: ConnectionId(0),
            access: "".into(),
            path,
            request,
        };
        pg::load(&self.worker, self.session, &key, self.timeout)
    }

    fn ddl(&self, object: &ObjectRef) -> Result<String, Error> {
        let _reading = self.reading.lock().unwrap_or_else(PoisonError::into_inner);
        pg::ddl(
            &self.worker,
            self.session,
            object.kind,
            &object.schema,
            &object.name,
            self.timeout,
        )
    }
}
