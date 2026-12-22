//! The statements which were sent, kept on this computer to be found and opened again. A statement
//! which mentions a password is not written, so that none ends up in the file.

use std::fs;
use std::io::Write as _;
use std::path::Path;

use bobr_workspace::write_atomic;
use serde_json::{Value, json};

/// Entries kept; the file is rewritten when it holds twice as many.
const KEPT: usize = 1000;
const FILE: &str = "history.jsonl";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Entry {
    pub sql: String,
    pub connection: String,
}

fn secret(sql: &str) -> bool {
    sql.to_ascii_lowercase().contains("password")
}

/// Appends the statements. The error is for the log.
pub(super) fn append(root: &Path, entries: &[Entry]) -> Result<(), String> {
    let mut options = fs::OpenOptions::new();
    options.append(true).create(true);
    // Statements hold data of the user
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(root.join(FILE)).map_err(|e| e.to_string())?;
    for entry in entries.iter().filter(|e| !secret(&e.sql)) {
        let line = json!({"sql": entry.sql, "connection": entry.connection});
        writeln!(file, "{line}").map_err(|e| e.to_string())?;
    }
    drop(file);
    let lines = read(root);
    if lines.len() > 2 * KEPT {
        let kept = lines[lines.len() - KEPT..].join("\n") + "\n";
        write_atomic(&root.join(FILE), kept.as_bytes()).map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn read(root: &Path) -> Vec<String> {
    let text = fs::read_to_string(root.join(FILE)).unwrap_or_default();
    text.lines().map(str::to_owned).collect()
}

/// The newest first, each statement of a connection once.
pub(super) fn load(root: &Path) -> Vec<Entry> {
    let mut seen = std::collections::HashSet::new();
    read(root)
        .iter()
        .rev()
        .filter_map(|line| {
            let value: Value = serde_json::from_str(line).ok()?;
            let text = |key: &str| value[key].as_str().map(str::to_owned);
            let entry = Entry {
                sql: text("sql")?,
                connection: text("connection")?,
            };
            seen.insert((entry.sql.clone(), entry.connection.clone()))
                .then_some(entry)
        })
        .take(KEPT)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn newest_first_once_and_without_passwords() {
        let root = std::env::temp_dir().join(format!("bobr-history-{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        let entry = |sql: &str| Entry {
            sql: sql.into(),
            connection: "c".into(),
        };
        append(&root, &[entry("select 1"), entry("select 2")]).unwrap();
        append(
            &root,
            &[entry("alter role a PASSWORD 'x'"), entry("select 1")],
        )
        .unwrap();
        assert_eq!(load(&root), [entry("select 1"), entry("select 2")]);
        fs::remove_dir_all(root).unwrap();
    }
}
