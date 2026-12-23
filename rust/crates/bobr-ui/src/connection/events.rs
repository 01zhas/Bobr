//! The shell commands of connection events, as `processEvents` of DBeaver's
//! `DataSourceDescriptor` runs them. A command runs only after the user has approved it.

use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use bobr_workspace::behavior::{Event, ShellCommand};

use super::Profile;

/// The commands of one connection and the processes which they left running.
#[derive(Default)]
pub struct Hooks {
    commands: Vec<ShellCommand>,
    values: HashMap<&'static str, String>,
    /// Those to stop when the connection closes.
    stop: Vec<Child>,
}

impl Hooks {
    pub fn new(profile: &Profile) -> Self {
        let settings = &profile.settings;
        // The password is left out: it goes to the driver only, never to another process
        let values = [
            ("host", &settings.host),
            ("port", &settings.port),
            ("server", &settings.server),
            ("database", &settings.database),
            ("user", &settings.user),
            ("url", &settings.url),
        ]
        .into_iter()
        .map(|(name, value)| (name, value.clone().unwrap_or_default()))
        .chain([
            ("datasource", profile.name.clone()),
            ("connection.type", profile.behavior.kind.id.clone()),
        ])
        .collect();
        Self {
            commands: profile.behavior.commands.clone(),
            values,
            stop: Vec::new(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.commands.is_empty() && self.stop.is_empty()
    }

    /// Runs the commands of `event` and says what was started and what failed. A failure does
    /// not stop the connection. Blocks while a command which asks for that is waited for.
    pub fn run(&mut self, event: Event) -> Vec<String> {
        let mut log = Vec::new();
        for command in self.commands.iter().filter(|c| c.event == event) {
            let mut words = split(&command.command, !cfg!(windows))
                .into_iter()
                .map(|word| expand(word, &self.values));
            let Some(program) = words.next() else {
                continue;
            };
            let mut process = Command::new(&program);
            process
                .args(words)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            if let Some(directory) = &command.working_directory {
                process.current_dir(directory);
            }
            match process.spawn() {
                Ok(mut child) => {
                    log.push(format!("{program} ({event:?})"));
                    if command.wait {
                        wait(&mut child, command.timeout_ms);
                    }
                    if command.terminate_at_disconnect {
                        self.stop.push(child);
                    } else {
                        // collects the process when it ends
                        std::thread::spawn(move || child.wait());
                    }
                }
                Err(error) => log.push(format!("{program} ({event:?}): {error}")),
            }
            let pause = u64::try_from(command.pause_after_ms).unwrap_or(0);
            std::thread::sleep(Duration::from_millis(pause));
        }
        log
    }

    /// Stops the processes which live only as long as the connection.
    pub fn stop(&mut self) {
        for mut child in self.stop.drain(..) {
            _ = child.kill();
            _ = child.wait();
        }
    }
}

/// Waits up to `timeout_ms`, or for as long as it takes when that is negative.
fn wait(child: &mut Child, timeout_ms: i32) {
    let Ok(limit) = u64::try_from(timeout_ms) else {
        _ = child.wait();
        return;
    };
    let until = Instant::now() + Duration::from_millis(limit);
    while matches!(child.try_wait(), Ok(None)) && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// `RuntimeUtils.splitCommandLine`: words are split at blanks outside quotes, and a backslash
/// escapes where `escapes` is set. No shell reads the command.
fn split(line: &str, escapes: bool) -> Vec<String> {
    let mut words = Vec::new();
    let mut word = String::new();
    // whether a word has begun, and the quote which is open
    let (mut begun, mut quote, mut escaped) = (false, None, false);
    for ch in line.chars() {
        if escaped {
            // inside quotes a backslash only escapes that quote or a backslash
            if quote.is_some_and(|quote| ch != quote && ch != '\\') {
                word.push('\\');
            }
            word.push(ch);
            escaped = false;
        } else if ch == '\\' && escapes {
            (escaped, begun) = (true, true);
        } else if quote == Some(ch) {
            quote = None;
        } else if quote.is_some() {
            word.push(ch);
        } else if ch == '\'' || ch == '"' {
            (quote, begun) = (Some(ch), true);
        } else if !ch.is_whitespace() {
            word.push(ch);
            begun = true;
        } else if begun {
            words.push(std::mem::take(&mut word));
            begun = false;
        }
    }
    if escaped {
        word.push('\\');
    }
    if begun {
        words.push(word);
    }
    words
}

/// Puts the values of the connection into one word, so that a value with a blank stays in it.
/// An unknown variable is left as it is.
fn expand(word: String, values: &HashMap<&'static str, String>) -> String {
    values.iter().fold(word, |word, (name, value)| {
        word.replace(&format!("${{{name}}}"), value)
    })
}

const APPROVED: &str = "approved-commands.json";

fn approved(root: &Path) -> BTreeSet<(String, String)> {
    fs::read(root.join(APPROVED))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

fn key(command: &ShellCommand) -> (String, String) {
    let directory = command.working_directory.clone().unwrap_or_default();
    (command.command.clone(), directory)
}

/// Those commands of the profile which the user has not approved yet.
pub fn unapproved(root: &Path, profile: &Profile) -> Vec<ShellCommand> {
    let approved = approved(root);
    let commands = profile.behavior.commands.iter();
    commands
        .filter(|command| !approved.contains(&key(command)))
        .cloned()
        .collect()
}

pub fn approve(root: &Path, commands: &[ShellCommand]) -> std::io::Result<()> {
    let mut approved = approved(root);
    approved.extend(commands.iter().map(key));
    fs::write(root.join(APPROVED), serde_json::to_vec_pretty(&approved)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_line_is_split_as_dbeaver_splits_it() {
        assert_eq!(split("  a  b c ", true), ["a", "b", "c"]);
        assert_eq!(
            split(r#"a "b c" 'd"e' f"g h"i"#, true),
            ["a", "b c", "d\"e", "fg hi"]
        );
        assert_eq!(
            split(r#"a\ b "c\"d\e" "" f\"#, true),
            ["a b", r#"c"d\e"#, "", r"f\"]
        );
        assert_eq!(
            split(r"C:\tools\x.exe -v", false),
            [r"C:\tools\x.exe", "-v"]
        );
        assert_eq!(split("\"open", true), ["open"]);
    }

    #[test]
    fn variables_stay_inside_their_word() {
        let values = HashMap::from([("host", "a b".to_owned())]);
        assert_eq!(expand("-h=${host}".to_owned(), &values), "-h=a b");
        assert_eq!(expand("${password}".to_owned(), &values), "${password}");
    }
}
