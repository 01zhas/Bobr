//! Frames over a pair of pipes, and what is known about the requests when the pipes break.

use std::collections::BTreeMap;
use std::io::{self, Read, Write};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use bobr_core::{Error, ErrorCode};

use super::{Message, VERSION, bad};

/// Largest payload of a frame. A longer one breaks the channel before any memory is taken for it.
pub const MAX_FRAME: usize = 16 << 20;

/// What a request did to the database.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// It did not reach the database.
    NotSent,
    /// The database refused it or rolled it back.
    NotApplied,
    /// It may or may not have taken effect. It must not be repeated automatically.
    Unknown,
    Applied,
}

fn broken(message: &str, cause: &io::Error) -> Error {
    Error::new(ErrorCode::Database, message).with_cause(cause)
}

pub fn write_frame(writer: &mut impl Write, message: &Message) -> Result<(), Error> {
    let payload = message.encode()?;
    if payload.len() > MAX_FRAME {
        return Err(bad("The message is larger than a frame may be"));
    }
    let length = (payload.len() as u32).to_be_bytes();
    writer
        .write_all(&length)
        .and_then(|()| writer.write_all(&payload))
        .and_then(|()| writer.flush())
        .map_err(|e| broken("The message could not be sent to the JDBC worker", &e))
}

/// `None` when the other side closed the pipe between two frames.
pub fn read_frame(reader: &mut impl Read) -> Result<Option<Message>, Error> {
    let cut = |e: io::Error| broken("The JDBC worker stopped in the middle of a message", &e);
    let mut length = [0; 4];
    let mut read = 0;
    while read < length.len() {
        match reader.read(&mut length[read..]) {
            Ok(0) if read == 0 => return Ok(None),
            Ok(0) => return Err(cut(io::ErrorKind::UnexpectedEof.into())),
            Ok(n) => read += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(cut(e)),
        }
    }
    let length = u32::from_be_bytes(length) as usize;
    if length > MAX_FRAME {
        return Err(bad("The frame is longer than the limit"));
    }
    let mut payload = vec![0; length];
    reader.read_exact(&mut payload).map_err(cut)?;
    Message::decode(&payload).map(Some)
}

/// The channel is gone. Nothing more is written to it, so nothing is repeated.
#[derive(Debug)]
pub struct Lost {
    pub error: Error,
    /// The requests which had no final reply, each with what is known about it.
    pub requests: Vec<(u64, Outcome)>,
}

#[derive(Debug, Default)]
struct State {
    /// Requests without a final reply, with the outcome to report if the channel breaks.
    pending: BTreeMap<u64, Outcome>,
    broken: bool,
}

struct Shared<W> {
    writer: Mutex<W>,
    state: Mutex<State>,
}

// A panic while a lock is held leaves a map and a flag, both still usable
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The writing side. Clones share the channel, so that one thread can cancel what another reads.
pub struct Sender<W>(Arc<Shared<W>>);

impl<W> Clone for Sender<W> {
    fn clone(&self) -> Self {
        Self(Arc::clone(&self.0))
    }
}

/// The reading side.
pub struct Receiver<R, W> {
    reader: R,
    shared: Arc<Shared<W>>,
}

/// Greets the worker. Fails when it speaks another version.
pub fn open<R: Read, W: Write>(
    mut reader: R,
    mut writer: W,
) -> Result<(Sender<W>, Receiver<R, W>), Error> {
    let hello = Message::Hello {
        version: VERSION,
        capabilities: Vec::new(),
    };
    write_frame(&mut writer, &hello)?;
    match read_frame(&mut reader)? {
        Some(Message::Hello { version, .. }) if version == VERSION => {}
        Some(Message::Hello { .. }) => {
            return Err(bad("The JDBC worker speaks another protocol version"));
        }
        _ => return Err(bad("The JDBC worker did not greet")),
    }
    let shared = Arc::new(Shared {
        writer: Mutex::new(writer),
        state: Mutex::default(),
    });
    let sender = Sender(Arc::clone(&shared));
    Ok((sender, Receiver { reader, shared }))
}

impl<W: Write> Sender<W> {
    /// An error means that the channel is broken or the message is not one to send. The request
    /// is then not repeated; [`Receiver::receive`] reports it if it may have left.
    pub fn send(&self, message: &Message) -> Result<(), Error> {
        let mut writer = lock(&self.0.writer);
        {
            let mut state = lock(&self.0.state);
            if state.broken {
                return Err(bad("The channel to the JDBC worker is broken"));
            }
            let started = match message {
                // the server may run it although the reply never comes
                Message::Execute { request, .. }
                | Message::Commit { request, .. }
                | Message::AutoCommit { request, .. } => Some((*request, Outcome::Unknown)),
                Message::Connect { request, .. }
                | Message::Rollback { request, .. }
                | Message::Disconnect { request, .. }
                | Message::Ping { request, .. }
                | Message::Metadata { request, .. }
                | Message::DriverInfo { request, .. } => Some((*request, Outcome::NotApplied)),
                // these continue or end a request which is already pending, if it still is
                Message::Fetch { .. } | Message::Cancel { .. } | Message::Close { .. } => None,
                _ => return Err(bad("Only the worker sends this message")),
            };
            if let Some((request, outcome)) = started
                && state.pending.insert(request, outcome).is_some()
            {
                state.broken = true;
                return Err(bad("The request id is in use"));
            }
        }
        write_frame(&mut *writer, message).inspect_err(|_| lock(&self.0.state).broken = true)
    }
}

impl<R: Read, W> Receiver<R, W> {
    /// The next reply. Blocks until there is one.
    pub fn receive(&mut self) -> Result<Message, Lost> {
        let error = match read_frame(&mut self.reader) {
            Ok(Some(message)) => match self.settle(&message) {
                Ok(()) => return Ok(message),
                Err(error) => error,
            },
            Ok(None) => Error::new(ErrorCode::Database, "The JDBC worker closed the channel"),
            Err(error) => error,
        };
        let mut state = lock(&self.shared.state);
        state.broken = true;
        Err(Lost {
            error,
            requests: std::mem::take(&mut state.pending).into_iter().collect(),
        })
    }

    fn settle(&self, message: &Message) -> Result<(), Error> {
        let (request, last) = match message {
            Message::Connected { request, .. }
            | Message::Done { request, .. }
            | Message::Cancelled { request, .. } => (*request, true),
            Message::Failed(failure) => (failure.request, true),
            Message::Columns { request, .. } | Message::Warnings { request, .. } => {
                (*request, false)
            }
            Message::Page { request, more, .. } => (*request, !more),
            _ => return Err(bad("The worker sent a message of the client")),
        };
        let mut state = lock(&self.shared.state);
        let known = if last {
            state.pending.remove(&request).is_some()
        } else {
            state.pending.contains_key(&request)
        };
        if known {
            Ok(())
        } else {
            Err(bad("The worker answered a request which is not pending"))
        }
    }
}
