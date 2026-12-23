//! Debugging a PL/pgSQL function through the server extension `pldbgapi`.
//!
//! One session calls the function and stops inside it; another one, the controller, steps it.
//! For a call of its own the breakpoint is set for the calling process only, so that nobody else
//! who calls the function is stopped. [`Debugger::attach`] instead waits for a call which some
//! other session makes; then the second session here only cancels the waiting.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::Duration;

use bobr_core::{Error, ErrorCode};
use bobr_jdbc::protocol::Message;
use bobr_jdbc::supervisor::{Session, Supervisor};

use super::{literal, plan::error_of, rows};

/// A step or a continue runs the function, which may take long.
const RUNNING: Duration = Duration::from_secs(600);
const ASKING: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Into,
    Over,
    Continue,
}

/// One entry of the call stack, the running one first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub function: u32,
    pub name: String,
    pub line: u32,
    pub arguments: String,
}

/// Where the function stands.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Stopped {
    /// The source of the running function; breakpoints count its lines from 1.
    pub source: Vec<String>,
    pub stack: Vec<Frame>,
    /// Name, type and value.
    pub variables: Vec<[String; 3]>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum State {
    Stopped(Stopped),
    /// The first row the call gave.
    Finished(String),
}

/// The two sessions of one run; of an attached one the second only cancels. They are closed with it: a breakpoint which was not reached stays
/// until its session ends.
struct Sessions {
    worker: Arc<Supervisor>,
    controller: Session,
    target: Session,
}

impl Drop for Sessions {
    fn drop(&mut self) {
        close(&self.worker, self.controller);
        close(&self.worker, self.target);
    }
}

fn close(worker: &Supervisor, session: Session) {
    let message = |request, session| Message::Disconnect { request, session };
    if let Ok(mut request) = worker.on(session, message) {
        _ = request.next_timeout(ASKING);
    }
}

/// A call which stands inside the function. Dropping it closes its sessions, which ends a call
/// that still runs with an error; do not drop it on the thread of a window.
pub struct Debugger {
    sessions: Sessions,
    listener: u32,
    /// The call of its own. An attached debugger has none.
    call: Option<Receiver<Result<String, Error>>>,
    /// The process of the controller, and the flag which cancels what it waits for.
    own: u32,
    cancel: Arc<AtomicBool>,
}

fn ask(
    worker: &Supervisor,
    session: Session,
    sql: String,
    timeout: Duration,
) -> Result<Vec<Vec<String>>, Error> {
    let found = rows::run(worker, session, sql, timeout).map_err(error_of)?;
    let text = |value| rows::text(value).unwrap_or_default();
    Ok(found
        .rows
        .iter()
        .map(|row| row.iter().map(text).collect())
        .collect())
}

/// The first cell of the first row.
fn one(worker: &Supervisor, session: Session, sql: String) -> Result<String, Error> {
    let rows = ask(worker, session, sql, ASKING)?;
    let cell = rows
        .into_iter()
        .next()
        .and_then(|row| row.into_iter().next());
    cell.ok_or_else(|| Error::new(ErrorCode::Database, "The server gave no answer"))
}

fn number(text: &str) -> Result<u32, Error> {
    text.parse()
        .map_err(|_| Error::new(ErrorCode::Database, "The server gave no number"))
}

impl Debugger {
    /// Checks the server and makes the listener of the controller. Gives it, the functions of
    /// the name and the process of the controller.
    fn listen(
        sessions: &Sessions,
        schema: &str,
        name: &str,
    ) -> Result<(u32, Vec<String>, u32), Error> {
        let (worker, controller) = (&*sessions.worker, sessions.controller);
        let refused = |message: &str| Error::new(ErrorCode::InvalidArgument, message);
        let installed = one(
            worker,
            controller,
            "select pg_catalog.count(*) from pg_catalog.pg_extension \
             where extname = 'pldbgapi'"
                .to_owned(),
        )?;
        if installed != "1" {
            return Err(refused(
                "The server has no debugger: run CREATE EXTENSION pldbgapi in this database",
            ));
        }
        let functions = ask(
            worker,
            controller,
            format!(
                "select p.oid::text from pg_catalog.pg_proc p join pg_catalog.pg_namespace n \
                 on n.oid = p.pronamespace where n.nspname = {} and p.proname = {}",
                literal(schema),
                literal(name)
            ),
            ASKING,
        )?;
        if functions.is_empty() {
            return Err(refused("There is no such function"));
        }
        let listener = number(&one(
            worker,
            controller,
            "select pldbg_create_listener()".to_owned(),
        )?)?;
        let pid = "select pg_catalog.pg_backend_pid()";
        let own = number(&one(worker, controller, pid.to_owned())?)?;
        let functions = functions
            .into_iter()
            .filter_map(|row| row.into_iter().next());
        Ok((listener, functions.collect(), own))
    }

