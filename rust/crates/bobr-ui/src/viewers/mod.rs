//! Viewers of one cell value: text, JSON, XML, bytes and images.
//!
//! All of them look at one [`Draft`]: the source bytes and, after a change, a copy. Nothing is
//! written here; [`Draft::change`] gives the new bytes to whoever keeps the edits of the table.

pub mod draft;
pub mod hex;
pub mod markup;
pub mod picture;
mod view;

pub use draft::{Draft, Format};
pub use view::{Mode, ValueViewer};
