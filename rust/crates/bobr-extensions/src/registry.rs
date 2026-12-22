//! Installed extensions and their lifecycle.
//!
//! Every call into an extension goes through [`guard`], so a failing or panicking extension
//! produces a diagnostic and leaves the client and the other extensions running.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;

use bobr_core::{Error, ErrorCode};

use crate::{
    API_VERSION, Command, Context, Contribution, Exporter, Extension, Host, Manifest, Permission,
    Row,
};

struct Entry {
    extension: Box<dyn Extension>,
    manifest: Manifest,
    commands: BTreeMap<String, Arc<dyn Command>>,
    exporters: BTreeMap<String, Arc<dyn Exporter>>,
    granted: BTreeSet<Permission>,
    enabled: bool,
}

#[derive(Default)]
pub struct Registry {
    entries: BTreeMap<String, Entry>,
}

impl Registry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Installs and enables the built-in extensions. Returns what failed, the rest works.
    pub fn start(&mut self, extensions: Vec<Box<dyn Extension>>) -> Vec<Error> {
        extensions
            .into_iter()
            .filter_map(|extension| {
                self.install(extension)
                    .and_then(|id| self.enable(&id))
                    .err()
            })
            .collect()
    }

    /// Adds a disabled extension without any permissions and returns its ID.
    pub fn install(&mut self, extension: Box<dyn Extension>) -> Result<String, Error> {
        let entry = load(extension)?;
        let id = entry.manifest.id.clone();
        if self.entries.contains_key(&id) {
            return Err(invalid(format!("Extension {id} is already installed")));
        }
        self.check_conflicts(&entry)?;
        self.entries.insert(id.clone(), entry);
        Ok(id)
    }

    /// Replaces an installed extension with another version of it.
    ///
    /// Grants stay as far as the new version still asks for them. When the new version is
    /// rejected or does not activate, the old one keeps running.
    pub fn update(&mut self, extension: Box<dyn Extension>) -> Result<(), Error> {
        let mut entry = load(extension)?;
        let id = entry.manifest.id.clone();
        let old = self.entry(&id)?;
        self.check_conflicts(&entry)?;
        entry.granted = old
            .granted
            .iter()
            .filter(|permission| entry.manifest.permissions.contains(permission))
            .copied()
            .collect();
        let enabled = old.enabled;
        // The old version is off while the new one starts, both may want the same resource.
        self.disable(&id)?;
        if enabled {
            if let Err(error) = guard(&id, "activation", || entry.extension.activate()) {
                return match self.enable(&id) {
                    Ok(()) => Err(error),
                    Err(restore) => Err(restore.with_cause(&error)),
                };
            }
            entry.enabled = true;
        }
        self.entries.insert(id, entry);
        Ok(())
    }

    pub fn enable(&mut self, id: &str) -> Result<(), Error> {
        let entry = self.entry_mut(id)?;
        if !entry.enabled {
            guard(id, "activation", || entry.extension.activate())?;
            entry.enabled = true;
        }
        Ok(())
    }

    /// The extension is disabled even when its `deactivate` fails.
    pub fn disable(&mut self, id: &str) -> Result<(), Error> {
        let entry = self.entry_mut(id)?;
        if !entry.enabled {
            return Ok(());
        }
        entry.enabled = false;
        guard(id, "deactivation", || {
            entry.extension.deactivate();
            Ok(())
        })
    }

    /// Removes the extension. A failure of its `deactivate` is returned after the removal.
    pub fn uninstall(&mut self, id: &str) -> Result<(), Error> {
        let deactivated = self.disable(id);
        self.entries.remove(id);
        deactivated
    }

    pub fn grant(&mut self, id: &str, permission: Permission) -> Result<(), Error> {
        let entry = self.entry_mut(id)?;
        if !entry.manifest.permissions.contains(&permission) {
            return Err(invalid(format!(
                "Extension {id} does not ask for the {permission:?} permission"
            )));
        }
        entry.granted.insert(permission);
        Ok(())
    }

    pub fn revoke(&mut self, id: &str, permission: Permission) -> Result<(), Error> {
        self.entry_mut(id)?.granted.remove(&permission);
        Ok(())
    }

    /// Manifests of the installed extensions with their enabled state, ordered by ID.
    pub fn extensions(&self) -> impl Iterator<Item = (&Manifest, bool)> {
        self.entries
            .values()
            .map(|entry| (&entry.manifest, entry.enabled))
    }

    /// IDs of the commands of the enabled extensions.
    pub fn commands(&self) -> impl Iterator<Item = &str> {
        self.enabled()
            .flat_map(|entry| entry.commands.keys().map(String::as_str))
    }

    /// IDs of the exporters of the enabled extensions.
    pub fn exporters(&self) -> impl Iterator<Item = &str> {
        self.enabled()
            .flat_map(|entry| entry.exporters.keys().map(String::as_str))
    }

    pub fn run_command(&self, command: &str, host: &dyn Host) -> Result<String, Error> {
        let (entry, handler) = self
            .enabled()
            .find_map(|entry| Some((entry, entry.commands.get(command)?)))
            .ok_or_else(|| invalid(format!("No enabled extension has the command {command}")))?;
        guard(&entry.manifest.id, command, || {
            handler.run(&entry.context(host))
        })
    }

    pub fn export(
        &self,
        exporter: &str,
        host: &dyn Host,
        columns: &[String],
        rows: &mut dyn Iterator<Item = Result<Row, Error>>,
        out: &mut dyn Write,
    ) -> Result<(), Error> {
        let (entry, handler) = self
            .enabled()
            .find_map(|entry| Some((entry, entry.exporters.get(exporter)?)))
            .ok_or_else(|| invalid(format!("No enabled extension has the exporter {exporter}")))?;
        guard(&entry.manifest.id, exporter, || {
            handler.export(&entry.context(host), columns, rows, out)
        })
    }

    fn enabled(&self) -> impl Iterator<Item = &Entry> {
        self.entries.values().filter(|entry| entry.enabled)
    }

    fn entry(&self, id: &str) -> Result<&Entry, Error> {
        self.entries.get(id).ok_or_else(|| not_installed(id))
    }

    fn entry_mut(&mut self, id: &str) -> Result<&mut Entry, Error> {
        self.entries.get_mut(id).ok_or_else(|| not_installed(id))
    }

    /// Command and exporter IDs are unique across extensions, disabled ones included.
    fn check_conflicts(&self, new: &Entry) -> Result<(), Error> {
        for (id, other) in &self.entries {
            if *id == new.manifest.id {
                continue;
            }
            let command = new
                .commands
                .keys()
                .find(|k| other.commands.contains_key(*k));
            let exporter = new
                .exporters
                .keys()
                .find(|k| other.exporters.contains_key(*k));
            if let Some(taken) = command.or(exporter) {
                return Err(invalid(format!(
                    "Extension {}: {taken} already belongs to extension {id}",
                    new.manifest.id
                )));
            }
        }
        Ok(())
    }
}

