//! The worker process: started by the first JDBC operation, watched until it ends.
//!
//! A request is sent once. When the process dies, every request without a final reply ends with
//! [`Gone`], its sessions are stale, and only a new [`Supervisor::open`] starts another process.
//! A worker which hangs is the caller's to notice ([`Request::next_timeout`]) and to stop
//! ([`Supervisor::kill`]).

use std::collections::{HashMap, VecDeque};
use std::io::{self, Read, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use bobr_core::{Error, ErrorCode};

use crate::protocol::{self, MAX_FRAME, Message, Outcome, Receiver, Sender};

const MAIN_CLASS: &str = "org.jkiss.bobr.jdbc.worker.Worker";
/// How much of the worker's stderr is kept. Drivers may print anything there, so it stays in memory.
const LOG_LIMIT: usize = 64 << 10;

/// How to start the worker. Nothing secret goes here: it is visible to other programs.
#[derive(Debug, Clone)]
pub struct Launch {
    pub java: PathBuf,
    /// The jar or directory with the worker's classes.
    pub classpath: PathBuf,
    /// Options of the JVM, for example its memory limit.
    pub options: Vec<String>,
    /// How long the greeting may take.
    pub start_timeout: Duration,
}

/// A request which gets no further reply.
#[derive(Debug)]
pub struct Gone {
    pub outcome: Outcome,
    pub error: Error,
}

/// A connection in one worker process. It is stale after that process ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Session {
    process: u64,
    id: u64,
}

type Reply = Result<Message, Gone>;

/// Requests waiting for replies. `None` once the process is gone.
type Routes = Arc<Mutex<Option<HashMap<u64, mpsc::Sender<Reply>>>>>;

/// The worker's stdin, closed by taking it: the worker then rolls back and ends.
#[derive(Clone)]
struct Input(Arc<Mutex<Option<ChildStdin>>>);

impl Write for Input {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        match lock(&self.0).as_mut() {
            Some(pipe) => pipe.write(bytes),
            None => Err(io::ErrorKind::BrokenPipe.into()),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        lock(&self.0).as_mut().map_or(Ok(()), Write::flush)
    }
}

#[derive(Clone)]
struct Process {
    number: u64,
    sender: Sender<Input>,
    input: Input,
    child: Arc<Mutex<Child>>,
    routes: Routes,
}

#[derive(Default)]
struct State {
    process: Option<Process>,
    processes: u64,
    requests: u64,
}

pub struct Supervisor {
    launch: Launch,
    state: Mutex<State>,
    log: Arc<Mutex<VecDeque<u8>>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn failed(message: &str) -> Error {
    Error::new(ErrorCode::Database, message)
}

fn not_sent(error: Error) -> Gone {
    Gone {
        outcome: Outcome::NotSent,
        error,
    }
}

fn stop_child(child: &Mutex<Child>) {
    let mut child = lock(child);
    // it may have ended on its own already
    let _ = child.kill();
    let _ = child.wait();
}

impl Supervisor {
    /// Starts nothing.
    pub fn new(launch: Launch) -> Self {
        Self {
            launch,
            state: Mutex::default(),
            log: Arc::default(),
        }
    }

    pub fn is_running(&self) -> bool {
        lock(&self.state)
            .process
            .as_ref()
            .is_some_and(|p| lock(&p.routes).is_some())
    }

    /// Sends a `Connect` or `DriverInfo`, starting the worker if there is none.
    pub fn open(&self, build: impl FnOnce(u64) -> Message) -> Result<Request, Gone> {
        let (process, request) = {
            let mut state = lock(&self.state);
            let alive = state
                .process
                .as_ref()
                .filter(|p| lock(&p.routes).is_some())
                .cloned();
            let process = match alive {
                Some(process) => process,
                None => {
                    state.processes += 1;
                    let process = self.start(state.processes).map_err(not_sent)?;
                    state.process = Some(process.clone());
                    process
                }
            };
            state.requests += 1;
            (process, state.requests)
        };
        send(process, request, &build(request))
    }

    /// Sends a request on a connection: `build` gets the request and session ids. Never starts a
    /// process, so that a stale session cannot reach another connection.
    pub fn on(
        &self,
        session: Session,
        build: impl FnOnce(u64, u64) -> Message,
    ) -> Result<Request, Gone> {
        let (process, request) = {
            let mut state = lock(&self.state);
            let process = state
                .process
                .as_ref()
                .filter(|p| p.number == session.process)
                .cloned()
                .ok_or_else(|| not_sent(failed("The connection is lost, connect again")))?;
            state.requests += 1;
            (process, state.requests)
        };
        send(process, request, &build(request, session.id))
    }

