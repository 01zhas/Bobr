//! Domain core of Bobr.
//!
//! This crate knows nothing about the JVM, FFI or the UI. Adapters live in their own crates.

mod error;
mod redact;

pub use error::{Error, ErrorCode};
pub use redact::redact;
