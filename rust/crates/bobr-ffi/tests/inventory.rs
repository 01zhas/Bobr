//! Keeps `BRIDGE.md` equal to the real boundary: a function or an adapter that is not listed there
//! has no recorded switch and no issue that removes it.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

const PLUGINS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../plugins");

struct Row {
    function: String,
    adapter: String,
    removal: String,
}

/// Reads table rows whose first cell is a function name in backticks.
fn rows() -> Vec<Row> {
    include_str!("../BRIDGE.md")
        .lines()
        .filter(|line| line.starts_with("| `bobr_"))
        .map(|line| {
            let cells: Vec<&str> = line.trim_matches('|').split('|').map(str::trim).collect();
            Row {
                function: cells[0].trim_matches('`').to_owned(),
                adapter: cells[1].trim_matches('`').to_owned(),
                removal: cells[cells.len() - 1].to_owned(),
            }
        })
        .collect()
}

fn exports() -> BTreeSet<String> {
    names_after(include_str!("../src/lib.rs"), "extern \"C\" fn ")
}

fn names_after(text: &str, prefix: &str) -> BTreeSet<String> {
    text.split(prefix)
        .skip(1)
        .map(|rest| {
            rest.chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                .collect()
        })
        .collect()
}

fn java_files(directory: &Path, found: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(directory).unwrap() {
        let entry = entry.unwrap();
        let path = entry.path();
        if entry.file_type().unwrap().is_dir() {
            java_files(&path, found);
        } else if path
            .extension()
            .is_some_and(|extension| extension == "java")
        {
            found.push(path);
        }
    }
}

#[test]
fn every_export_is_listed_once_with_an_issue_that_removes_it() {
    let rows = rows();
    let listed: BTreeSet<String> = rows.iter().map(|row| row.function.clone()).collect();
    assert_eq!(listed, exports());
    assert_eq!(rows.len(), listed.len(), "a function is listed twice");
    for row in &rows {
        assert!(row.removal.starts_with("BOBR-"), "{}", row.function);
    }
}

#[test]
fn java_calls_native_code_only_from_listed_adapters() {
    let mut files = Vec::new();
    java_files(Path::new(PLUGINS), &mut files);
    assert!(!files.is_empty());

    let mut called = BTreeSet::new();
    for file in files {
        // Some old sources are not UTF-8, only ASCII names matter here
        let text = String::from_utf8_lossy(&fs::read(&file).unwrap()).into_owned();
        let functions: BTreeSet<String> = names_after(&text, "\"bobr_")
            .iter()
            .map(|name| format!("bobr_{name}"))
            .collect();
        if functions.is_empty() && !text.contains("java.lang.foreign") {
            continue;
        }
        let listed: BTreeSet<String> = rows()
            .iter()
            .filter(|row| file.ends_with(&row.adapter))
            .map(|row| row.function.clone())
            .collect();
        assert_eq!(listed, functions, "{}", file.display());
        // The library is loaded in one place, and only that place compares the versions
        assert_eq!(
            text.contains(&format!("ABI_VERSION = {};", abi_version())),
            functions.contains("bobr_abi_version"),
            "{}: ABI version",
            file.display()
        );
        called.extend(functions);
    }
    assert_eq!(called, exports(), "an export has no caller in Java");
}

fn abi_version() -> String {
    let versions = names_after(include_str!("../src/lib.rs"), "ABI_VERSION: u32 = ");
    versions.into_iter().next().unwrap()
}