    /// Stops the process at once. Its requests end with [`Gone`].
    pub fn kill(&self) {
        if let Some(process) = lock(&self.state).process.as_ref() {
            // the reading thread sees the end of the pipe and does the rest
            let _ = lock(&process.child).kill();
        }
    }

    /// Lets the worker roll back and end, and kills it if it takes longer than `grace`.
    pub fn stop(&self, grace: Duration) {
        let Some(process) = lock(&self.state).process.take() else {
            return;
        };
        lock(&process.input.0).take();
        let end = Instant::now() + grace;
        while matches!(lock(&process.child).try_wait(), Ok(None)) && Instant::now() < end {
            thread::sleep(Duration::from_millis(10));
        }
        stop_child(&process.child);
    }

    /// The last lines the workers wrote to stderr. Not to be stored: drivers may quote data.
    pub fn log(&self) -> String {
        let bytes: Vec<u8> = lock(&self.log).iter().copied().collect();
        String::from_utf8_lossy(&bytes).into_owned()
    }

    fn start(&self, number: u64) -> Result<Process, Error> {
        // stdout is the channel: what the JVM itself has to say goes to stderr
        let mut command = Command::new(&self.launch.java);
        // Ctrl+C in a terminal is for the client, which cancels the statement and then ends the
        // worker; the worker must not die of the same signal first
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut command, 0);
        let mut child = command
            .args([
                "-Xlog:disable",
                "-Xlog:all=warning:stderr",
                "-XX:+DisplayVMOutputToStderr",
                // the default collector keeps about 70 MiB more for the same results, and is
                // no faster with the one thread which reads them (BOBR-199)
                "-XX:+UseSerialGC",
            ])
            .args(&self.launch.options)
            .arg("-cp")
            .arg(&self.launch.classpath)
            .arg(MAIN_CLASS)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| failed("Java could not be started").with_cause(&e))?;
        let pipes = (child.stdin.take(), child.stdout.take(), child.stderr.take());
        let child = Arc::new(Mutex::new(child));
        let (Some(stdin), Some(stdout), Some(stderr)) = pipes else {
            stop_child(&child);
            return Err(failed("Java was started without pipes"));
        };
        keep(stderr, Arc::clone(&self.log));
        let input = Input(Arc::new(Mutex::new(Some(stdin))));
        let (sender, receiver) = greet(stdout, input.clone(), self.launch.start_timeout)
            .inspect_err(|_| stop_child(&child))?;
        let routes: Routes = Arc::new(Mutex::new(Some(HashMap::new())));
        let (child_of_reader, routes_of_reader) = (Arc::clone(&child), Arc::clone(&routes));
        thread::spawn(move || route(receiver, &routes_of_reader, &child_of_reader));
        Ok(Process {
            number,
            sender,
            input,
            child,
            routes,
        })
    }
}

impl Drop for Supervisor {
    fn drop(&mut self) {
        // the worker ends by itself, the reading thread collects it
        if let Some(process) = lock(&self.state).process.take() {
            lock(&process.input.0).take();
        }
    }
}

type Channel = (Sender<Input>, Receiver<ChildStdout, Input>);

/// [`protocol::open`] with a limit of time. On a timeout the caller kills the process, which
/// ends the waiting thread.
fn greet(stdout: ChildStdout, input: Input, timeout: Duration) -> Result<Channel, Error> {
    let (done, greeted) = mpsc::channel();
    thread::spawn(move || done.send(protocol::open(stdout, input)));
    greeted
        .recv_timeout(timeout)
        .map_err(|_| failed("The JDBC worker did not start in time"))?
}

fn keep(mut stderr: ChildStderr, log: Arc<Mutex<VecDeque<u8>>>) {
    thread::spawn(move || {
        let mut bytes = [0; 4096];
        while let Ok(read @ 1..) = stderr.read(&mut bytes) {
            let mut log = lock(&log);
            log.extend(&bytes[..read]);
            let over = log.len().saturating_sub(LOG_LIMIT);
            log.drain(..over);
        }
    });
}

