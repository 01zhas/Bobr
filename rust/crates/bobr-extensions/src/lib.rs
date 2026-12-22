//! Extension API of Bobr, the successor of the OSGi extension registry.
//!
//! Extensions are compiled into the client and registered in code. Rust has no stable ABI, so
//! nothing here loads a library. Code from third parties needs a process or WASM boundary, see
//! `docs/bobr/extensions.md`.

mod api;
mod registry;

pub use api::{
    API_VERSION, ApiVersion, Command, ConnectionInfo, Context, Contribution, Exporter, Extension,
    Host, Manifest, Permission, Row, Secret,
};
pub use registry::Registry;
