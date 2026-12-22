//! Domain core of Bobr.
//!
//! This crate knows nothing about the JVM, FFI or the UI. Adapters live in their own crates.

pub mod csv;
mod error;
pub mod events;
pub mod hex;
pub mod jobs;
pub mod local_order;
pub mod query_state;
pub mod quick_filter;
mod redact;

pub use error::{Error, ErrorCode};
pub use redact::redact;
