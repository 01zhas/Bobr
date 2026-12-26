//! Reads a DBeaver workspace. Nothing here opens a file for writing, and nothing reads
//! `credentials-config.json` or the secure storage: that is [`crate::secrets`].
//!
//! The formats are those of the contract recorded in BOBR-67.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use serde_json::{Map, Value};

use crate::files::{inside, io};
use crate::{Error, Result};

#[derive(Debug, Default)]
pub struct Workspace {
    pub projects: BTreeMap<String, Project>,
    pub tabs: Vec<Tab>,
    /// What could not be read or will not be carried over, for the report before an import.
    pub problems: Vec<String>,
}

#[derive(Debug, Default)]
pub struct Project {
    /// Connection folders and profiles, as in `data-sources.json` but without secrets.
    pub folders: Map<String, Value>,
    pub profiles: Map<String, Value>,
    /// Connection types of the user, by id, see [`crate::behavior`].
    pub types: Map<String, Value>,
    /// The network profiles of the project by name, each with its `handlers`.
    pub network_profiles: Map<String, Value>,
    /// Script path to the connection it uses, as in `project-metadata.json`.
    pub links: Map<String, Value>,
    /// Paths under the project of the files in `Scripts`.
    pub scripts: Vec<String>,
    /// Virtual keys, colors and the like of the tables, by connection.
    pub virtual_models: Map<String, Value>,
}

/// An editor which was open on a script.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tab {
    pub project: String,
    pub path: String,
    /// The caret, in UTF-16 code units.
    pub caret: usize,
    pub active: bool,
}

/// Fields of a connection which the client knows.
const KNOWN_FIELDS: &[&str] = &[
    "provider",
    "driver",
    "name",
    "save-password",
    "folder",
    "configuration",
    "description",
    "navigator-settings",
    "filters",
    "read-only",
    "show-system-objects",
    "navigator-show-only-entities",
    "navigator-hide-folders",
    "navigator-hide-virtual",
];

pub fn read(root: &Path) -> Result<Workspace> {
    let mut workspace = Workspace::default();
    let mut entries: Vec<_> = fs::read_dir(root)
        .map_err(|error| io(root, error))?
        .filter_map(|entry| entry.ok())
        .filter(|entry| entry.path().join(".project").is_file())
        .collect();
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let Ok(name) = entry.file_name().into_string() else {
            workspace
                .problems
                .push("a project name is not Unicode".into());
            continue;
        };
        let project = read_project(&entry.path(), &name, &mut workspace.problems);
        workspace.projects.insert(name, project);
    }
    read_tabs(root, &mut workspace);
    Ok(workspace)
}

/// The object of a JSON file; an absent file is an empty one.
fn json(path: &Path, problems: &mut Vec<String>) -> Map<String, Value> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Map::new(),
        Err(error) => {
            problems.push(format!("{}: {error}", path.display()));
            return Map::new();
        }
    };
    match serde_json::from_str::<Value>(&text) {
        Ok(Value::Object(object)) => object,
        _ => {
            problems.push(format!("{}: not a JSON object", path.display()));
            Map::new()
        }
    }
}

fn object(map: &mut Map<String, Value>, key: &str) -> Map<String, Value> {
    match map.remove(key) {
        Some(Value::Object(object)) => object,
        _ => Map::new(),
    }
}

/// Removes passwords and the like which were written into a connection by hand. Returns whether
/// anything was removed.
fn strip_secrets(value: &mut Value) -> bool {
    match value {
        Value::Object(map) => {
            let before = map.len();
            map.retain(|key, _| {
                let key = key.to_ascii_lowercase();
                !["password", "passwd", "secret", "token", "passphrase"]
                    .iter()
                    .any(|word| key.contains(word) && key != "save-password")
            });
            let mut removed = map.len() != before;
            for value in map.values_mut() {
                removed |= strip_secrets(value);
            }
            removed
        }
        Value::Array(values) => {
            let mut removed = false;
            for value in values {
                removed |= strip_secrets(value);
            }
            removed
        }
        Value::String(text) => {
            let safe = bobr_core::redact(text);
            let removed = safe != *text;
            if removed {
                *text = safe;
            }
            removed
        }
        _ => false,
    }
}

