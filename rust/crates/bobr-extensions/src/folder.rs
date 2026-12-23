//! An extension which the user installs: a folder with `extension.json` and a program.
//!
//! The program runs once for each command, so a crash is an error of that command and nothing
//! stays in memory between two. It gets one JSON object on its input and answers with the text
//! for the user on its output. It is not a sandbox: the program runs with the rights of the user.

use std::io::{Read, Write as _};
use std::path::{Component, Path, PathBuf};
use std::process::{Command as Process, Stdio};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use bobr_core::{Error, ErrorCode};
use serde_json::{Value, json};

use crate::{ApiVersion, Command, Context, Contribution, Extension, Manifest, Permission};

pub const MANIFEST_FILE: &str = "extension.json";
/// A command which runs longer is stopped.
const TIME_LIMIT: Duration = Duration::from_secs(60);
/// What is kept of the answer of a program.
const ANSWER_LIMIT: u64 = 1024 * 1024;

/// What the manifest says a command starts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Program {
    /// Inside the folder of the extension.
    pub file: PathBuf,
    /// Before the program, for scripts: `["python3"]`.
    pub interpreter: Vec<String>,
}

#[derive(Debug)]
pub struct FolderExtension {
    manifest: Manifest,
    program: Program,
    /// Id and title.
    commands: Vec<(String, String)>,
    folder: PathBuf,
}

impl FolderExtension {
    pub fn read(folder: &Path) -> Result<Self, Error> {
        let file = folder.join(MANIFEST_FILE);
        let text = std::fs::read_to_string(&file)
            .map_err(|error| invalid(format!("{}: {error}", file.display())))?;
        let json: Value = serde_json::from_str(&text)
            .map_err(|error| invalid(format!("{}: {error}", file.display())))?;
        let missing = |key: &str| invalid(format!("{MANIFEST_FILE} has no {key}"));
        let text = |value: &Value, key: &str| {
            let text = value[key].as_str().filter(|text| !text.is_empty());
            text.map(str::to_owned).ok_or_else(|| missing(key))
        };
        let texts = |key: &str| -> Result<Vec<String>, Error> {
            let list = json[key].as_array().map(Vec::as_slice).unwrap_or_default();
            list.iter()
                .map(|item| item.as_str().map(str::to_owned).ok_or_else(|| missing(key)))
                .collect()
        };

        let id = text(&json, "id")?;
        // it names a folder
        let plain = |c: char| c.is_ascii_alphanumeric() || "._-".contains(c);
        if id.starts_with('.') || !id.chars().all(plain) {
            return Err(invalid(format!("Extension ID {id} is not a plain name")));
        }
        let api = text(&json, "api")?;
        let api = api
            .split_once('.')
            .and_then(|(major, minor)| {
                Some(ApiVersion {
                    major: major.parse().ok()?,
                    minor: minor.parse().ok()?,
                })
            })
            .ok_or_else(|| invalid(format!("Extension {id}: api {api} is not major.minor")))?;
        let permissions = texts("permissions")?
            .iter()
            .map(|name| match name.as_str() {
                "connection" => Ok(Permission::Connection),
                "script" => Ok(Permission::Script),
                other => Err(invalid(format!(
                    "Extension {id} asks for an unknown permission {other}"
                ))),
            })
            .collect::<Result<Vec<_>, _>>()?;
        let file = PathBuf::from(text(&json, "program")?);
        let inside = |part: Component| matches!(part, Component::Normal(_));
        if !file.components().all(inside) || !folder.join(&file).is_file() {
            return Err(invalid(format!(
                "Extension {id}: {} is not a file of the extension",
                file.display()
            )));
        }
        let commands = json["commands"]
            .as_array()
            .ok_or_else(|| missing("commands"))?;
        let commands = commands
            .iter()
            .map(|command| Ok((text(command, "id")?, text(command, "title")?)))
            .collect::<Result<Vec<_>, Error>>()?;

        Ok(Self {
            manifest: Manifest {
                version: text(&json, "version")?,
                id,
                api,
                permissions,
            },
            program: Program {
                file,
                interpreter: texts("interpreter")?,
            },
            commands,
            folder: folder.to_owned(),
        })
    }