fn route(mut receiver: Receiver<ChildStdout, Input>, routes: &Routes, child: &Mutex<Child>) {
    let lost = loop {
        let message = match receiver.receive() {
            Ok(message) => message,
            Err(lost) => break lost,
        };
        let (request, last) = match &message {
            Message::Connected { request, .. }
            | Message::Done { request, .. }
            | Message::Cancelled { request, .. } => (*request, true),
            Message::Failed(failure) => (failure.request, true),
            Message::Columns { request, .. } | Message::Warnings { request, .. } => {
                (*request, false)
            }
            Message::Page { request, more, .. } => (*request, !more),
            // the channel refuses what only the client sends
            _ => continue,
        };
        if let Some(waiting) = lock(routes).as_mut() {
            let to = if last {
                waiting.remove(&request)
            } else {
                waiting.get(&request).cloned()
            };
            // nobody listens to a request which was dropped
            if let Some(to) = to {
                let _ = to.send(Ok(message));
            }
        }
    };
    stop_child(child);
    let waiting = lock(routes).take().unwrap_or_default();
    for (request, outcome) in lost.requests {
        if let Some(to) = waiting.get(&request) {
            let _ = to.send(Err(Gone {
                outcome,
                error: failed(&lost.error.to_string()),
            }));
        }
    }
}

fn send(process: Process, id: u64, message: &Message) -> Result<Request, Gone> {
    // refused here, because the channel would break on it
    if message.encode().map_err(not_sent)?.len() > MAX_FRAME {
        return Err(not_sent(failed("The request is too large")));
    }
    let (to, replies) = mpsc::channel();
    match lock(&process.routes).as_mut() {
        Some(waiting) => waiting.insert(id, to),
        None => return Err(not_sent(failed("The JDBC worker has stopped"))),
    };
    if let Err(error) = process.sender.send(message) {
        if let Some(waiting) = lock(&process.routes).as_mut() {
            waiting.remove(&id);
        }
        // a channel which cannot be written to is of no more use
        let _ = lock(&process.child).kill();
        return Err(not_sent(error));
    }
    Ok(Request {
        id,
        process: process.number,
        sender: process.sender,
        replies,
        finished: false,
    })
}

/// A request and its replies. Dropping it before the final reply cancels it.
pub struct Request {
    id: u64,
    process: u64,
    sender: Sender<Input>,
    replies: mpsc::Receiver<Reply>,
    finished: bool,
}

impl Request {
    /// The next reply. Blocks until there is one.
    pub fn receive(&mut self) -> Reply {
        let reply = self.replies.recv().unwrap_or_else(|_| Err(self.over()));
        self.note(reply)
    }

    /// `None` when there is no reply yet.
    pub fn next_timeout(&mut self, timeout: Duration) -> Option<Reply> {
        let reply = match self.replies.recv_timeout(timeout) {
            Ok(reply) => reply,
            Err(RecvTimeoutError::Timeout) => return None,
            Err(RecvTimeoutError::Disconnected) => Err(self.over()),
        };
        Some(self.note(reply))
    }

    /// The connection a `Connected` reply to this request made.
    pub fn session(&self, reply: &Message) -> Option<Session> {
        match reply {
            Message::Connected { session, .. } => Some(Session {
                process: self.process,
                id: *session,
            }),
            _ => None,
        }
    }

    /// Asks for the next page.
    pub fn fetch(&self, max_rows: u64, max_bytes: u64) -> Result<(), Error> {
        self.sender.send(&Message::Fetch {
            request: self.id,
            max_rows,
            max_bytes,
        })
    }

    /// The request still ends with its own final reply.
    pub fn cancel(&self) -> Result<(), Error> {
        self.sender.send(&Message::Cancel { request: self.id })
    }

    /// Releases a result which has rows left.
    pub fn close(&mut self) -> Result<(), Error> {
        // nothing is left to cancel when the request is dropped
        self.finished = true;
        self.sender.send(&Message::Close { request: self.id })
    }

    fn over(&self) -> Gone {
        not_sent(failed("The request has no more replies"))
    }

    fn note(&mut self, reply: Reply) -> Reply {
        self.finished = !matches!(
            reply,
            Ok(Message::Columns { .. }
                | Message::Warnings { .. }
                | Message::Page { more: true, .. })
        );
        reply
    }
}

impl Drop for Request {
    fn drop(&mut self) {
        if !self.finished {
            // nothing to do about a broken channel here
            let _ = self.cancel();
        }
    }
}
