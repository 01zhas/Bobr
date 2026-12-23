//! The Git repository of one project folder, through the `git` program of the system, in place of
//! `org.jkiss.dbeaver.team.git.ui` and EGit.
//!
//! Nothing here reaches the network but [`Repo::clone_into`], [`Repo::fetch`], [`Repo::pull`] and
//! [`Repo::push`], nothing is ever forced, and nothing is asked on a terminal. Every answer is read
//! from Git again, so it is right after a restart and after changes made outside.

use std::ffi::OsStr;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// What Git said, without a password of an address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failed(pub String);

impl fmt::Display for Failed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Failed {}

pub type Result<T> = std::result::Result<T, Failed>;

/// A changed file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    /// Relative to the project folder, with `/`.
    pub path: String,
    /// The name it had before a rename.
    pub from: Option<String>,
    /// What the next commit takes: `M`, `A`, `D`, `R`, or `.` for nothing.
    pub staged: char,
    /// What is changed beyond that, `?` for a file Git does not know.
    pub unstaged: char,
    pub conflict: bool,
    /// Its name is that of a file of keys or passwords.
    pub secret: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Status {
    pub branch: String,
    /// Commits here and not there, and the reverse, when the branch follows one of a server.
    pub upstream: Option<(u64, u64)>,
    /// A merge stopped at conflicts and waits for its commit.
    pub merging: bool,
    pub files: Vec<Change>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub hash: String,
    pub author: String,
    pub date: String,
    pub subject: String,
}

/// Which version of a conflicting file is kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Ours,
    Theirs,
}

/// Written into a new repository.
const IGNORED: &str = ".*.tmp\n.env\n*.pem\n*.key\n*.p12\n*.pfx\ncredentials-config.json\n";

fn secret(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path).to_ascii_lowercase();
    name == ".env"
        || name.contains("credentials-config")
        || name.starts_with("id_rsa")
        || name.starts_with("id_ed25519")
        || [".pem", ".key", ".p12", ".pfx"]
            .iter()
            .any(|end| name.ends_with(end))
}

/// `scheme://user:password@host` without what is before the `@`.
fn redact(text: &str) -> String {
    let mut parts = text.split("://");
    let mut out = parts.next().unwrap_or_default().to_owned();
    for part in parts {
        let end = part
            .find(|c: char| c == '/' || c.is_whitespace() || c == '\'')
            .unwrap_or(part.len());
        out.push_str("://");
        out.push_str(match part[..end].rfind('@') {
            Some(at) => &part[at + 1..],
            None => part,
        });
    }
    out
}

/// Runs `git` in `dir`; `allowed` are the exit codes which are not failures.
fn git<I, S>(dir: &Path, allowed: &[i32], args: I) -> Result<String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let mut command = Command::new("git");
    command
        .arg("-C")
        .arg(dir)
        // a name with `*` or `:` is that file only, and names with letters of any language are
        // not quoted
        .args(["--literal-pathspecs", "-c", "core.quotepath=false"])
        .args(args)
        .stdin(Stdio::null())
        .env("GIT_TERMINAL_PROMPT", "0")
        // no address which runs a program, as `ext::` does
        .env("GIT_ALLOW_PROTOCOL", "file:git:http:https:ssh")
        .env("GIT_MERGE_AUTOEDIT", "no")
        // the answers are read, so they are not translated
        .env("LC_MESSAGES", "C");
    if std::env::var_os("GIT_SSH_COMMAND").is_none() {
        command.env("GIT_SSH_COMMAND", "ssh -o BatchMode=yes");
    }
    let output = command
        .output()
        .map_err(|error| Failed(format!("git could not be started: {error}")))?;
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    if output
        .status
        .code()
        .is_some_and(|code| code == 0 || allowed.contains(&code))
    {
        return Ok(text);
    }
    let said = String::from_utf8_lossy(&output.stderr);
    let said = if said.trim().is_empty() {
        &text
    } else {
        said.as_ref()
    };
    Err(Failed(redact(said.trim())))
}

/// The repository whose root is a project folder. A repository around the data folder, such as one
/// of the home folder, is not one of a project.
#[derive(Debug, Clone)]
pub struct Repo {
    dir: PathBuf,
}

impl Repo {
    pub fn open(dir: impl Into<PathBuf>) -> Option<Self> {
        let dir = dir.into();
        dir.join(".git").exists().then_some(Self { dir })
    }