    /// Waits until some session calls `schema.name`, that of the process `pid` or any one, and
    /// stops it at the start. Setting `cancel` ends the waiting, and later a step which waits.
    /// Both sessions have to be new ones, as for [`Debugger::start`].
    pub fn attach(
        worker: Arc<Supervisor>,
        controller: Session,
        canceller: Session,
        schema: &str,
        name: &str,
        pid: Option<u32>,
        cancel: Arc<AtomicBool>,
    ) -> Result<(Self, State), Error> {
        let sessions = Sessions {
            worker,
            controller,
            target: canceller,
        };
        let (listener, functions, own) = Self::listen(&sessions, schema, name)?;
        let pid = pid.map_or_else(|| "null".to_owned(), |pid| pid.to_string());
        for function in &functions {
            one(
                &sessions.worker,
                controller,
                format!("select pldbg_set_global_breakpoint({listener}, {function}, -1, {pid})"),
            )?;
        }
        let debugger = Self {
            sessions,
            listener,
            call: None,
            own,
            cancel,
        };
        debugger.cancellable(format!("select pldbg_wait_for_target({listener})"))?;
        let state = debugger.state()?;
        Ok((debugger, state))
    }

    /// Whether it waits for calls of others.
    pub fn attached(&self) -> bool {
        self.call.is_none()
    }

    /// A statement of the controller which may wait; of an attached debugger the flag ends it.
    fn cancellable(&self, sql: String) -> Result<Vec<Vec<String>>, Error> {
        if !self.attached() {
            return self.ask(sql, RUNNING);
        }
        let done = AtomicBool::new(false);
        let (worker, own, canceller) = (&*self.sessions.worker, self.own, self.sessions.target);
        let (flag, finished) = (&*self.cancel, &done);
        thread::scope(|scope| {
            scope.spawn(move || {
                while !finished.load(Ordering::SeqCst) {
                    if flag.load(Ordering::SeqCst) {
                        let cancel = format!("select pg_catalog.pg_cancel_backend({own})");
                        _ = ask(worker, canceller, cancel, ASKING);
                    }
                    thread::sleep(Duration::from_millis(200));
                }
            });
            let result = self.ask(sql, RUNNING);
            done.store(true, Ordering::SeqCst);
            result
        })
    }

    /// Runs `call` on `target` and stops it at the start of a function `schema.name`.
    /// The function really runs, with whatever it changes. Both sessions have to be new ones
    /// which nothing else uses: they are closed here or with the debugger.
    pub fn start(
        worker: Arc<Supervisor>,
        controller: Session,
        target: Session,
        schema: &str,
        name: &str,
        call: &str,
    ) -> Result<(Self, State), Error> {
        let sessions = Sessions {
            worker: worker.clone(),
            controller,
            target,
        };
        let refused = |message: &str| Error::new(ErrorCode::InvalidArgument, message);
        let (listener, functions, own) = Self::listen(&sessions, schema, name)?;
        let pid = "select pg_catalog.pg_backend_pid()";
        let caller = number(&one(&worker, target, pid.to_owned())?)?;
        for oid in &functions {
            one(
                &worker,
                controller,
                format!("select pldbg_set_global_breakpoint({listener}, {oid}, -1, {caller})"),
            )?;
        }

        let waiting = Arc::new(AtomicBool::new(true));
        let (sent, received) = mpsc::channel();
        {
            let (worker, waiting) = (worker.clone(), waiting.clone());
            let call = call.to_owned();
            thread::spawn(move || {
                let result = ask(&worker, target, call, RUNNING)
                    .map(|rows| rows.first().map_or_else(String::new, |row| row.join(", ")));
                _ = sent.send(result);
                // a call which never reached the function would be waited for without end
                while waiting.load(Ordering::SeqCst) {
                    let cancel = format!("select pg_catalog.pg_cancel_backend({own})");
                    _ = ask(&worker, target, cancel, ASKING);
                    thread::sleep(Duration::from_millis(500));
                }
                // The server does not say that the function returned while the session which ran
                // it stays open: a step would wait for another call of that session.
                close(&worker, target);
            });
        }
        let reached = ask(
            &worker,
            controller,
            format!("select pldbg_wait_for_target({listener})"),
            RUNNING,
        );
        waiting.store(false, Ordering::SeqCst);
        if let Err(error) = reached {
            return Err(match received.recv_timeout(ASKING) {
                Ok(Err(call)) => call,
                Ok(Ok(_)) => refused("The call ended without reaching the function"),
                Err(_) => error,
            });
        }
        let debugger = Self {
            sessions,
            listener,
            call: Some(received),
            own,
            cancel: Arc::default(),
        };
        let state = debugger.state()?;
        Ok((debugger, state))
    }

