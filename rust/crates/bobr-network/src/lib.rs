//! The network path of a database connection in the native client.
//!
//! [`ssh`] opens a tunnel, optionally through a SOCKS5 proxy. [`tls`] turns TLS settings into
//! properties of the JDBC driver, which does the TLS itself in the worker. Nothing here turns a
//! check off to make a connection work, and no message carries a password or a key.

pub mod ssh;
pub mod tls;
