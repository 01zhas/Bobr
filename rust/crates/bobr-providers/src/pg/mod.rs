//! PostgreSQL: what the navigator lists from the system catalogs, the search path, query plans
//! and the connection form. Needs PostgreSQL 12 or later.

mod admin;
pub mod agent;
mod ddl;
pub mod debug;
pub mod dump;
mod form;
pub mod generate;
mod navigator;
mod plan;
mod rows;
pub mod search;
mod server_ddl;
mod sql;

pub use admin::{Lock, ServerSession, Stop, database, locks, sessions, stop};
pub use ddl::ddl;
pub use form::{Field, FieldKind, form, prefer, settings};
pub use navigator::{KINDS, children, load, within};
pub use plan::{ANALYZE, Node, Plan, analyze_sql, explain, parse as parse_plan};
pub use sql::{find_object, literal, quote_identifier, search_path, set_search_path};

pub const ID: &str = "postgresql";
