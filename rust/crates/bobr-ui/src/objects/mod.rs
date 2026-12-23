//! The properties window of a database object, as the object editor of DBeaver: its
//! properties, columns, keys, indexes, partitions, triggers, rights and DDL. A change is shown
//! as its statement and runs only after the user says so.

mod changes;
pub mod compare;
pub mod create;
mod diff;
mod model;
mod panel;
pub mod pg;
pub mod tools;
mod view;

use bobr_catalog::compare::Schema;
use bobr_catalog::{Answer, Request, Segment};
use bobr_core::Error;

pub use changes::{Action, Refusal, statement};
pub use diff::compare;
pub use model::{Content, Matrix, ObjectRef, Page, Sheet, key_columns, source_text};
pub use panel::ObjectPanel;
pub(crate) use panel::register;
pub use view::{KeepTask, ObjectView};

/// The title of a folder of the navigator.
pub(crate) fn group_label(kind: bobr_catalog::ObjectKind) -> String {
    crate::i18n::tr(crate::navigator::model::group_key(kind))
}

/// Where the window reads from. The calls block and come from a background thread.
pub trait Source: Send + Sync + 'static {
    fn load(&self, path: Vec<Segment>, request: Request) -> Answer;

    /// The script which creates the object again.
    fn ddl(&self, object: &ObjectRef) -> Result<String, Error>;

    /// Runs one statement which changes the database.
    fn apply(&self, sql: &str) -> Result<(), Error>;

    /// The structure of the database, read with the search path on `schema`.
    fn snapshot(&self, schema: &str) -> Result<Schema, Error>;
}
