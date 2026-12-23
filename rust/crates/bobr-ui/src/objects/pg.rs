//! The pages of a PostgreSQL connection, read by the provider on the worker process.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use bobr_catalog::compare::{Schema, postgres};
use bobr_catalog::{Answer, ConnectionId, Key, Request, Segment};
use bobr_core::{Error, ErrorCode};
use bobr_data::Value;
use bobr_jdbc::protocol::{Hidden, Message};
use bobr_jdbc::supervisor::{Session, Supervisor};
use bobr_providers::pg::{self, literal, quote_identifier};

use super::{ObjectRef, Source};

const PAGE_ROWS: u64 = 1000;
const PAGE_BYTES: u64 = 4 << 20;
const MAX_ROWS: usize = 200_000;

pub struct PgSource {
    worker: Arc<Supervisor>,
    /// A session of its own: reading DDL changes its search path for a moment.
    session: Session,
    /// One read at a time, so that no list is read while the search path is changed.
    reading: Mutex<()>,
    timeout: Duration,
}

impl PgSource {
    pub fn new(worker: Arc<Supervisor>, session: Session, timeout: Duration) -> Self {
        Self {
            worker,
            session,
            reading: Mutex::new(()),
            timeout,
        }
    }
}

impl PgSource {
    /// Every row of a query as text, `NULL` as an empty text, the way the snapshot reads them.
    pub(crate) fn rows(&self, sql: String) -> Result<Vec<Vec<String>>, Error> {
        let failed = |what: String| Error::new(ErrorCode::Database, what);
        let mut request = self
            .worker
            .on(self.session, |request, session| Message::Execute {
                request,
                session,
                sql: Hidden(sql),
                max_rows: PAGE_ROWS,
                max_bytes: PAGE_BYTES,
                whole: false,
            })
            .map_err(|gone| failed(gone.error.to_string()))?;
        let mut rows = Vec::new();
        loop {
            let reply = request
                .next_timeout(self.timeout)
                .ok_or_else(|| failed("The database did not answer in time".to_owned()))?
                .map_err(|gone| failed(gone.error.to_string()))?;
            match reply {
                Message::Page {
                    more, rows: page, ..
                } => {
                    for row in page.0 {
                        let cells = row.into_iter().map(|value| match value {
                            Value::Null => Ok(String::new()),
                            Value::Text(text) => Ok(text),
                            // a part of a definition would compare as a difference
                            _ => Err(failed("A definition is too long to compare".to_owned())),
                        });
                        rows.push(cells.collect::<Result<_, _>>()?);
                    }
                    if !more {
                        return Ok(rows);
                    }
                    if rows.len() >= MAX_ROWS {
                        return Err(failed("The database is too big to compare".to_owned()));
                    }
                    request
                        .fetch(PAGE_ROWS, PAGE_BYTES)
                        .map_err(|gone| failed(gone.to_string()))?;
                }
                Message::Done { .. } => return Ok(rows),
                Message::Failed(failure) => return Err(failed(failure.message.0)),
                _ => {}
            }
        }
    }
}

impl Source for PgSource {
    fn load(&self, path: Vec<Segment>, request: Request) -> Answer {
        let _reading = self.reading.lock().unwrap_or_else(PoisonError::into_inner);
        let key = Key {
            // no catalog caches these answers, so the connection is not told apart
            connection: ConnectionId(0),
            access: "".into(),
            path,
            request,
        };
        pg::load(&self.worker, self.session, &key, self.timeout)
    }

    fn ddl(&self, object: &ObjectRef) -> Result<String, Error> {
        let _reading = self.reading.lock().unwrap_or_else(PoisonError::into_inner);
        pg::ddl(
            &self.worker,
            self.session,
            object.kind,
            &object.schema,
            &object.name,
            self.timeout,
        )
    }

    fn snapshot(&self, schema: &str) -> Result<Schema, Error> {
        let _reading = self.reading.lock().unwrap_or_else(PoisonError::into_inner);
        let failed = |what: &str| Error::new(ErrorCode::Database, what);
        let path = self.rows("SELECT pg_catalog.current_setting('search_path')".to_owned())?;
        let path = path
            .first()
            .and_then(|row| row.first())
            .cloned()
            .unwrap_or_default();
        let set = |path: &str| {
            self.rows(format!(
                "SELECT pg_catalog.set_config('search_path', {}, false)",
                literal(path)
            ))
        };
        set(&quote_identifier(schema))?;
        let rows = self.rows(postgres::QUERY.to_owned());
        let back = set(&path);
        let rows = rows?;
        back?;
        postgres::schema(&rows).ok_or_else(|| failed("The structure could not be read"))
    }

    fn apply(&self, sql: &str) -> Result<(), Error> {
        let _reading = self.reading.lock().unwrap_or_else(PoisonError::into_inner);
        // the statement may still finish in the database after any of these
        let lost = |what: &str| {
            Error::new(
                ErrorCode::Database,
                format!("{what}. Refresh to see whether the change was made"),
            )
        };
        let mut request = self
            .worker
            .on(self.session, |request, session| Message::Execute {
                request,
                session,
                sql: Hidden(sql.to_owned()),
                max_rows: 1,
                max_bytes: 1 << 16,
                whole: false,
            })
            .map_err(|gone| lost(&gone.error.to_string()))?;
        loop {
            match request.next_timeout(self.timeout) {
                None => return Err(lost("The database did not answer in time")),
                Some(Err(gone)) => return Err(lost(&gone.error.to_string())),
                Some(Ok(Message::Done { .. })) => return Ok(()),
                Some(Ok(Message::Failed(failure))) => {
                    return Err(Error::new(ErrorCode::Database, failure.message.0));
                }
                Some(Ok(_)) => {}
            }
        }
    }
}