fn read_project(root: &Path, name: &str, problems: &mut Vec<String>) -> Project {
    let settings = root.join(".dbeaver");
    let mut sources = json(&settings.join("data-sources.json"), problems);
    let mut metadata = json(&settings.join("project-metadata.json"), problems);
    let mut project = Project {
        folders: object(&mut sources, "folders"),
        profiles: object(&mut sources, "connections"),
        types: object(&mut sources, "connection-types"),
        network_profiles: object(&mut sources, "network-profiles"),
        links: object(&mut metadata, "resources"),
        virtual_models: object(&mut sources, "virtual-models"),
        scripts: Vec::new(),
    };
    for (id, profile) in &mut project.profiles {
        if let Value::Object(fields) = profile {
            let unknown: Vec<&str> = fields
                .keys()
                .map(String::as_str)
                .filter(|key| !KNOWN_FIELDS.contains(key))
                .collect();
            if !unknown.is_empty() {
                problems.push(format!(
                    "{name}: profile {id} has fields the client does not use: {}",
                    unknown.join(", ")
                ));
            }
        }
        // `redact` hides host names too, so only the configuration's secrets are looked for in
        // text values which name one.
        if let Some(configuration) = profile.get_mut("configuration")
            && strip_configuration(configuration)
        {
            problems.push(format!("{name}: profile {id}: a secret was left out"));
        }
    }
    for (name, profile) in &mut project.network_profiles {
        let handlers = profile.get_mut("handlers").and_then(Value::as_object_mut);
        for handler in handlers.into_iter().flat_map(|all| all.values_mut()) {
            if strip_configuration(handler) {
                problems.push(format!("{name}: network profile: a secret was left out"));
            }
        }
    }
    list_scripts(root, "Scripts", &mut project.scripts, problems);
    project.scripts.sort();
    for path in project.links.keys() {
        if inside(root, path).is_ok_and(|file| !file.exists()) {
            problems.push(format!("{name}: {path} is linked but missing"));
        }
    }
    for (path, link) in &project.links {
        let id = link.get("default-datasource").and_then(Value::as_str);
        if id.is_some_and(|id| !project.profiles.contains_key(id)) {
            problems.push(format!(
                "{name}: {path} uses a profile which does not exist"
            ));
        }
    }
    project
}

/// Secret keys are dropped anywhere in the configuration; a JDBC URL with a secret is dropped
/// whole, since a partly hidden URL would not connect.
pub(crate) fn strip_configuration(configuration: &mut Value) -> bool {
    let Value::Object(map) = configuration else {
        return false;
    };
    let url_has_secret = map.get("url").and_then(Value::as_str).is_some_and(|url| {
        let url = url.to_ascii_lowercase();
        ["password=", "pwd=", "token=", "secret="]
            .iter()
            .any(|word| url.contains(word))
            || url.split_once("//").is_some_and(|(_, rest)| {
                rest.split(['/', '?', ';'])
                    .next()
                    .is_some_and(|authority| authority.contains('@'))
            })
    });
    if url_has_secret {
        map.remove("url");
    }
    let mut removed = url_has_secret;
    for (key, value) in map.iter_mut() {
        if key != "url" && key != "host" {
            removed |= match value {
                Value::Object(_) | Value::Array(_) => strip_secrets(value),
                _ => false,
            };
        }
    }
    let before = map.len();
    map.retain(|key, _| !key.to_ascii_lowercase().contains("password"));
    removed || map.len() != before
}

fn list_scripts(root: &Path, relative: &str, found: &mut Vec<String>, problems: &mut Vec<String>) {
    let Ok(entries) = fs::read_dir(root.join(relative)) else {
        return;
    };
    for entry in entries.filter_map(|entry| entry.ok()) {
        let Ok(name) = entry.file_name().into_string() else {
            problems.push(format!("a file name under {relative} is not Unicode"));
            continue;
        };
        let path = format!("{relative}/{name}");
        match entry.file_type() {
            Ok(kind) if kind.is_dir() => list_scripts(root, &path, found, problems),
            Ok(kind) if kind.is_file() => found.push(path),
            _ => problems.push(format!("{path} is a link and is not imported")),
        }
    }
}

/// The open editors, from the Eclipse workbench file. It is a one-time source: the format belongs
/// to Eclipse.
fn read_tabs(root: &Path, workspace: &mut Workspace) {
    let path = root.join(".metadata/.plugins/org.eclipse.e4.workbench/workbench.xmi");
    let Ok(text) = fs::read_to_string(&path) else {
        return;
    };
    let Ok(document) = roxmltree::Document::parse(&text) else {
        workspace
            .problems
            .push("workbench.xmi: tabs cannot be read".into());
        return;
    };
    let editors = document.descendants().filter(|node| {
        node.attribute("contributionURI")
            .is_some_and(|uri| uri.ends_with("CompatibilityEditor"))
    });
    for part in editors {
        let active = part
            .children()
            .any(|c| c.has_tag_name("tags") && c.text() == Some("active"));
        let Some(memento) = part
            .children()
            .find(|c| c.attribute("key") == Some("memento"))
            .and_then(|state| state.attribute("value"))
            .and_then(|value| roxmltree::Document::parse(value).ok())
        else {
            continue;
        };
        let child = |tag: &str| memento.descendants().find(|n| n.has_tag_name(tag));
        let Some((project, file)) = child("input")
            .and_then(|input| input.attribute("path"))
            .and_then(|path| path.trim_start_matches('/').split_once('/'))
        else {
            continue;
        };
        let present = workspace
            .projects
            .get(project)
            .is_some_and(|p| p.scripts.iter().any(|s| s == file));
        if !present {
            workspace
                .problems
                .push(format!("{project}: the tab of {file} has no script"));
            continue;
        }
        let caret = child("editorState")
            .and_then(|state| state.attribute("selectionOffset"))
            .and_then(|offset| offset.parse().ok())
            .unwrap_or(0);
        workspace.tabs.push(Tab {
            project: project.to_owned(),
            path: file.to_owned(),
            caret,
            active,
        });
    }
}

impl Workspace {
    /// The script of a project on disk, checked to stay inside it.
    pub(crate) fn script(root: &Path, project: &str, path: &str) -> Result<std::path::PathBuf> {
        if project.contains(['/', '\\']) {
            return Err(Error::Unsafe(project.to_owned()));
        }
        inside(&inside(root, project)?, path)
    }
}
