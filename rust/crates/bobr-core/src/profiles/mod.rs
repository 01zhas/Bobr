//! Settings and connection profiles of the native client.
//!
//! A value is looked up in the connection, then in its project, then in the settings of the user,
//! then in those of the application. [`Profiles::reset`] removes one key from one of these levels.
//!
//! Nothing here can hold a secret: [`Profiles::set`] refuses keys and addresses that carry one, and
//! passwords go through [`Vault`]. So the file, an export and `Debug` have none. The one thing this
//! cannot see is a password typed into a free field, such as the user name.

mod file;
mod secrets;

use std::collections::{BTreeMap, BTreeSet};
use std::hash::{BuildHasher, RandomState};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::credentials::{Kept, Secret, Vault};
use crate::{Error, ErrorCode};

/// The settings of one level. Values are text, as in DBeaver preferences.
pub type Settings = BTreeMap<String, String>;

/// One level of settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope<'a> {
    Application,
    User,
    Project(&'a str),
    /// A connection profile, by id. Its host, port, database and user name are settings too.
    Connection(&'a str),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Profile {
    /// Need not be unique.
    pub name: String,
    pub provider: String,
    pub driver: String,
    pub project: String,
    pub folder: Option<String>,
    pub settings: Settings,
    /// Names of the secrets that the credential store has for this profile.
    saved: BTreeSet<String>,
}

impl Profile {
    pub fn new(name: &str, provider: &str, driver: &str, project: &str) -> Self {
        Self {
            name: name.to_owned(),
            provider: provider.to_owned(),
            driver: driver.to_owned(),
            project: project.to_owned(),
            folder: None,
            settings: Settings::new(),
            saved: BTreeSet::new(),
        }
    }

    pub fn saved_secrets(&self) -> impl Iterator<Item = &str> {
        self.saved.iter().map(String::as_str)
    }
}

/// Everything that is stored in one file.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Profiles {
    application: Settings,
    user: Settings,
    projects: BTreeMap<String, Settings>,
    connections: BTreeMap<String, Profile>,
}

impl Profiles {
    pub fn profile(&self, id: &str) -> Option<&Profile> {
        self.connections.get(id)
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, &Profile)> {
        self.connections.iter().map(|(id, p)| (id.as_str(), p))
    }

    /// Adds a profile under a new id. Saved secrets of `profile` are not taken over.
    pub fn add(&mut self, mut profile: Profile) -> Result<String, Error> {
        for (key, value) in &profile.settings {
            secrets::check(key, value)?;
        }
        profile.saved.clear();
        let id = self.new_id(&profile.driver);
        self.connections.insert(id.clone(), profile);
        Ok(id)
    }

    /// Renames a profile or moves it to another folder or project. The id and the secrets stay.
    pub fn move_to(
        &mut self,
        id: &str,
        name: &str,
        project: &str,
        folder: Option<&str>,
    ) -> Result<(), Error> {
        let profile = self.profile_mut(id)?;
        profile.name = name.to_owned();
        profile.project = project.to_owned();
        profile.folder = folder.map(str::to_owned);
        Ok(())
    }

    /// Copies a profile with its secrets. The copy does not depend on the original.
    pub fn duplicate(&mut self, id: &str, name: &str, vault: &mut Vault) -> Result<String, Error> {
        let mut copy = self.profile_mut(id)?.clone();
        copy.name = name.to_owned();
        let names = std::mem::take(&mut copy.saved);
        let copy_id = self.add(copy)?;
        for secret_name in names {
            if let Some(secret) = vault.get(id, &secret_name, true) {
                self.set_secret(&copy_id, &secret_name, secret, true, vault)?;
            }
        }
        Ok(copy_id)
    }

    /// Removes a profile. Returns `false` when the store kept one of its secrets, which then has
    /// to be deleted by hand: nothing refers to it any more.
    pub fn remove(&mut self, id: &str, vault: &mut Vault) -> Result<bool, Error> {
        let profile = self.connections.remove(id).ok_or_else(unknown_profile)?;
        vault.close(id);
        let mut clean = true;
        for name in &profile.saved {
            clean &= vault.delete(id, name).is_ok();
        }
        Ok(clean)
    }

    /// Takes a new password or key. With `save` it goes to the credential store, and stays in
    /// memory only when the store does not work.
    pub fn set_secret(
        &mut self,
        id: &str,
        name: &str,
        secret: Secret,
        save: bool,
        vault: &mut Vault,
    ) -> Result<Kept, Error> {
        let profile = self.profile_mut(id)?;
        let kept = vault.put(id, name, secret, save);
        match kept {
            Kept::Saved => profile.saved.insert(name.to_owned()),
            Kept::Session => profile.saved.remove(name),
        };
        Ok(kept)
    }

    /// The secret for the driver. `None` means that the user has to enter it.
    pub fn secret(&self, id: &str, name: &str, vault: &Vault) -> Option<Secret> {
        let profile = self.connections.get(id)?;
        vault.get(id, name, profile.saved.contains(name))
    }

    /// The value in effect at `scope` and the level it comes from.
    pub fn get<'a>(&'a self, scope: Scope<'a>, key: &str) -> Option<(&'a str, Scope<'a>)> {
        let mut scope = scope;
        loop {
            if let Some(value) = self.settings(scope).and_then(|s| s.get(key)) {
                return Some((value, scope));
            }
            scope = match scope {
                Scope::Connection(id) => Scope::Project(&self.connections.get(id)?.project),
                Scope::Project(_) => Scope::User,
                Scope::User => Scope::Application,
                Scope::Application => return None,
            };
        }
    }

    pub fn set(&mut self, scope: Scope, key: &str, value: &str) -> Result<(), Error> {
        secrets::check(key, value)?;
        let settings = match scope {
            Scope::Application => &mut self.application,
            Scope::User => &mut self.user,
            Scope::Project(name) => self.projects.entry(name.to_owned()).or_default(),
            Scope::Connection(id) => &mut self.profile_mut(id)?.settings,
        };
        settings.insert(key.to_owned(), value.to_owned());
        Ok(())
    }

    /// Removes one key of one level, so that the value of the level above takes effect.
    pub fn reset(&mut self, scope: Scope, key: &str) {
        let settings = match scope {
            Scope::Application => Some(&mut self.application),
            Scope::User => Some(&mut self.user),
            Scope::Project(name) => self.projects.get_mut(name),
            Scope::Connection(id) => self.connections.get_mut(id).map(|p| &mut p.settings),
        };
        if let Some(settings) = settings {
            settings.remove(key);
        }
    }

    fn settings(&self, scope: Scope) -> Option<&Settings> {
        match scope {
            Scope::Application => Some(&self.application),
            Scope::User => Some(&self.user),
            Scope::Project(name) => self.projects.get(name),
            Scope::Connection(id) => self.connections.get(id).map(|p| &p.settings),
        }
    }

    fn profile_mut(&mut self, id: &str) -> Result<&mut Profile, Error> {
        self.connections.get_mut(id).ok_or_else(unknown_profile)
    }

    /// `<driver>-<time>-<random>`, the shape of DBeaver ids. The id is not to be parsed.
    fn new_id(&self, driver: &str) -> String {
        loop {
            let time = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos() as u64);
            // `RandomState` is seeded by the system, which is enough for an id that only has to
            // differ from the other ids, also those made on another computer.
            let random = RandomState::new().hash_one(time);
            let id = format!("{driver}-{time:x}-{random:x}");
            if !self.connections.contains_key(&id) {
                return id;
            }
        }
    }
}

fn unknown_profile() -> Error {
    Error::new(ErrorCode::InvalidArgument, "No such connection profile")
}