impl Entry {
    fn context<'a>(&'a self, host: &'a dyn Host) -> Context<'a> {
        Context {
            extension: &self.manifest.id,
            granted: &self.granted,
            host,
        }
    }
}

/// Reads and checks what an extension declares.
fn load(extension: Box<dyn Extension>) -> Result<Entry, Error> {
    let (manifest, contributions) = guard("(unknown)", "installation", || {
        Ok((extension.manifest(), extension.contributions()))
    })?;
    let id = &manifest.id;
    if id.is_empty() {
        return Err(invalid("An extension has an empty ID"));
    }
    if !API_VERSION.supports(manifest.api) {
        return Err(invalid(format!(
            "Extension {id} {} needs API {}, Bobr provides {API_VERSION}",
            manifest.version, manifest.api
        )));
    }
    let mut commands = BTreeMap::new();
    let mut exporters = BTreeMap::new();
    for contribution in contributions {
        let (name, repeated) = guard(id, "installation", || {
            Ok(match contribution {
                Contribution::Command(command) => {
                    let name = command.id().to_owned();
                    let repeated = commands.insert(name.clone(), command).is_some();
                    (name, repeated)
                }
                Contribution::Exporter(exporter) => {
                    let name = exporter.id().to_owned();
                    let repeated = exporters.insert(name.clone(), exporter).is_some();
                    (name, repeated)
                }
            })
        })?;
        if repeated {
            return Err(invalid(format!("Extension {id} declares {name} twice")));
        }
    }
    Ok(Entry {
        extension,
        manifest,
        commands,
        exporters,
        granted: BTreeSet::new(),
        enabled: false,
    })
}

/// Runs code of an extension and names the extension in what it fails with.
///
/// The text of a panic is dropped here, it can hold anything. The panic hook of the process still
/// prints it, so the client has to set its own hook before it runs foreign code.
fn guard<T>(
    extension: &str,
    operation: &str,
    call: impl FnOnce() -> Result<T, Error>,
) -> Result<T, Error> {
    match catch_unwind(AssertUnwindSafe(call)) {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(cause)) => Err(Error::new(
            cause.code(),
            format!("Extension {extension}: {operation} failed"),
        )
        .with_cause(&cause)),
        Err(_) => Err(Error::new(
            ErrorCode::Internal,
            format!("Extension {extension}: {operation} panicked"),
        )),
    }
}

fn invalid(message: impl AsRef<str>) -> Error {
    Error::new(ErrorCode::InvalidArgument, message)
}

fn not_installed(id: &str) -> Error {
    invalid(format!("Extension {id} is not installed"))
}
