//! Backup and restore of a PostgreSQL database with its own programs, as the "Tools" of DBeaver.
//! A restore is confirmed before it starts. Closing the tab cancels the job of the tab.

mod list;
pub mod saved;
mod view;

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use bobr_core::Error;
use bobr_jdbc::supervisor::{Session, Supervisor};
use bobr_providers::pg::dump::{self, Job, Server};

pub use list::{For, PANEL as TASKS_PANEL, TasksPanel, TasksView};
pub use view::{DumpPanel, DumpView, Kind, PANEL, Saver};

pub(crate) fn register(cx: &mut gpui_kit::App) {
    view::register(cx);
    list::register(cx);
}

const TIMEOUT: Duration = Duration::from_secs(30);

/// What runs a job. The call blocks until it ends and comes from a thread of its own.
pub trait Runner: Send + Sync + 'static {
    fn run(
        &self,
        job: &Job,
        programs: Option<&Path>,
        cancel: &AtomicBool,
        line: &mut dyn FnMut(&str),
    ) -> Result<(), Error>;
}

/// The programs of PostgreSQL, against the server of an open connection.
pub struct PgPrograms {
    worker: Arc<Supervisor>,
    session: Session,
    server: Server,
}

impl PgPrograms {
    /// `session` asks the server its version.
    pub fn new(worker: Arc<Supervisor>, session: Session, server: Server) -> Self {
        Self {
            worker,
            session,
            server,
        }
    }
}

impl Runner for PgPrograms {
    fn run(
        &self,
        job: &Job,
        programs: Option<&Path>,
        cancel: &AtomicBool,
        line: &mut dyn FnMut(&str),
    ) -> Result<(), Error> {
        let needed = dump::server_major(&self.worker, self.session, TIMEOUT)?;
        dump::run(job, &self.server, needed, programs, cancel, line)
    }
}
