//! The new client's side of JDBC, which runs in a separate local Java process.
//!
//! [`protocol`] is the contract with that process. Its Java side and the shared corpus are in
//! `jdbc-worker/protocol`. Starting and watching the process is not here yet.

pub mod apply;
pub mod execution;
pub mod protocol;
pub mod script;
pub mod supervisor;
