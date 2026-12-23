//! The driver manager: the files of the drivers, their download from Maven and the user's own
//! drivers for PostgreSQL. A built-in driver keeps its files in the folder of the drivers, an own
//! one in `drivers/<id>`.

mod view;

pub use view::{DriverManager, Fetch, show};
