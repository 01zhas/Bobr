//! One statement and all the rows it returns.

use std::time::Duration;

use bobr_catalog::Answer;
use bobr_data::Value;
use bobr_jdbc::protocol::{Column, Hidden, Message};
use bobr_jdbc::supervisor::{Session, Supervisor};

use crate::generic::{failed, refused};

const PAGE_ROWS: u64 = 1000;
const PAGE_BYTES: u64 = 4 << 20;
/// A longer list is returned as partial.
const MAX_ROWS: usize = 100_000;

pub(super) struct Rows {
    pub columns: Vec<Column>,
    pub rows: Vec<Vec<Value>>,
    pub partial: bool,
}

/// Runs `sql` and reads its rows. A statement without rows gives none. Each reply may take
/// `timeout`. The error is the answer of the catalog, so that a refusal stays apart.
pub(super) fn run(
    worker: &Supervisor,
    session: Session,
    sql: String,
    timeout: Duration,
) -> Result<Rows, Answer> {
    let lost = || failed("The connection to the database driver is gone");
    let mut request = worker
        .on(session, |request, session| Message::Execute {
            request,
            session,
            sql: Hidden(sql),
            max_rows: PAGE_ROWS,
            max_bytes: PAGE_BYTES,
            whole: false,
        })
        .map_err(|_| lost())?;
    let mut found = Rows {
        columns: Vec::new(),
        rows: Vec::new(),
        partial: false,
    };
    loop {
        let reply = match request.next_timeout(timeout) {
            Some(Ok(reply)) => reply,
            Some(Err(_)) => return Err(lost()),
            // Dropping the request cancels it.
            None => return Err(failed("The database did not answer in time")),
        };
        match reply {
            Message::Columns { columns, .. } => found.columns = columns,
            Message::Page { more, mut rows, .. } => {
                found.rows.append(&mut rows.0);
                if !more {
                    return Ok(found);
                }
                if found.rows.len() >= MAX_ROWS || request.fetch(PAGE_ROWS, PAGE_BYTES).is_err() {
                    found.partial = true;
                    return Ok(found);
                }
            }
            Message::Done { .. } => return Ok(found),
            // Notices of the database are not part of the result.
            Message::Warnings { .. } => {}
            Message::Failed(failure) => return Err(refused(&failure)),
            Message::Cancelled { .. } => return Err(failed("The statement was canceled")),
            _ => return Err(failed("The driver process sent an unexpected reply")),
        }
    }
}

/// The text of a cell; `None` for `NULL` and for a value which was cut short.
pub(super) fn text(value: &Value) -> Option<String> {
    match value {
        Value::Text(text) => Some(text.clone()),
        Value::Bool(flag) => Some(flag.to_string()),
        Value::Int(number) => Some(number.to_string()),
        Value::Decimal(number) => Some(number.to_string()),
        Value::Opaque(opaque) => opaque.text.clone(),
        _ => None,
    }
}