    pub fn init(dir: impl Into<PathBuf>) -> Result<Self> {
        let dir = dir.into();
        let failed = |error: std::io::Error| Failed(error.to_string());
        fs::create_dir_all(&dir).map_err(failed)?;
        git(&dir, &[], ["init", "-q"])?;
        let ignore = dir.join(".gitignore");
        if !ignore.exists() {
            fs::write(ignore, IGNORED).map_err(failed)?;
        }
        Ok(Self { dir })
    }

    /// `dir` must not exist or be empty.
    pub fn clone_into(address: &str, dir: impl Into<PathBuf>) -> Result<Self> {
        let dir = dir.into();
        let parent = dir
            .parent()
            .ok_or_else(|| Failed("no folder for the project".to_owned()))?;
        fs::create_dir_all(parent).map_err(|error| Failed(error.to_string()))?;
        let args = [
            OsStr::new("clone"),
            OsStr::new("-q"),
            OsStr::new("--"),
            OsStr::new(address),
            dir.as_os_str(),
        ];
        git(parent, &[], args)?;
        Ok(Self { dir })
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn run(&self, args: &[&str]) -> Result<String> {
        git(&self.dir, &[], args)
    }

    pub fn status(&self) -> Result<Status> {
        let text = self.run(&[
            "status",
            "--porcelain=v2",
            "--branch",
            "--untracked-files=all",
            "-z",
        ])?;
        let mut status = Status {
            merging: self.dir.join(".git/MERGE_HEAD").exists(),
            ..Default::default()
        };
        let mut records = text.split('\0').filter(|record| !record.is_empty());
        while let Some(record) = records.next() {
            let (kind, rest) = record.split_once(' ').unwrap_or((record, ""));
            // the number of fields before the path
            let skipped = match kind {
                "#" => {
                    if let Some(branch) = rest.strip_prefix("branch.head ") {
                        status.branch = branch.to_owned();
                    } else if let Some(counts) = rest.strip_prefix("branch.ab ") {
                        let mut counts = counts
                            .split(' ')
                            .map(|n| n.trim_start_matches(['+', '-']).parse().unwrap_or(0));
                        status.upstream =
                            Some((counts.next().unwrap_or(0), counts.next().unwrap_or(0)));
                    }
                    continue;
                }
                "1" => 7,
                "2" => 8,
                "u" => 9,
                "?" => 0,
                _ => continue,
            };
            let mut fields = rest.splitn(skipped + 1, ' ');
            let mut letters = fields.clone().next().unwrap_or_default().chars();
            let path = fields.nth(skipped).unwrap_or_default().to_owned();
            let (staged, unstaged) = match kind {
                "?" => ('.', '?'),
                _ => (letters.next().unwrap_or('.'), letters.next().unwrap_or('.')),
            };
            status.files.push(Change {
                secret: secret(&path),
                path,
                // the old name of a rename is a record of its own
                from: (kind == "2")
                    .then(|| records.next().map(str::to_owned))
                    .flatten(),
                staged,
                unstaged,
                conflict: kind == "u",
            });
        }
        Ok(status)
    }

    /// The lines which `change` adds and removes, of what is staged or of what is not.
    pub fn diff(&self, change: &Change, staged: bool) -> Result<String> {
        if change.unstaged == '?' {
            // the whole file as added; this command says 1 when the two differ
            let args = ["diff", "--no-index", "--", "/dev/null", &change.path];
            return git(&self.dir, &[1], args);
        }
        let mut args = vec!["diff", "-M"];
        if staged {
            args.push("--cached");
        }
        args.push("--");
        args.extend(change.from.as_deref());
        args.push(&change.path);
        self.run(&args)
    }

    pub fn stage(&self, change: &Change) -> Result<()> {
        self.run(&["add", "-A", "--", &change.path]).map(drop)
    }

    /// Everything but the files of keys and passwords, which are staged one by one.
    pub fn stage_all(&self) -> Result<()> {
        let files = self.status()?.files;
        for change in files.iter().filter(|c| !c.secret && !c.conflict) {
            if change.unstaged != '.' {
                self.stage(change)?;
            }
        }
        Ok(())
    }

    /// The file stays as it is, only the next commit no longer takes it.
    pub fn unstage(&self, change: &Change) -> Result<()> {
        let mut args = vec!["reset", "-q", "--"];
        args.extend(change.from.as_deref());
        args.push(&change.path);
        self.run(&args).map(drop)
    }

    pub fn commit(&self, message: &str) -> Result<()> {
        if message.trim().is_empty() {
            return Err(Failed("The message of a commit is empty".to_owned()));
        }
        self.run(&["commit", "-q", "-m", message]).map(drop)
    }

    /// The last commits, the newest first, of one file when `path` names it. None before the
    /// first commit.
    pub fn log(&self, limit: usize, path: Option<&str>) -> Result<Vec<Entry>> {
        if self.run(&["rev-parse", "-q", "--verify", "HEAD"]).is_err() {
            return Ok(Vec::new());
        }
        let count = format!("-{limit}");
        let mut args = vec![
            "log",
            &count,
            "--date=iso",
            "--format=%h%x1f%an%x1f%ad%x1f%s",
        ];
        if let Some(path) = path {
            args.extend(["--", path]);
        }
        let text = self.run(&args)?;
        Ok(text
            .lines()
            .filter_map(|line| {
                let mut parts = line.splitn(4, '\u{1f}').map(str::to_owned);
                Some(Entry {
                    hash: parts.next()?,
                    author: parts.next()?,
                    date: parts.next()?,
                    subject: parts.next()?,
                })
            })
            .collect())
    }

    /// Local branches.
    pub fn branches(&self) -> Result<Vec<String>> {
        let text = self.run(&["branch", "--format=%(refname:short)"])?;
        Ok(text
            .lines()
            .filter(|name| !name.starts_with('('))
            .map(str::to_owned)
            .collect())
    }

    /// Goes to a branch, a new one with `create`. Git refuses when changes would be lost.
    pub fn switch(&self, branch: &str, create: bool) -> Result<()> {
        if branch.is_empty() || branch.starts_with('-') {
            return Err(Failed("Not a name of a branch".to_owned()));
        }
        let mut args = vec!["switch", "-q"];
        if create {
            args.push("-c");
        }
        args.push(branch);
        self.run(&args).map(drop)
    }

    /// The address of the server `origin`.
    pub fn remote(&self) -> Option<String> {
        let address = self.run(&["remote", "get-url", "origin"]).ok()?;
        Some(redact(address.trim()))
    }

    pub fn set_remote(&self, address: &str) -> Result<()> {
        let verb = match self.remote() {
            Some(_) => "set-url",
            None => "add",
        };
        self.run(&["remote", verb, "--", "origin", address])
            .map(drop)
    }

    pub fn fetch(&self) -> Result<()> {
        self.run(&["fetch", "-q"]).map(drop)
    }

    /// Takes the commits of the server, with a merge when both sides have new ones. `false` when
    /// the merge stopped at conflicts.
    pub fn pull(&self) -> Result<bool> {
        match self.run(&["pull", "-q", "--no-rebase", "--no-edit"]) {
            Ok(_) => Ok(true),
            Err(error) => match self.status()?.files.iter().any(|c| c.conflict) {
                true => Ok(false),
                false => Err(error),
            },
        }
    }

    /// Sends the branch. The server refuses when it has commits which are not here.
    pub fn push(&self) -> Result<()> {
        match self.status()?.upstream {
            Some(_) => self.run(&["push", "-q"]),
            None => self.run(&["push", "-q", "-u", "origin", "HEAD"]),
        }
        .map(drop)
    }

    /// Ends the conflict of a file with one of the two versions.
    pub fn resolve(&self, change: &Change, side: Side) -> Result<()> {
        let flag = match side {
            Side::Ours => "--ours",
            Side::Theirs => "--theirs",
        };
        match self.run(&["checkout", flag, "--", &change.path]) {
            Ok(_) => self.stage(change),
            // that side deleted the file
            Err(_) => self.run(&["rm", "-q", "-f", "--", &change.path]).map(drop),
        }
    }

    /// Goes back to where the branch was before the merge.
    pub fn abort_merge(&self) -> Result<()> {
        self.run(&["merge", "--abort"]).map(drop)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_password_of_an_address_is_not_said() {
        assert_eq!(
            redact("fatal: 'https://me:word@host/a.git' not found"),
            "fatal: 'https://host/a.git' not found"
        );
        assert_eq!(redact("no address a@b"), "no address a@b");
    }

    #[test]
    fn files_of_keys_are_known_by_name() {
        for path in [".env", "a/b/server.PEM", ".dbeaver/credentials-config.json"] {
            assert!(secret(path), "{path}");
        }
        assert!(!secret("Scripts/keys.sql"));
    }
}
