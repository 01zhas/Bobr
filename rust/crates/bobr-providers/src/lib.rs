//! Database providers of the new client: which drivers there are, how their address and
//! properties are built, what can be browsed and how it is read. All driver calls happen in the
//! JDBC worker process, this crate only asks it.

mod driver;
pub mod generic;
pub mod maven;
pub mod pg;
pub mod pom;
pub mod range;
mod url;
pub mod version;

pub use driver::{
    Connection, Driver, DriverRegistry, Password, Settings, USER_FILE, save_user_drivers,
    user_drivers,
};
pub use url::recognize;
