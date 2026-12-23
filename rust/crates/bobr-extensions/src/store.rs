//! The installed extensions: `extensions/<id>/` and `extensions.json` in the data folder.
//!
//! Installing and updating are the same: the folder is copied and left disabled, so that new code
//! never runs before the user has seen what it asks for.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use bobr_core::{Error, ErrorCode};
use serde_json::{Value, json};

use crate::{Extension as _, FolderExtension, Host, Registry};

const FOLDER: &str = "extensions";
const STATE: &str = "extensions.json";

/// One installed extension, for a list of them.
#[derive(Debug)]
pub struct Installed {
    pub id: String,
    pub enabled: bool,
    /// `Err` when the folder cannot be read; it can still be removed.
    pub extension: Result<FolderExtension, Error>,
}

pub struct Store {
    root: PathBuf,
}

impl Store {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    pub fn list(&self) -> Vec<Installed> {
        let enabled = self.enabled();
        let mut ids: Vec<String> = fs::read_dir(self.root.join(FOLDER))
            .into_iter()
            .flatten()
            .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
            .filter(|name| !name.starts_with('.'))
            .collect();
        ids.sort();
        ids.into_iter()
            .map(|id| Installed {
                enabled: enabled.contains(&id),
                extension: FolderExtension::read(&self.folder(&id)),
                id,
            })
            .collect()
    }

    /// Copies the extension of `source` in, over an older version of it. Returns its ID.
    pub fn install(&self, source: &Path) -> Result<String, Error> {
        let id = FolderExtension::read(source)?.manifest().id;
        let folder = self.folder(&id);
        let new = self.folder(&format!(".new-{id}"));
        let old = self.folder(&format!(".old-{id}"));
        _ = fs::remove_dir_all(&new);
        _ = fs::remove_dir_all(&old);
        // checked as a whole before it replaces anything
        let checked = copy(source, &new).and_then(|()| {
            let extension = FolderExtension::read(&new)?;
            Registry::new().install(Box::new(extension)).map(drop)
        });
        if let Err(error) = checked {
            _ = fs::remove_dir_all(&new);
            return Err(error);
        }
        // off before the new code is in place
        self.set_enabled(&id, false)?;
        if folder.exists() {
            fs::rename(&folder, &old).map_err(|error| io(&folder, &error))?;
        }
        fs::rename(&new, &folder).map_err(|error| io(&folder, &error))?;
        _ = fs::remove_dir_all(&old);
        Ok(id)
    }

    /// Enabling grants every permission the manifest lists; the caller has shown them.
    pub fn set_enabled(&self, id: &str, on: bool) -> Result<(), Error> {
        let mut enabled = self.enabled();
        let changed = match on {
            true => enabled.insert(id.to_owned()),
            false => enabled.remove(id),
        };
        if !changed {
            return Ok(());
        }
        fs::create_dir_all(&self.root).map_err(|error| io(&self.root, &error))?;
        let file = self.root.join(STATE);
        let new = self.root.join(format!("{STATE}.new"));
        let text = json!({ "enabled": enabled }).to_string();
        fs::write(&new, text)
            .and_then(|()| fs::rename(&new, &file))
            .map_err(|error| io(&file, &error))
    }

    pub fn remove(&self, id: &str) -> Result<(), Error> {
        self.set_enabled(id, false)?;
        let folder = self.folder(id);
        fs::remove_dir_all(&folder).map_err(|error| io(&folder, &error))
    }

    /// Runs a command of an enabled extension. The files are read again each time.
    pub fn run(&self, id: &str, command: &str, host: &dyn Host) -> Result<String, Error> {
        if !self.enabled().contains(id) {
            return Err(Error::new(
                ErrorCode::InvalidArgument,
                format!("Extension {id} is not enabled"),
            ));
        }
        let extension = FolderExtension::read(&self.folder(id))?;
        let permissions = extension.manifest().permissions;
        let mut registry = Registry::new();
        let id = registry.install(Box::new(extension))?;
        for permission in permissions {
            registry.grant(&id, permission)?;
        }
        registry.enable(&id)?;
        registry.run_command(command, host)
    }

    fn folder(&self, id: &str) -> PathBuf {
        self.root.join(FOLDER).join(id)
    }

    fn enabled(&self) -> BTreeSet<String> {
        let text = fs::read_to_string(self.root.join(STATE)).unwrap_or_default();
        let json: Value = serde_json::from_str(&text).unwrap_or_default();
        let list = json["enabled"].as_array().into_iter().flatten();
        list.filter_map(|id| id.as_str().map(str::to_owned))
            .collect()
    }
}

/// Links are refused: they could bring in files which the user did not choose.
fn copy(from: &Path, to: &Path) -> Result<(), Error> {
    fs::create_dir_all(to).map_err(|error| io(to, &error))?;
    for entry in fs::read_dir(from).map_err(|error| io(from, &error))? {
        let entry = entry.map_err(|error| io(from, &error))?;
        let path = entry.path();
        let target = to.join(entry.file_name());
        let kind = entry.file_type().map_err(|error| io(&path, &error))?;
        if kind.is_dir() {
            copy(&path, &target)?;
        } else if kind.is_file() {
            fs::copy(&path, &target).map_err(|error| io(&path, &error))?;
        } else {
            return Err(Error::new(
                ErrorCode::InvalidArgument,
                format!("{} is not a plain file", path.display()),
            ));
        }
    }
    Ok(())
}

fn io(path: &Path, error: &std::io::Error) -> Error {
    Error::new(ErrorCode::Internal, format!("{}: {error}", path.display()))
}
