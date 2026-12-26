//! The workspace of the new Bobr client.
//!
//! [`legacy`] reads a DBeaver workspace without writing anything into it. [`Store`] keeps the
//! client's own copy in another directory: what was imported, script files, the open tabs and the
//! buffers which were not saved. [`secrets`] reads the passwords DBeaver saved, and only when the
//! user asks to take them over.

pub mod archive;
pub mod behavior;
mod files;
pub mod filters;
pub mod folders;
pub mod foreign;
pub mod legacy;
pub mod secrets;
mod store;
pub mod vcs;
pub mod virtual_model;

pub use files::{Buffer, Stamp, write_atomic};
pub use store::{Imported, Store};

use std::fmt;

#[derive(Debug)]
pub enum Error {
    /// A path which would leave its directory, or goes through a symbolic link.
    Unsafe(String),
    /// The file changed since it was read. Nothing was written.
    Conflict(String),
    Missing(String),
    Exists(String),
    /// Deleting needs the user's confirmation.
    Unconfirmed(String),
    /// A file of the store cannot be read as what it should be. It is left as it is.
    Broken(String),
    Io(String, std::io::Error),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Unsafe(path) => write!(f, "unsafe path: {path}"),
            Error::Conflict(path) => write!(f, "changed since it was read: {path}"),
            Error::Missing(path) => write!(f, "no such file: {path}"),
            Error::Exists(path) => write!(f, "already exists: {path}"),
            Error::Unconfirmed(path) => write!(f, "deleting needs confirmation: {path}"),
            Error::Broken(path) => write!(f, "cannot read: {path}"),
            Error::Io(path, error) => write!(f, "{path}: {error}"),
        }
    }
}

impl std::error::Error for Error {}

pub(crate) type Result<T> = std::result::Result<T, Error>;
