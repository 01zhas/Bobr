//! Domain core of Bobr.
//!
//! This crate knows nothing about the JVM, FFI or the UI. Adapters live in their own crates.

pub mod csv;
mod error;
pub mod hex;
pub mod local_order;
pub mod quick_filter;
mod redact;

pub use error::{Error, ErrorCode};
pub use redact::redact;
