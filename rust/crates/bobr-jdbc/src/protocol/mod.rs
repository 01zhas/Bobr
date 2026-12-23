//! The messages between the client and the worker, version [`VERSION`].
//!
//! A frame is a big-endian `u32` length and one MessagePack array `[kind, field, ...]`. The client
//! talks first: [`Message::Hello`]. The client chooses request ids, the worker session ids. The
//! worker sends nothing that was not asked for, one page per [`Message::Execute`] or
//! [`Message::Fetch`], so a slow reader holds at most one page. The text of this contract for both
//! languages is `jdbc-worker/protocol/README.md`.

mod channel;

use std::fmt;

use bobr_core::{Error, ErrorCode};
use bobr_data::Value;
use rmpv::Value as Pack;

pub use channel::{Lost, MAX_FRAME, Outcome, Receiver, Sender, open, read_frame, write_frame};

pub const VERSION: u64 = 2;

/// SQL, addresses, passwords and data: `Debug` does not show them, so they do not reach a log.
#[derive(Clone, PartialEq, Default)]
pub struct Hidden<T>(pub T);

impl<T> fmt::Debug for Hidden<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("<hidden>")
    }
}

/// What `DatabaseMetaData` is asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Metadata {
    Schemas,
    /// Tables and views.
    Tables,
    Columns,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Column {
    pub name: String,
    /// A constant of `java.sql.Types`.
    pub jdbc_type: i64,
    pub type_name: String,
    pub precision: i64,
    pub scale: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    ConnectFailed,
    QueryFailed,
    ConnectionLost,
    LimitExceeded,
    ProtocolError,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Failure {
    pub request: u64,
    pub kind: ErrorKind,
    pub outcome: Outcome,
    pub sql_state: Option<String>,
    pub vendor_code: i64,
    /// The text of the database may quote data.
    pub message: Hidden<String>,
    /// 1-based character in the SQL text.
    pub position: Option<u64>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Message {
    /// Both sides send it, first and once.
    Hello {
        version: u64,
        capabilities: Vec<String>,
    },

    // From the client
    Connect {
        request: u64,
        /// Class of the JDBC driver and the local files it is loaded from.
        driver: String,
        jars: Vec<String>,
        url: Hidden<String>,
        properties: Hidden<Vec<(String, String)>>,
        auto_commit: bool,
    },
    Execute {
        request: u64,
        session: u64,
        sql: Hidden<String>,
        max_rows: u64,
        max_bytes: u64,
        /// Large values come whole instead of as a preview, up to [`WHOLE`] each: what an
        /// export reads.
        whole: bool,
    },
    /// The next page of the [`Message::Execute`] with this request id.
    Fetch {
        request: u64,
        max_rows: u64,
        max_bytes: u64,
    },
    /// Cancels a running request. That request still ends with its own final reply.
    Cancel {
        request: u64,
    },
    /// Releases the result of an execute which has rows left.
    Close {
        request: u64,
    },
    Commit {
        request: u64,
        session: u64,
    },
    Rollback {
        request: u64,
        session: u64,
    },
    Disconnect {
        request: u64,
        session: u64,
    },
    /// Answered like a query. Also continued by [`Message::Fetch`].
    Metadata {
        request: u64,
        session: u64,
        what: Metadata,
        catalog: Option<String>,
        schema: Option<String>,
        table: Option<String>,
        max_rows: u64,
        max_bytes: u64,
    },
    /// The properties a driver offers for an address: name, value, required, description.
    DriverInfo {
        request: u64,
        driver: String,
        jars: Vec<String>,
        url: Hidden<String>,
    },

    /// Switching it on commits the open transaction, as JDBC defines.
    AutoCommit {
        request: u64,
        session: u64,
        on: bool,
    },
    /// Asks the driver whether the connection still works, as `Connection.isValid`.
    Ping {
        request: u64,
        session: u64,
    },

    // From the worker
    Connected {
        request: u64,
        session: u64,
    },
    Columns {
        request: u64,
        columns: Vec<Column>,
    },
    Page {
        request: u64,
        /// Counted from 1.
        page: u64,
        more: bool,
        /// Each cell travels in the binary form of `bobr_data::Value`.
        rows: Hidden<Vec<Vec<Value>>>,
    },
    /// The final reply of a request without rows left.
    Done {
        request: u64,
        updated: Option<u64>,
    },
    /// `applied`: the statement still ran to its end.
    Cancelled {
        request: u64,
        applied: bool,
    },
    Failed(Failure),
    /// Warnings and notices of a statement, before its next reply.
    Warnings {
        request: u64,
        texts: Hidden<Vec<String>>,
    },
}

const KINDS: [(ErrorKind, u64); 5] = [
    (ErrorKind::ConnectFailed, 0),
    (ErrorKind::QueryFailed, 1),
    (ErrorKind::ConnectionLost, 2),
    (ErrorKind::LimitExceeded, 3),
    (ErrorKind::ProtocolError, 4),
];
const OUTCOMES: [(Outcome, u64); 4] = [
    (Outcome::NotSent, 0),
    (Outcome::NotApplied, 1),
    (Outcome::Unknown, 2),
    (Outcome::Applied, 3),
];

fn code<T: PartialEq + Copy>(table: &[(T, u64)], value: T) -> Pack {
    // every variant is in its table
    let found = table.iter().find(|(v, _)| *v == value);
    Pack::from(found.map_or(u64::MAX, |(_, code)| *code))
}

fn bad(message: &str) -> Error {
    Error::new(ErrorCode::InvalidArgument, message)
}

/// The fields of one array, read in order. All of them have to be read.
struct Fields(std::vec::IntoIter<Pack>);

impl Fields {
    fn of(value: Pack) -> Result<Self, Error> {
        match value {
            Pack::Array(items) => Ok(Self(items.into_iter())),
            _ => Err(bad("The message has no array where one is expected")),
        }
    }

    fn any(&mut self) -> Result<Pack, Error> {
        self.0
            .next()
            .ok_or_else(|| bad("The message is short of a field"))
    }

    fn uint(&mut self) -> Result<u64, Error> {
        self.any()?
            .as_u64()
            .ok_or_else(|| bad("The field is not a count"))
    }

    fn int(&mut self) -> Result<i64, Error> {
        self.any()?
            .as_i64()
            .ok_or_else(|| bad("The field is not an integer"))
    }

    fn bool(&mut self) -> Result<bool, Error> {
        self.any()?
            .as_bool()
            .ok_or_else(|| bad("The field is not a boolean"))
    }

    fn text(&mut self) -> Result<String, Error> {
        text(self.any()?)
    }

    fn bytes(&mut self) -> Result<Vec<u8>, Error> {
        match self.any()? {
            Pack::Binary(bytes) => Ok(bytes),
            _ => Err(bad("The field is not binary")),
        }
    }

    fn optional<T>(
        &mut self,
        read: impl FnOnce(Pack) -> Result<T, Error>,
    ) -> Result<Option<T>, Error> {
        match self.any()? {
            Pack::Nil => Ok(None),
            value => read(value).map(Some),
        }
    }

    fn list<T>(&mut self, read: impl FnMut(Pack) -> Result<T, Error>) -> Result<Vec<T>, Error> {
        Self::of(self.any()?)?.0.map(read).collect()
    }

    fn end(mut self) -> Result<(), Error> {
        match self.0.next() {
            None => Ok(()),
            Some(_) => Err(bad(
                "The message has fields which this version does not know",
            )),
        }
    }
}

fn text(value: Pack) -> Result<String, Error> {
    match value {
        // a string which is not UTF-8 stays an error
        Pack::String(text) => text.into_str().ok_or_else(|| bad("The text is not UTF-8")),
        _ => Err(bad("The field is not text")),
    }
}

fn pack_rows(rows: &[Vec<Value>]) -> Result<Pack, Error> {
    let row = |row: &Vec<Value>| {
        let cells = row.iter().map(|value| {
            let mut bytes = Vec::new();
            value.encode(&mut bytes)?;
            Ok(Pack::Binary(bytes))
        });
        cells.collect::<Result<_, Error>>().map(Pack::Array)
    };
    rows.iter()
        .map(row)
        .collect::<Result<_, _>>()
        .map(Pack::Array)
}

fn list<T>(items: impl IntoIterator<Item = T>, pack: impl FnMut(T) -> Pack) -> Pack {
    Pack::Array(items.into_iter().map(pack).collect())
}

impl Message {
    /// The payload of one frame. Fails only for a value nested deeper than 64 levels.
    pub fn encode(&self) -> Result<Vec<u8>, Error> {
        let fields: Vec<Pack> = match self {
            Self::Hello {
                version,
                capabilities,
            } => vec![
                0.into(),
                (*version).into(),
                list(capabilities, |c| c.as_str().into()),
            ],
            Self::Connect {
                request,
                driver,
                jars,
                url,
                properties,
                auto_commit,
            } => vec![
                1.into(),
                (*request).into(),
                driver.as_str().into(),
                list(jars, |jar| jar.as_str().into()),
                url.0.as_str().into(),
                list(&properties.0, |(key, value)| {
                    Pack::Array(vec![key.as_str().into(), value.as_str().into()])
                }),
                (*auto_commit).into(),
            ],
            Self::Metadata {
                request,
                session,
                what,
                catalog,
                schema,
                table,
                max_rows,
                max_bytes,
            } => {
                let name = |n: &Option<String>| n.as_deref().map_or(Pack::Nil, Pack::from);
                vec![
                    9.into(),
                    (*request).into(),
                    (*session).into(),
                    (*what as u64).into(),
                    name(catalog),
                    name(schema),
                    name(table),
                    (*max_rows).into(),
                    (*max_bytes).into(),
                ]
            }
            Self::DriverInfo {
                request,
                driver,
                jars,
                url,
            } => vec![
                10.into(),
                (*request).into(),
                driver.as_str().into(),
                list(jars, |jar| jar.as_str().into()),
                url.0.as_str().into(),
            ],
            Self::Execute {
                request,
                session,
                sql,
                max_rows,
                max_bytes,
                whole,
            } => vec![
                2.into(),
                (*request).into(),
                (*session).into(),
                sql.0.as_str().into(),
                (*max_rows).into(),
                (*max_bytes).into(),
                (*whole).into(),
            ],
            Self::Fetch {
                request,
                max_rows,
                max_bytes,
            } => vec![
                3.into(),
                (*request).into(),
                (*max_rows).into(),
                (*max_bytes).into(),
            ],
            Self::Cancel { request } => vec![4.into(), (*request).into()],
            Self::Close { request } => vec![5.into(), (*request).into()],
            Self::Commit { request, session } => {
                vec![6.into(), (*request).into(), (*session).into()]
            }
            Self::Rollback { request, session } => {
                vec![7.into(), (*request).into(), (*session).into()]
            }
            Self::Disconnect { request, session } => {
                vec![8.into(), (*request).into(), (*session).into()]
            }
            Self::AutoCommit {
                request,
                session,
                on,
            } => vec![
                11.into(),
                (*request).into(),
                (*session).into(),
                (*on).into(),
            ],
            Self::Ping { request, session } => {
                vec![12.into(), (*request).into(), (*session).into()]
            }
            Self::Warnings { request, texts } => vec![
                26.into(),
                (*request).into(),
                list(&texts.0, |t| t.as_str().into()),
            ],
            Self::Connected { request, session } => {
                vec![20.into(), (*request).into(), (*session).into()]
            }
            Self::Columns { request, columns } => vec![
                21.into(),
                (*request).into(),
                list(columns, |c| {
                    Pack::Array(vec![
                        c.name.as_str().into(),
                        c.jdbc_type.into(),
                        c.type_name.as_str().into(),
                        c.precision.into(),
                        c.scale.into(),
                    ])
                }),
            ],
            Self::Page {
                request,
                page,
                more,
                rows,
            } => vec![
                22.into(),
                (*request).into(),
                (*page).into(),
                (*more).into(),
                pack_rows(&rows.0)?,
            ],
            Self::Done { request, updated } => vec![
                23.into(),
                (*request).into(),
                updated.map_or(Pack::Nil, Pack::from),
            ],
            Self::Cancelled { request, applied } => {
                vec![24.into(), (*request).into(), (*applied).into()]
            }
            Self::Failed(f) => vec![
                25.into(),
                f.request.into(),
                code(&KINDS, f.kind),
                code(&OUTCOMES, f.outcome),
                f.sql_state.as_deref().map_or(Pack::Nil, Pack::from),
                f.vendor_code.into(),
                f.message.0.as_str().into(),
                f.position.map_or(Pack::Nil, Pack::from),
            ],
        };
        let mut bytes = Vec::new();
        // writing into a Vec does not fail
        let _ = rmpv::encode::write_value(&mut bytes, &Pack::Array(fields));
        Ok(bytes)
    }

    pub fn decode(mut bytes: &[u8]) -> Result<Self, Error> {
        let value = rmpv::decode::read_value(&mut bytes)
            .map_err(|_| bad("The frame is not a complete MessagePack value"))?;
        if !bytes.is_empty() {
            return Err(bad("The frame has bytes after its message"));
        }
        let mut f = Fields::of(value)?;
        let message = match f.uint()? {
            0 => Self::Hello {
                version: f.uint()?,
                capabilities: f.list(text)?,
            },
            1 => Self::Connect {
                request: f.uint()?,
                driver: f.text()?,
                jars: f.list(text)?,
                url: Hidden(f.text()?),
                properties: Hidden(f.list(|pair| {
                    let mut pair = Fields::of(pair)?;
                    let property = (pair.text()?, pair.text()?);
                    pair.end()?;
                    Ok(property)
                })?),
                auto_commit: f.bool()?,
            },
            2 => Self::Execute {
                request: f.uint()?,
                session: f.uint()?,
                sql: Hidden(f.text()?),
                max_rows: f.uint()?,
                max_bytes: f.uint()?,
                whole: f.bool()?,
            },
            3 => Self::Fetch {
                request: f.uint()?,
                max_rows: f.uint()?,
                max_bytes: f.uint()?,
            },
            4 => Self::Cancel { request: f.uint()? },
            5 => Self::Close { request: f.uint()? },
            6 => Self::Commit {
                request: f.uint()?,
                session: f.uint()?,
            },
            7 => Self::Rollback {
                request: f.uint()?,
                session: f.uint()?,
            },
            8 => Self::Disconnect {
                request: f.uint()?,
                session: f.uint()?,
            },
            9 => Self::Metadata {
                request: f.uint()?,
                session: f.uint()?,
                what: match f.uint()? {
                    0 => Metadata::Schemas,
                    1 => Metadata::Tables,
                    2 => Metadata::Columns,
                    _ => return Err(bad("Unknown metadata request")),
                },
                catalog: f.optional(text)?,
                schema: f.optional(text)?,
                table: f.optional(text)?,
                max_rows: f.uint()?,
                max_bytes: f.uint()?,
            },
            10 => Self::DriverInfo {
                request: f.uint()?,
                driver: f.text()?,
                jars: f.list(text)?,
                url: Hidden(f.text()?),
            },
            11 => Self::AutoCommit {
                request: f.uint()?,
                session: f.uint()?,
                on: f.bool()?,
            },
            12 => Self::Ping {
                request: f.uint()?,
                session: f.uint()?,
            },
            26 => Self::Warnings {
                request: f.uint()?,
                texts: Hidden(f.list(text)?),
            },
            20 => Self::Connected {
                request: f.uint()?,
                session: f.uint()?,
            },
            21 => Self::Columns {
                request: f.uint()?,
                columns: f.list(|column| {
                    let mut c = Fields::of(column)?;
                    let column = Column {
                        name: c.text()?,
                        jdbc_type: c.int()?,
                        type_name: c.text()?,
                        precision: c.int()?,
                        scale: c.int()?,
                    };
                    c.end()?;
                    Ok(column)
                })?,
            },
            22 => Self::Page {
                request: f.uint()?,
                page: f.uint()?,
                more: f.bool()?,
                rows: Hidden(f.list(|row| {
                    let mut cells = Fields::of(row)?;
                    std::iter::from_fn(|| {
                        (cells.0.len() > 0).then(|| Value::decode(&cells.bytes()?))
                    })
                    .collect()
                })?),
            },
            23 => Self::Done {
                request: f.uint()?,
                updated: f
                    .optional(|v| v.as_u64().ok_or_else(|| bad("The field is not a count")))?,
            },
            24 => Self::Cancelled {
                request: f.uint()?,
                applied: f.bool()?,
            },
            25 => {
                let request = f.uint()?;
                let kind = f.uint()?;
                let outcome = f.uint()?;
                Self::Failed(Failure {
                    request,
                    kind: KINDS
                        .iter()
                        .find(|(_, c)| *c == kind)
                        .ok_or_else(|| bad("Unknown error kind"))?
                        .0,
                    outcome: OUTCOMES
                        .iter()
                        .find(|(_, c)| *c == outcome)
                        .ok_or_else(|| bad("Unknown outcome"))?
                        .0,
                    sql_state: f.optional(text)?,
                    vendor_code: f.int()?,
                    message: Hidden(f.text()?),
                    position: f
                        .optional(|v| v.as_u64().ok_or_else(|| bad("The field is not a count")))?,
                })
            }
            _ => return Err(bad("Unknown message kind")),
        };
        f.end()?;
        Ok(message)
    }
}