    fn ask(&self, sql: String, timeout: Duration) -> Result<Vec<Vec<String>>, Error> {
        ask(
            &self.sessions.worker,
            self.sessions.controller,
            sql,
            timeout,
        )
    }

    /// Runs one step. The function may end with it.
    pub fn step(&self, step: Step) -> Result<State, Error> {
        let name = match step {
            Step::Into => "pldbg_step_into",
            Step::Over => "pldbg_step_over",
            Step::Continue => "pldbg_continue",
        };
        let listener = self.listener;
        match self.cancellable(format!("select * from {name}({listener})")) {
            Ok(_) => self.state(),
            // "debugger connection terminated": the function returned. 08006 is its state.
            Err(error) if error.to_string().contains("08006") => self.finished(),
            Err(error) => Err(error),
        }
    }

    fn finished(&self) -> Result<State, Error> {
        let Some(call) = &self.call else {
            // the session of the call stays open: only its end says that it returned
            return Ok(State::Finished(String::new()));
        };
        let result = call
            .recv_timeout(ASKING)
            .map_err(|_| Error::new(ErrorCode::Database, "The call did not come back"))?;
        result.map(State::Finished)
    }

    /// Sets or removes a breakpoint on a line of a function of the stack.
    pub fn breakpoint(&self, function: u32, line: u32, set: bool) -> Result<(), Error> {
        let name = if set {
            "pldbg_set_breakpoint"
        } else {
            "pldbg_drop_breakpoint"
        };
        let listener = self.listener;
        self.ask(
            format!("select {name}({listener}, {function}, {line})"),
            ASKING,
        )
        .map(drop)
    }

    /// Ends the call with an error, which rolls back what it did.
    pub fn abort(&self) -> Result<(), Error> {
        let listener = self.listener;
        self.ask(format!("select pldbg_abort_target({listener})"), ASKING)?;
        // the call ends with the error which was asked for
        if let Some(call) = &self.call {
            _ = call.recv_timeout(ASKING);
        }
        Ok(())
    }

    fn state(&self) -> Result<State, Error> {
        let listener = self.listener;
        let found = self.ask(
            format!(
                "select func::text, targetname, linenumber::text, args \
                 from pldbg_get_stack({listener}) order by level"
            ),
            ASKING,
        )?;
        let stack = found
            .into_iter()
            .map(|row| {
                Ok(Frame {
                    function: number(&row[0])?,
                    name: row[1].clone(),
                    line: number(&row[2])?,
                    arguments: row[3].clone(),
                })
            })
            .collect::<Result<Vec<_>, Error>>()?;
        let Some(top) = stack.first() else {
            return self.finished();
        };
        let source = one(
            &self.sessions.worker,
            self.sessions.controller,
            format!("select pldbg_get_source({listener}, {})", top.function),
        )?;
        let variables = self.ask(
            format!(
                "select name::text, pg_catalog.format_type(dtype, null), value::text \
                 from pldbg_get_variables({listener})"
            ),
            ASKING,
        )?;
        Ok(State::Stopped(Stopped {
            source: source.lines().map(str::to_owned).collect(),
            variables: variables
                .into_iter()
                .map(|row| [row[0].clone(), row[1].clone(), row[2].clone()])
                .collect(),
            stack,
        }))
    }
}
