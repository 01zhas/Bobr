//! The sessions and locks of a server, as the session manager and the lock manager of DBeaver,
//! and the jobs of pgAgent.
//! The lists are read again every few seconds while the tab is drawn. A session is stopped only
//! after the user has confirmed it, and only if it is still the one which was shown.

mod view;

use std::sync::Arc;
use std::time::Duration;

use bobr_core::{Error, ErrorCode};
use bobr_jdbc::supervisor::{Session, Supervisor};
use bobr_providers::pg::agent::{self, AgentJob, JobChange};
use bobr_providers::pg::{self, Lock, ServerSession, Stop};

pub(crate) use view::register;
pub use view::{AdminPanel, AdminView, PANEL, Page};

const TIMEOUT: Duration = Duration::from_secs(30);

/// Where the lists come from. The calls block and come from a background thread.
pub trait Source: Send + Sync + 'static {
    fn load(&self) -> Result<(Vec<ServerSession>, Vec<Lock>), Error>;

    fn stop(&self, how: Stop, target: &ServerSession) -> Result<(), Error>;

    /// The plan of the statement of `target`, as lines. The statement does not run.
    fn explain(&self, _: &ServerSession) -> Result<Vec<String>, Error> {
        Ok(Vec::new())
    }

    /// The jobs of pgAgent.
    fn jobs(&self) -> Result<Vec<AgentJob>, Error> {
        Ok(Vec::new())
    }

    fn change(&self, _: &JobChange) -> Result<(), Error> {
        Ok(())
    }
}

/// PostgreSQL, read on a session which nothing else uses, so that a long statement of an editor
/// does not hold the lists back.
pub struct PgAdmin {
    worker: Arc<Supervisor>,
    session: Session,
}

impl PgAdmin {
    pub fn new(worker: Arc<Supervisor>, session: Session) -> Self {
        Self { worker, session }
    }
}

impl Source for PgAdmin {
    fn load(&self) -> Result<(Vec<ServerSession>, Vec<Lock>), Error> {
        let sessions = pg::sessions(&self.worker, self.session, TIMEOUT)?;
        let locks = pg::locks(&self.worker, self.session, TIMEOUT)?;
        Ok((sessions, locks))
    }

    fn stop(&self, how: Stop, target: &ServerSession) -> Result<(), Error> {
        pg::stop(&self.worker, self.session, how, target, TIMEOUT)
    }

    fn explain(&self, target: &ServerSession) -> Result<Vec<String>, Error> {
        // a table of the same name in another database would give a wrong plan
        if pg::database(&self.worker, self.session, TIMEOUT)? != target.database {
            return Err(Error::new(
                ErrorCode::InvalidArgument,
                "The session works in another database",
            ));
        }
        let plan = pg::explain(
            &self.worker,
            self.session,
            &target.query,
            false,
            true,
            TIMEOUT,
        )?;
        Ok(plan.lines())
    }

    fn jobs(&self) -> Result<Vec<AgentJob>, Error> {
        agent::jobs(&self.worker, self.session, TIMEOUT)
    }

    fn change(&self, change: &JobChange) -> Result<(), Error> {
        agent::change(&self.worker, self.session, change, TIMEOUT)
    }
}
