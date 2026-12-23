//! The sessions of the server and the locks they hold or wait for, and the two ways to stop a
//! session. A stop names the session by its process, start, user and database at once, so that
//! a process number which was given out again stops nothing.

use std::time::Duration;

use bobr_core::{Error, ErrorCode};
use bobr_data::Value;
use bobr_jdbc::supervisor::{Session, Supervisor};

use super::{literal, rows};

/// A client process of the server, as one user may see it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ServerSession {
    pub pid: String,
    /// Empty when the user may not see it; such a session cannot be stopped from here.
    pub started: String,
    pub user: String,
    pub database: String,
    pub application: String,
    pub client: String,
    pub state: String,
    pub wait: String,
    /// The processes whose locks this one waits for, with spaces between.
    pub blocked_by: String,
    /// The statement of another user. It is shown and never written anywhere.
    pub query: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Lock {
    pub pid: String,
    pub mode: String,
    pub kind: String,
    pub relation: String,
    pub database: String,
    pub granted: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stop {
    /// Ends the running statement; the session stays.
    Cancel,
    /// Ends the session with its transaction.
    Terminate,
}

const SESSIONS: &str = "select a.pid::text, a.backend_start::text, a.usename::text, \
    a.datname::text, a.application_name, a.client_addr::text, a.state, \
    nullif(concat_ws(': ', a.wait_event_type, a.wait_event), ''), \
    nullif(pg_catalog.array_to_string(pg_catalog.pg_blocking_pids(a.pid), ' '), ''), a.query \
    from pg_catalog.pg_stat_activity a where a.backend_type = 'client backend' \
    and a.pid <> pg_catalog.pg_backend_pid() order by a.backend_start, a.pid";

// A relation of another database has no name here.
const LOCKS: &str = "select l.pid::text, l.mode, l.locktype, \
    case when d.datname = pg_catalog.current_database() or l.database = 0 \
    then l.relation::pg_catalog.regclass::text else l.relation::text end, d.datname::text, \
    l.granted from pg_catalog.pg_locks l left join pg_catalog.pg_database d on d.oid = l.database \
    where l.pid <> pg_catalog.pg_backend_pid() order by l.granted, l.pid, l.mode, l.relation";

fn read(
    worker: &Supervisor,
    session: Session,
    sql: String,
    timeout: Duration,
) -> Result<Vec<Vec<Value>>, Error> {
    let found = rows::run(worker, session, sql, timeout).map_err(super::plan::error_of)?;
    Ok(found.rows)
}

fn texts(row: &[Value]) -> impl Iterator<Item = String> + '_ {
    row.iter()
        .map(|value| rows::text(value).unwrap_or_default())
}

/// The database of `session`.
pub fn database(worker: &Supervisor, session: Session, timeout: Duration) -> Result<String, Error> {
    let sql = "select pg_catalog.current_database()::text".to_owned();
    let found = read(worker, session, sql, timeout)?;
    Ok(found
        .first()
        .and_then(|row| texts(row).next())
        .unwrap_or_default())
}

/// Every client session but this one.
pub fn sessions(
    worker: &Supervisor,
    session: Session,
    timeout: Duration,
) -> Result<Vec<ServerSession>, Error> {
    let found = read(worker, session, SESSIONS.to_owned(), timeout)?;
    Ok(found
        .iter()
        .map(|row| {
            let mut cells = texts(row);
            let mut next = || cells.next().unwrap_or_default();
            ServerSession {
                pid: next(),
                started: next(),
                user: next(),
                database: next(),
                application: next(),
                client: next(),
                state: next(),
                wait: next(),
                blocked_by: next(),
                query: next(),
            }
        })
        .collect())
}

/// Every lock but those of this session, the waiting ones first.
pub fn locks(worker: &Supervisor, session: Session, timeout: Duration) -> Result<Vec<Lock>, Error> {
    let found = read(worker, session, LOCKS.to_owned(), timeout)?;
    Ok(found
        .iter()
        .map(|row| {
            let mut cells = texts(row);
            let mut next = || cells.next().unwrap_or_default();
            Lock {
                pid: next(),
                mode: next(),
                kind: next(),
                relation: next(),
                database: next(),
                granted: next() == "true",
            }
        })
        .collect())
}

/// The statement which checks and stops in one step. It gives no row when the session is not
/// the one which was shown.
fn stop_statement(how: Stop, target: &ServerSession) -> Result<String, Error> {
    let refused = |what: &str| Error::new(ErrorCode::InvalidArgument, what);
    let pid: i32 = target
        .pid
        .parse()
        .map_err(|_| refused("The session has no process number"))?;
    if target.started.is_empty() {
        return Err(refused("This session is hidden from the connected user"));
    }
    let function = match how {
        Stop::Cancel => "pg_cancel_backend",
        Stop::Terminate => "pg_terminate_backend",
    };
    let same = |column: &str, value: &str| match value {
        "" => format!("a.{column} is null"),
        value => format!("a.{column} = {}", literal(value)),
    };
    Ok(format!(
        "select pg_catalog.{function}(a.pid) from pg_catalog.pg_stat_activity a \
         where a.pid = {pid} and a.backend_start::text = {} and {} and {} \
         and a.backend_type = 'client backend' and a.pid <> pg_catalog.pg_backend_pid()",
        literal(&target.started),
        same("usename", &target.user),
        same("datname", &target.database),
    ))
}

/// Stops `target` if it is still the same session. The server refuses one the user has no right
/// to stop.
pub fn stop(
    worker: &Supervisor,
    session: Session,
    how: Stop,
    target: &ServerSession,
    timeout: Duration,
) -> Result<(), Error> {
    let found = read(worker, session, stop_statement(how, target)?, timeout)?;
    let failed = |what: &str| Error::new(ErrorCode::Database, what);
    match found.first().and_then(|row| row.first()) {
        Some(Value::Bool(true)) => Ok(()),
        Some(_) => Err(failed("The server did not send the signal")),
        None => Err(failed("The session is gone or is another one now")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stop_names_the_whole_identity() {
        let target = ServerSession {
            pid: "42".into(),
            started: "2026-01-01 00:00:00+00".into(),
            user: "o'ann".into(),
            ..ServerSession::default()
        };
        let sql = stop_statement(Stop::Terminate, &target).unwrap();
        assert!(sql.contains("pg_terminate_backend") && sql.contains("a.pid = 42"));
        assert!(sql.contains("a.usename = E'o''ann' and a.datname is null"));
        let hidden = ServerSession {
            started: String::new(),
            ..target.clone()
        };
        assert!(stop_statement(Stop::Cancel, &hidden).is_err());
        let wrong = ServerSession {
            pid: "1; drop".into(),
            ..target
        };
        assert!(stop_statement(Stop::Cancel, &wrong).is_err());
    }
}
