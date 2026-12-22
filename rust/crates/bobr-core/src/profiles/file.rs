//! The JSON form of [`Profiles`], the file and the export.

use std::fs;
use std::io::Write;
use std::path::Path;

use serde_json::{Map, Value, json};

use super::{Profile, Profiles, Settings, secrets};
use crate::{Error, ErrorCode};

/// A newer or unknown format is refused as a whole, and so is an unknown field: what is not read
/// would be lost on the next save.
const VERSION: u64 = 1;

impl Profiles {
    /// The content of the profile file. It names the saved secrets but holds none.
    pub fn to_json(&self) -> String {
        self.encode(true)
    }

    /// For another computer: the same without the names of saved secrets.
    pub fn export(&self) -> String {
        self.encode(false)
    }

    pub fn from_json(text: &str) -> Result<Self, Error> {
        // The parser's message can quote the text, so it is not passed on.
        let root: Value = serde_json::from_str(text).map_err(|_| broken("not JSON"))?;
        let mut root = object(root)?;
        if root.remove("version").and_then(|v| v.as_u64()) != Some(VERSION) {
            return Err(broken("unsupported version"));
        }
        let mut profiles = Profiles {
            application: settings(take(&mut root, "application")?)?,
            user: settings(take(&mut root, "user")?)?,
            ..Profiles::default()
        };
        for (name, value) in object(take(&mut root, "projects")?)? {
            profiles.projects.insert(name, settings(value)?);
        }
        for (id, value) in object(take(&mut root, "connections")?)? {
            profiles.connections.insert(id, profile(value)?);
        }
        finished(root)?;
        Ok(profiles)
    }

    /// Adds the connections of an export under new ids, so that none takes over a profile or a
    /// saved secret that is already here. Settings that are set here win.
    pub fn import(&mut self, text: &str) -> Result<Vec<String>, Error> {
        let other = Profiles::from_json(text)?;
        merge(&mut self.application, other.application);
        merge(&mut self.user, other.user);
        for (name, settings) in other.projects {
            merge(self.projects.entry(name).or_default(), settings);
        }
        other
            .connections
            .into_values()
            .map(|p| self.add(p))
            .collect()
    }

    /// Replaces the file in one step: a crash leaves the old or the new one.
    pub fn save(&self, path: &Path) -> Result<(), Error> {
        let temp = path.with_extension("tmp");
        let write = || -> std::io::Result<()> {
            let mut file = fs::File::create(&temp)?;
            file.write_all(self.to_json().as_bytes())?;
            file.sync_all()?;
            fs::rename(&temp, path)
        };
        write()
            .map_err(|e| Error::new(ErrorCode::Internal, "Cannot save the profiles").with_cause(&e))
    }

    /// An absent file is an empty store. A file that cannot be read is an error, never an empty
    /// store that the next save would write over it.
    pub fn load(path: &Path) -> Result<Self, Error> {
        match fs::read_to_string(path) {
            Ok(text) => Self::from_json(&text),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => {
                Err(Error::new(ErrorCode::Internal, "Cannot read the profiles").with_cause(&e))
            }
        }
    }

    fn encode(&self, with_saved: bool) -> String {
        let connections: Map<String, Value> = self
            .connections
            .iter()
            .map(|(id, p)| {
                let mut value = json!({
                    "name": p.name,
                    "provider": p.provider,
                    "driver": p.driver,
                    "project": p.project,
                    "settings": p.settings,
                });
                if let Some(folder) = &p.folder {
                    value["folder"] = json!(folder);
                }
                if with_saved && !p.saved.is_empty() {
                    value["saved"] = json!(p.saved);
                }
                (id.clone(), value)
            })
            .collect();
        let root = json!({
            "version": VERSION,
            "application": self.application,
            "user": self.user,
            "projects": self.projects,
            "connections": connections,
        });
        format!("{root:#}\n")
    }
}

fn merge(into: &mut Settings, from: Settings) {
    for (key, value) in from {
        into.entry(key).or_insert(value);
    }
}

fn profile(value: Value) -> Result<Profile, Error> {
    let mut fields = object(value)?;
    let mut profile = Profile::new(
        &string(take(&mut fields, "name")?)?,
        &string(take(&mut fields, "provider")?)?,
        &string(take(&mut fields, "driver")?)?,
        &string(take(&mut fields, "project")?)?,
    );
    profile.settings = settings(take(&mut fields, "settings")?)?;
    profile.folder = fields.remove("folder").map(string).transpose()?;
    if let Some(Value::Array(saved)) = fields.remove("saved") {
        profile.saved = saved.into_iter().map(string).collect::<Result<_, _>>()?;
    }
    finished(fields)?;
    Ok(profile)
}

/// A file edited by hand does not get secrets in either.
fn settings(value: Value) -> Result<Settings, Error> {
    object(value)?
        .into_iter()
        .map(|(key, value)| {
            let value = string(value)?;
            secrets::check(&key, &value)?;
            Ok((key, value))
        })
        .collect()
}

fn object(value: Value) -> Result<Map<String, Value>, Error> {
    match value {
        Value::Object(map) => Ok(map),
        _ => Err(broken("an object is expected")),
    }
}

fn string(value: Value) -> Result<String, Error> {
    match value {
        Value::String(text) => Ok(text),
        _ => Err(broken("a string is expected")),
    }
}

fn take(fields: &mut Map<String, Value>, name: &str) -> Result<Value, Error> {
    fields
        .remove(name)
        .ok_or_else(|| broken("a field is missing"))
}

fn finished(fields: Map<String, Value>) -> Result<(), Error> {
    if fields.is_empty() {
        Ok(())
    } else {
        Err(broken("unknown field"))
    }
}

fn broken(what: &str) -> Error {
    Error::new(
        ErrorCode::InvalidArgument,
        format!("Cannot read the profiles: {what}"),
    )
}
