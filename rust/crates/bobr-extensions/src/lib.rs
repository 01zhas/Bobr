//! Extension API of Bobr, the successor of the OSGi extension registry.
//!
//! Extensions of the client itself are compiled in and registered in code. Rust has no stable ABI,
//! so nothing here loads a library. Code from third parties is a folder with a program which runs
//! as a process of its own, see `docs/bobr/extensions.md`.

mod api;
mod folder;
mod registry;
mod store;

pub use api::{
    API_VERSION, ApiVersion, Command, ConnectionInfo, Context, Contribution, Exporter, Extension,
    Host, Manifest, Permission, Row, Secret,
};
pub use folder::{FolderExtension, MANIFEST_FILE, Program};
pub use registry::Registry;
pub use store::{Installed, Store};
