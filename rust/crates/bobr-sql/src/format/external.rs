//! The external formatter (`SQLFormatterExternal`): a command of the user reads the SQL from its
//! input, or from a temporary file named by `${file}`, and prints the result.

use std::fs::OpenOptions;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

const FILE_VARIABLE: &str = "${file}";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct External {
    /// The program and its arguments; quotes keep blanks together.
    pub command: String,
    /// Pass the text in a file instead of the standard input.
    pub use_file: bool,
    pub timeout: Duration,
}

/// The words of a command line. Single and double quotes keep their blanks; there are no escapes,
/// so that Windows paths stay as they are.
fn words(command: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word = String::new();
    let (mut quote, mut started) = (None, false);
    for c in command.chars() {
        match quote {
            Some(open) if c == open => quote = None,
            Some(_) => word.push(c),
            None if c == '"' || c == '\'' => (quote, started) = (Some(c), true),
            None if c.is_whitespace() => {
                if started {
                    words.push(std::mem::take(&mut word));
                    started = false;
                }
            }
            None => {
                word.push(c);
                started = true;
            }
        }
    }
    if started {
        words.push(word);
    }
    words
}

/// The file with the text, removed when the command is done.
struct Temporary(PathBuf);

impl Temporary {
    fn write(text: &str) -> std::io::Result<Self> {
        static NUMBER: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "bobr-sql-format-{}-{}.sql",
            std::process::id(),
            NUMBER.fetch_add(1, Ordering::Relaxed)
        ));
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        // The text may hold data which other users of the machine must not read.
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut file = options.open(&path)?;
        let temporary = Temporary(path);
        file.write_all(text.as_bytes())?;
        Ok(temporary)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Temporary {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Reads a pipe to its end on a thread of its own, so that a full pipe never stops the command.
fn drain(pipe: Option<impl Read + Send + 'static>) -> mpsc::Receiver<Vec<u8>> {
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Some(mut pipe) = pipe {
            let _ = pipe.read_to_end(&mut bytes);
        }
        let _ = sender.send(bytes);
    });
    receiver
}

fn stop(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

impl External {
    /// What the command prints for `text`. Unlike Java, a failed command or an empty answer is an
    /// error and does not replace the text.
    pub fn run(&self, text: &str) -> Result<String, String> {
        let file = if self.use_file {
            Some(Temporary::write(text).map_err(|e| format!("Temporary file: {e}"))?)
        } else {
            None
        };
        let mut arguments = words(&self.command);
        if let Some(file) = &file {
            let path = file.path().to_string_lossy();
            for argument in &mut arguments {
                *argument = argument.replace(FILE_VARIABLE, &path);
            }
        }
        let Some((program, arguments)) = arguments.split_first() else {
            return Err("No command of an external formatter is set".to_owned());
        };
        let deadline = Instant::now() + self.timeout;
        let mut child = Command::new(program)
            .args(arguments)
            .stdin(if self.use_file {
                Stdio::null()
            } else {
                Stdio::piped()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("The formatter did not start: {e}"))?;
        if let Some(mut input) = child.stdin.take() {
            let text = text.to_owned();
            // A command may answer before it has read everything, or not read at all.
            thread::spawn(move || input.write_all(text.as_bytes()));
        }
        let output = drain(child.stdout.take());
        let errors = drain(child.stderr.take());
        let timed_out = || "The formatter did not finish in time".to_owned();
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(10)),
                Ok(None) => {
                    stop(&mut child);
                    return Err(timed_out());
                }
                Err(e) => {
                    stop(&mut child);
                    return Err(format!("The formatter failed: {e}"));
                }
            }
        };
        // A process which the command left behind keeps the pipes open.
        let left = || deadline.saturating_duration_since(Instant::now());
        let output = output.recv_timeout(left()).map_err(|_| timed_out())?;
        if !status.success() {
            let errors = errors.recv_timeout(left()).unwrap_or_default();
            let errors = String::from_utf8_lossy(&errors);
            let first = errors.lines().next().unwrap_or_default();
            return Err(format!("The formatter failed ({status}): {first}"));
        }
        let output = String::from_utf8(output)
            .map_err(|_| "The formatter did not answer in UTF-8".to_owned())?;
        if output.trim().is_empty() {
            return Err("The formatter printed nothing".to_owned());
        }
        Ok(output)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_line_is_split_at_blanks() {
        assert_eq!(
            words(r#" pg_format  -u 1 "C:\Program Files\f" '' "#),
            ["pg_format", "-u", "1", r"C:\Program Files\f", ""]
        );
    }

    #[cfg(unix)]
    #[test]
    fn the_answer_of_the_command_is_taken() {
        let external = |command: &str, use_file| External {
            command: command.to_owned(),
            use_file,
            timeout: Duration::from_secs(10),
        };
        let upper = external("tr a-z A-Z", false);
        assert_eq!(upper.run("select 1"), Ok("SELECT 1".to_owned()));
        let cat = external("cat ${file}", true);
        assert_eq!(cat.run("select 'ю'"), Ok("select 'ю'".to_owned()));
        assert!(
            external("sh -c 'echo no >&2; exit 3'", false)
                .run("x")
                .is_err_and(|e| e.ends_with("no"))
        );
        assert!(external("true", false).run("x").is_err());
        assert!(external("", false).run("x").is_err());
        let slow = External {
            timeout: Duration::from_millis(100),
            ..external("sleep 5", false)
        };
        let started = Instant::now();
        assert!(slow.run("x").is_err());
        assert!(started.elapsed() < Duration::from_secs(3));
    }
}