    pub fn program(&self) -> &Program {
        &self.program
    }

    pub fn commands(&self) -> &[(String, String)] {
        &self.commands
    }
}

impl Extension for FolderExtension {
    fn manifest(&self) -> Manifest {
        self.manifest.clone()
    }

    fn contributions(&self) -> Vec<Contribution> {
        self.commands
            .iter()
            .map(|(id, _)| {
                Contribution::Command(Arc::new(Run {
                    id: id.clone(),
                    program: self.program.clone(),
                    folder: self.folder.clone(),
                }))
            })
            .collect()
    }
}

struct Run {
    id: String,
    program: Program,
    folder: PathBuf,
}

impl Command for Run {
    fn id(&self) -> &str {
        &self.id
    }

    fn run(&self, context: &Context) -> Result<String, Error> {
        let mut request = json!({"command": self.id});
        if context.allows(Permission::Connection)
            && let Some(connection) = context.connection()?
        {
            request["connection"] = json!({
                "name": connection.name,
                "driver": connection.driver,
            });
        }
        if context.allows(Permission::Script)
            && let Some(script) = context.script()?
        {
            request["script"] = json!(script);
        }
        run(&self.folder, &self.program, request.to_string(), TIME_LIMIT)
    }
}

fn run(folder: &Path, program: &Program, input: String, limit: Duration) -> Result<String, Error> {
    let file = folder.join(&program.file);
    let mut process = match program.interpreter.split_first() {
        Some((first, rest)) => {
            let mut process = Process::new(first);
            process.args(rest).arg(&file);
            process
        }
        None => Process::new(&file),
    };
    // The environment of Bobr may hold passwords, such as PGPASSWORD
    process.env_clear();
    for name in ["PATH", "HOME", "LANG", "SystemRoot"] {
        if let Some(value) = std::env::var_os(name) {
            process.env(name, value);
        }
    }
    let mut child = process
        .current_dir(folder)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| failed(format!("{}: {error}", file.display())))?;

    // Threads, so that a program which fills one pipe before it reads another does not hang
    let mut stdin = child.stdin.take().expect("piped");
    thread::spawn(move || _ = stdin.write_all(input.as_bytes()));
    let output = read_apart(child.stdout.take().expect("piped"));
    let errors = read_apart(child.stderr.take().expect("piped"));
    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if started.elapsed() < limit => thread::sleep(Duration::from_millis(10)),
            result => {
                _ = child.kill();
                _ = child.wait();
                return Err(failed(match result {
                    Err(error) => error.to_string(),
                    Ok(_) => format!("Stopped after {} seconds", limit.as_secs()),
                }));
            }
        }
    };
    let answer = |pipe: thread::JoinHandle<Vec<u8>>| {
        String::from_utf8_lossy(&pipe.join().unwrap_or_default())
            .trim_end()
            .to_owned()
    };
    if !status.success() {
        return Err(failed(format!("{status}: {}", answer(errors))));
    }
    Ok(answer(output))
}

/// Keeps the start of what a program writes and drops the rest.
fn read_apart(mut pipe: impl Read + Send + 'static) -> thread::JoinHandle<Vec<u8>> {
    thread::spawn(move || {
        let mut kept = Vec::new();
        _ = (&mut pipe).take(ANSWER_LIMIT).read_to_end(&mut kept);
        _ = std::io::copy(&mut pipe, &mut std::io::sink());
        kept
    })
}

fn invalid(message: String) -> Error {
    Error::new(ErrorCode::InvalidArgument, message)
}

fn failed(message: String) -> Error {
    Error::new(ErrorCode::Internal, message)
}
