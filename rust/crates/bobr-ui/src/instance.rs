/*
 * DBeaver - Universal Database Manager
 * Copyright (C) 2010-2026 DBeaver Corp and others
 *
 * Licensed under the Apache License, Version 2.0 (the "License");
 * you may not use this file except in compliance with the License.
 * You may obtain a copy of the License at
 *
 *     http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing, software
 * distributed under the License is distributed on an "AS IS" BASIS,
 * WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
 * See the License for the specific language governing permissions and
 * limitations under the License.
 */

//! What the command line asks of the window, and how a second start hands it to the running one,
//! as `ApplicationInstanceServer` does. The channel is a socket file in the data folder which
//! only the user may open. It is there on Linux and macOS; on Windows each start is on its own.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use futures_channel::mpsc::{UnboundedReceiver, unbounded};
use serde_json::{Value, json};

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Command {
    pub files: Vec<PathBuf>,
    /// The `-con` specifications. They are not logged.
    pub connections: Vec<String>,
    pub close_tabs: bool,
    pub disconnect_all: bool,
    pub stop: bool,
    pub front: bool,
}

/// The command line of `bobr`.
#[derive(Debug, Default)]
pub struct Arguments {
    pub command: Command,
    pub data: Option<PathBuf>,
    pub import: Option<PathBuf>,
    /// Start another window even when one is running.
    pub new_instance: bool,
}

pub fn arguments(args: impl IntoIterator<Item = OsString>) -> Arguments {
    let mut found = Arguments::default();
    let command = &mut found.command;
    let mut args = args.into_iter();
    let string = |value: Option<OsString>| value.and_then(|v| v.into_string().ok());
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--data") => found.data = args.next().map(PathBuf::from),
            Some("--import") => found.import = args.next().map(PathBuf::from),
            Some("-f" | "-file" | "--file") => {
                // DBeaver takes several files separated by commas
                if let Some(value) = string(args.next()) {
                    let files = value.split(',').filter(|file| !file.is_empty());
                    command.files.extend(files.map(PathBuf::from));
                }
            }
            Some("-con" | "-connect" | "--connect" | "-ds-spec" | "--datasource-specification") => {
                command.connections.extend(string(args.next()));
            }
            Some("-newInstance" | "--new-instance") => found.new_instance = true,
            Some("-closeTabs") => command.close_tabs = true,
            Some("-disconnectAll") => command.disconnect_all = true,
            Some("-stop" | "-quit") => command.stop = true,
            Some("-bringToFront") => command.front = true,
            _ => command.files.push(PathBuf::from(arg)),
        }
    }
    found
}

impl Command {
    /// Whether there is something to hand to a running window.
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    fn encode(&self) -> String {
        // the other process may have another working folder
        let files = self.files.iter().map(|file| {
            let file = std::path::absolute(file).unwrap_or_else(|_| file.clone());
            file.to_string_lossy().into_owned()
        });
        json!({
            "files": files.collect::<Vec<_>>(),
            "connections": self.connections,
            "closeTabs": self.close_tabs,
            "disconnectAll": self.disconnect_all,
            "stop": self.stop,
            "front": self.front,
        })
        .to_string()
    }

    fn decode(text: &str) -> Option<Self> {
        let value: Value = serde_json::from_str(text).ok()?;
        let strings = |name: &str| {
            let list = value[name].as_array().into_iter().flatten();
            list.filter_map(Value::as_str)
                .map(str::to_owned)
                .collect::<Vec<_>>()
        };
        let flag = |name: &str| value[name].as_bool().unwrap_or_default();
        Some(Self {
            files: strings("files").into_iter().map(PathBuf::from).collect(),
            connections: strings("connections"),
            close_tabs: flag("closeTabs"),
            disconnect_all: flag("disconnectAll"),
            stop: flag("stop"),
            front: flag("front"),
        })
    }
}

#[cfg(unix)]
mod socket {
    use std::io::{BufRead as _, BufReader, Read as _, Write as _};
    use std::os::unix::fs::PermissionsExt as _;
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::time::Duration;

    use super::*;

    const WAIT: Duration = Duration::from_secs(5);
    /// A command line is shorter.
    const LIMIT: u64 = 1 << 20;

    fn file(data: &Path) -> PathBuf {
        data.join("instance.sock")
    }

    pub fn send(data: &Path, command: &Command) -> bool {
        let Ok(mut stream) = UnixStream::connect(file(data)) else {
            return false;
        };
        let answered = (|| {
            stream.set_write_timeout(Some(WAIT))?;
            stream.set_read_timeout(Some(WAIT))?;
            writeln!(stream, "{}", command.encode())?;
            let mut answer = String::new();
            BufReader::new(stream).read_line(&mut answer)?;
            std::io::Result::Ok(answer.trim() == "ok")
        })();
        answered.unwrap_or_default()
    }

    pub fn listen(data: &Path) -> Option<UnboundedReceiver<Command>> {
        let path = file(data);
        // a socket which nothing answers is left from a window which did not close it
        if UnixStream::connect(&path).is_ok() {
            return None;
        }
        _ = std::fs::remove_file(&path);
        let listener = UnixListener::bind(&path).ok()?;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).ok()?;
        let (sender, receiver) = unbounded();
        std::thread::Builder::new()
            .name("bobr-instance".into())
            .spawn(move || {
                for stream in listener.incoming().flatten() {
                    let _ = stream.set_read_timeout(Some(WAIT));
                    let mut line = String::new();
                    let read = BufReader::new(&stream).take(LIMIT).read_line(&mut line);
                    let Some(command) = read.ok().and_then(|_| Command::decode(&line)) else {
                        continue;
                    };
                    if sender.unbounded_send(command).is_err() {
                        break;
                    }
                    let _ = (&stream).write_all(b"ok\n");
                }
            })
            .ok()?;
        Some(receiver)
    }
}

#[cfg(not(unix))]
mod socket {
    use super::*;

    pub fn send(_: &Path, _: &Command) -> bool {
        false
    }

    pub fn listen(_: &Path) -> Option<UnboundedReceiver<Command>> {
        None
    }
}

/// Hands the command to the window which runs on the data folder. `false` when none answers.
pub fn send(data: &Path, command: &Command) -> bool {
    socket::send(data, command)
}

/// Takes the commands of later starts. `None` when another window already does.
pub fn listen(data: &Path) -> Option<UnboundedReceiver<Command>> {
    socket::listen(data)
}
