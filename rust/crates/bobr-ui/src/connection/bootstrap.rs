//! What is done to a new session for the behaviour of its connection: read-only mode, isolation,
//! the default schema and the bootstrap statements. The SQL is that of PostgreSQL.

use bobr_jdbc::script::Connection;
use bobr_jdbc::supervisor::{Session, Supervisor};
use bobr_providers::{Driver, Settings};
use bobr_sql::Dialect;
use bobr_sql::analysis::Grammar;
use bobr_sql::script::Outcome;
use bobr_workspace::behavior::Behavior;

/// A read-only connection asks the driver to refuse changes, as DBeaver does.
pub fn restrict(settings: &mut Settings, driver: &Driver, behavior: &Behavior) {
    if behavior.read_only && driver.dialect == Some(Dialect::PostgreSql) {
        for (name, value) in [("readOnly", "true"), ("readOnlyMode", "always")] {
            settings.properties.retain(|(key, _)| key != name);
            settings
                .properties
                .push((name.to_owned(), value.to_owned()));
        }
    }
}

fn quoted(text: &str) -> String {
    text.replace('\'', "''")
}

/// The statements of a new session, those of the settings before those of the user.
fn settings_of(driver: &Driver, behavior: &Behavior) -> Vec<String> {
    let mut statements = Vec::new();
    if driver.dialect != Some(Dialect::PostgreSql) {
        return statements;
    }
    // the levels of `java.sql.Connection`
    let level = match behavior.isolation {
        Some(1) => Some("READ UNCOMMITTED"),
        Some(2) => Some("READ COMMITTED"),
        Some(4) => Some("REPEATABLE READ"),
        Some(8) => Some("SERIALIZABLE"),
        _ => None,
    };
    if let Some(level) = level {
        statements.push(format!(
            "SET SESSION CHARACTERISTICS AS TRANSACTION ISOLATION LEVEL {level}"
        ));
    }
    if let Some(schema) = &behavior.default_schema {
        statements.push(format!(
            "SELECT set_config('search_path', quote_ident('{}') || ',' || \
             current_setting('search_path'), false)",
            quoted(schema)
        ));
    }
    statements
}

/// Runs them and the bootstrap statements. A setting which fails ends the connection, a
/// statement of the user only when the connection does not ignore errors.
pub fn run(
    worker: &Supervisor,
    session: Session,
    driver: &Driver,
    behavior: &Behavior,
) -> Result<(), String> {
    let settings = settings_of(driver, behavior);
    let own = settings.len();
    let mut connection = Connection {
        worker,
        session,
        generation: 0,
        operation: 0,
        grammar: Grammar::from(driver.dialect.unwrap_or(Dialect::Basic)),
        page_rows: 1,
    };
    for (at, sql) in settings.iter().chain(&behavior.init_queries).enumerate() {
        let message = match connection.execute(sql, &|| false, &mut |_| {}) {
            Outcome::Completed { .. } => continue,
            Outcome::Failed(failure) => failure.message,
            Outcome::Unknown(message) => message,
            Outcome::Canceled => "canceled".to_owned(),
        };
        if at < own || !behavior.ignore_errors {
            return Err(format!("{sql}: {message}"));
        }
    }
    Ok(())
}
