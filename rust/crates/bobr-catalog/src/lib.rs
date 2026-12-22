//! Metadata catalog of the new Bobr client: what the navigator, completion and search read.
//!
//! The crate does not talk to a database. The caller runs the loads, on any thread it likes.

mod cache;
pub mod compare;
pub mod search;
mod snapshot;

pub use cache::{Catalog, Load, Ticket};
pub use snapshot::{Answer, ConnectionId, Key, Object, ObjectKind, Request, Segment};
