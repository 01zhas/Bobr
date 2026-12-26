//! The client's own copy of a workspace:
//!
//! ```text
//! state.json          profiles, links and open tabs, `version` 1; state.json.bak is the previous one
//! projects/<name>/    script files
//! recovery/           buffers which were not saved
//! backup/             the previous content of each saved script
//! trash/              deleted scripts
//! ```

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};

use crate::files::{Buffer, Stamp, inside, io, read, write_atomic};
use crate::legacy::{self, Tab, Workspace};
use crate::{Error, Result};

const VERSION: u64 = 1;

/// What an import did.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Imported {
    pub profiles: usize,
    pub scripts: usize,
    /// Scripts which changed both here and in the old workspace, or were deleted here. The store
    /// keeps its own state of them.
    pub kept: Vec<String>,
    /// See [`legacy::Workspace::problems`].
    pub problems: Vec<String>,
}

/// One client at a time: the store does not lock against a second process.
pub struct Store {
    root: PathBuf,
}

fn member<'a>(value: &'a mut Value, key: &str) -> &'a mut Map<String, Value> {
    if !value[key].is_object() {
        value[key] = json!({});
    }
    value[key].as_object_mut().expect("just made an object")
}

impl Store {
    pub fn open(root: impl Into<PathBuf>) -> Result<Self> {
        let root = root.into();
        fs::create_dir_all(&root).map_err(|error| io(&root, error))?;
        Ok(Store { root })
    }

    /// The saved state. A state which cannot be read, or is of a newer version, is refused and
    /// left as it is.
    pub fn state(&self) -> Result<Value> {
        let path = self.root.join("state.json");
        let content = match read(&path) {
            Ok(content) => content,
            Err(Error::Missing(_)) => return Ok(json!({"version": VERSION, "projects": {}})),
            Err(error) => return Err(error),
        };
        serde_json::from_slice::<Value>(&content)
            .ok()
            .filter(|state| state["version"] == VERSION)
            .ok_or_else(|| Error::Broken(path.display().to_string()))
    }

    fn save_state(&self, state: &Value) -> Result<()> {
        let path = self.root.join("state.json");
        if let Ok(previous) = read(&path) {
            write_atomic(&self.root.join("state.json.bak"), &previous)?;
        }
        let text = format!("{state:#}\n");
        write_atomic(&path, text.as_bytes())
    }

    /// Where the files of a project are kept, whether or not there are any yet.
    pub(crate) fn project_folder(&self, project: &str) -> Result<PathBuf> {
        inside(&inside(&self.root, "projects")?, project)
    }

    fn file(&self, area: &str, project: &str, path: &str) -> Result<PathBuf> {
        let own = Workspace::script(&inside(&self.root, area)?, project, path)?;
        if area != "projects" {
            return Ok(own);
        }
        let links = self.linked(project)?;
        let through = links.iter().find_map(|(link, target)| {
            let rest = path.strip_prefix(link.as_str())?;
            match rest.strip_prefix('/') {
                Some(rest) => Some(inside(target, rest)),
                None => rest.is_empty().then(|| Ok(target.clone())),
            }
        });
        through.unwrap_or(Ok(own))
    }

    /// Where a file or folder of a project lies on disk, also behind a link.
    pub fn path(&self, project: &str, path: &str) -> Result<PathBuf> {
        self.file("projects", project, path)
    }

    /// The files and folders from elsewhere which a project shows, by their path in it.
    pub fn linked(&self, project: &str) -> Result<BTreeMap<String, PathBuf>> {
        let state = self.state()?;
        let links = state["projects"][project]["linked"].as_object();
        Ok(links
            .into_iter()
            .flatten()
            .filter_map(|(path, target)| Some((path.clone(), PathBuf::from(target.as_str()?))))
            .collect())
    }

    /// Shows the file or folder `target` as `path` of a project, without copying it.
    pub fn link_resource(&self, project: &str, path: &str, target: &Path) -> Result<()> {
        let target = fs::canonicalize(target).map_err(|error| io(target, error))?;
        let text = target
            .to_str()
            .ok_or_else(|| Error::Unsafe(path.to_owned()))?;
        let under = |link: &String| {
            let rest = path.strip_prefix(link.as_str());
            rest.is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
        };
        if self.linked(project)?.keys().any(under) || self.path(project, path)?.exists() {
            return Err(Error::Exists(path.to_owned()));
        }
        self.edit_projects(|projects| {
            member(&mut projects[project], "linked").insert(path.to_owned(), text.into());
        })
    }

    /// The link which `path` lies inside of, the link itself not counted.
    fn link_above(&self, project: &str, path: &str) -> Result<Option<String>> {
        let links = self.linked(project)?;
        Ok(links.into_keys().find(|link| {
            let rest = path.strip_prefix(link.as_str());
            rest.is_some_and(|rest| rest.starts_with('/'))
        }))
    }

    /// Copies what [`legacy::read`] finds. Running it again adds what is new and never replaces
    /// anything changed here. The old workspace is only read.
    pub fn import(&self, workspace: &Path) -> Result<Imported> {
        let inside_old = |path: &Path| {
            let old = fs::canonicalize(workspace).map_err(|error| io(workspace, error))?;
            let new = fs::canonicalize(path).map_err(|error| io(path, error))?;
            Ok::<_, Error>(new.starts_with(old))
        };
        if inside_old(&self.root)? {
            return Err(Error::Unsafe(self.root.display().to_string()));
        }
        let source = legacy::read(workspace)?;
        let mut state = self.state()?;
        let first = state.get("tabs").is_none();
        let mut result = Imported {
            problems: source.problems,
            ..Imported::default()
        };
        for (name, project) in &source.projects {
            let entry = &mut member(&mut state, "projects")
                .entry(name.clone())
                .or_insert_with(|| json!({}));
            for (key, from) in [
                ("folders", &project.folders),
                ("links", &project.links),
                ("connection-types", &project.types),
                ("network-profiles", &project.network_profiles),
                ("virtual-models", &project.virtual_models),
            ] {
                let into = member(entry, key);
                for (id, value) in from {
                    into.entry(id.clone()).or_insert_with(|| value.clone());
                }
            }
            let profiles = member(entry, "profiles");
            for (id, profile) in &project.profiles {
                if !profiles.contains_key(id) {
                    profiles.insert(id.clone(), profile.clone());
                    result.profiles += 1;
                }
            }
            let files = member(entry, "imported");
            for path in &project.scripts {
                let original = Workspace::script(workspace, name, path)?;
                let content = read(&original)?;
                let copy = self.file("projects", name, path)?;
                let now = read(&copy).ok().map(|c| Stamp::of(&c));
                let before = files.get(path).and_then(Value::as_u64).map(Stamp);
                let new = Stamp::of(&content);
                match now {
                    Some(now) if now == new => {}
                    // Untouched here since the last import, so the newer original wins.
                    Some(now) if Some(now) == before => {
                        self.keep_previous(name, path)?;
                        write_atomic(&copy, &content)?;
                        result.scripts += 1;
                    }
                    None if before.is_none() => {
                        write_atomic(&copy, &content)?;
                        result.scripts += 1;
                    }
                    _ => {
                        if before != Some(new) {
                            result.kept.push(format!("{name}/{path}"));
                        }
                        continue;
                    }
                }
                files.insert(path.clone(), new.0.into());
            }
        }
        if first && !source.tabs.is_empty() {
            state["tabs"] = tabs_value(&source.tabs);
        }
        self.save_state(&state)?;
        Ok(result)
    }

    /// Changes the `projects` of the saved state, for what [`Store::import`] does not copy.
    pub fn edit_projects(&self, edit: impl FnOnce(&mut Value)) -> Result<()> {
        let mut state = self.state()?;
        edit(&mut state["projects"]);
        self.save_state(&state)
    }

    /// Creates an empty project. Its name is a folder name.
    pub fn create_project(&self, name: &str) -> Result<()> {
        if name.is_empty() || name.starts_with('.') || name.contains(['/', '\\']) {
            return Err(Error::Unsafe(name.to_owned()));
        }
        let path = inside(&inside(&self.root, "projects")?, name)?;
        if path.exists() || !self.state()?["projects"][name].is_null() {
            return Err(Error::Exists(name.to_owned()));
        }
        fs::create_dir_all(&path).map_err(|error| io(&path, error))?;
        self.edit_projects(|projects| projects[name] = json!({}))
    }

    /// The project new scripts and connections go to, when one was chosen.
    pub fn active_project(&self) -> Option<String> {
        self.state().ok()?["active-project"]
            .as_str()
            .map(str::to_owned)
    }

    pub fn set_active_project(&self, name: &str) -> Result<()> {
        let mut state = self.state()?;
        state["active-project"] = name.into();
        self.save_state(&state)
    }

    /// Creates an empty folder inside a project.
    pub fn create_folder(&self, project: &str, path: &str) -> Result<()> {
        let folder = self.file("projects", project, path)?;
        if folder.exists() {
            return Err(Error::Exists(path.to_owned()));
        }
        fs::create_dir_all(&folder).map_err(|error| io(&folder, error))
    }

    /// Binds a script to a connection of its project, or unbinds it with `None`.
    pub fn link(&self, project: &str, path: &str, connection: Option<&str>) -> Result<()> {
        self.edit_projects(|projects| {
            let links = member(&mut projects[project], "links");
            match connection {
                Some(id) => {
                    links.entry(path).or_insert_with(|| json!({}))["default-datasource"] = id.into()
                }
                None => {
                    links.remove(path);
                }
            }
        })
    }

    pub fn tabs(&self) -> Result<Vec<Tab>> {
        let state = self.state()?;
        let tabs = state["tabs"].as_array().into_iter().flatten();
        Ok(tabs
            .filter_map(|tab| {
                Some(Tab {
                    project: tab["project"].as_str()?.to_owned(),
                    path: tab["path"].as_str()?.to_owned(),
                    caret: tab["caret"].as_u64()?.try_into().ok()?,
                    active: tab["active"].as_bool()?,
                })
            })
            .collect())
    }

    pub fn save_tabs(&self, tabs: &[Tab]) -> Result<()> {
        let mut state = self.state()?;
        state["tabs"] = tabs_value(tabs);
        self.save_state(&state)
    }

    pub fn read_script(&self, project: &str, path: &str) -> Result<(Vec<u8>, Stamp)> {
        let content = read(&self.file("projects", project, path)?)?;
        let stamp = Stamp::of(&content);
        Ok((content, stamp))
    }

    /// The stamp of the file as it is now, to notice a change or a removal made outside.
    pub fn stamp(&self, project: &str, path: &str) -> Result<Stamp> {
        Ok(self.read_script(project, path)?.1)
    }

    fn keep_previous(&self, project: &str, path: &str) -> Result<()> {
        let (content, _) = self.read_script(project, path)?;
        write_atomic(&self.file("backup", project, path)?, &content)
    }

    /// Saves a script. `expected` is the stamp it had when read, or `None` for a new one. When the
    /// file is not as expected nothing is written: the caller asks the user, and either passes the
    /// current stamp to overwrite or saves under another name.
    pub fn save_script(
        &self,
        project: &str,
        path: &str,
        content: &[u8],
        expected: Option<Stamp>,
    ) -> Result<Stamp> {
        let file = self.file("projects", project, path)?;
        let current = match read(&file) {
            Ok(content) => Some(Stamp::of(&content)),
            Err(Error::Missing(_)) => None,
            Err(error) => return Err(error),
        };
        if current != expected {
            return Err(match (current, expected) {
                (Some(_), None) => Error::Exists(path.to_owned()),
                (None, _) => Error::Missing(path.to_owned()),
                _ => Error::Conflict(path.to_owned()),
            });
        }
        if current.is_some() {
            self.keep_previous(project, path)?;
        }
        write_atomic(&file, content)?;
        Ok(Stamp::of(content))
    }

    /// Renames or moves a script or a folder within a project. The connection links and tabs
    /// follow it.
    pub fn rename(&self, project: &str, from: &str, to: &str) -> Result<()> {
        let is_link = self.linked(project)?.contains_key(from);
        // What lies behind a link stays behind it
        let above = match is_link {
            true => None,
            false => self.link_above(project, from)?,
        };
        if self.link_above(project, to)? != above {
            return Err(Error::Unsafe(to.to_owned()));
        }
        let source = self.file("projects", project, from)?;
        let target = self.file("projects", project, to)?;
        if !is_link && !source.exists() {
            return Err(Error::Missing(from.to_owned()));
        }
        if target.exists() {
            return Err(Error::Exists(to.to_owned()));
        }
        let mut state = self.state()?;
        if !is_link {
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent).map_err(|error| io(parent, error))?;
            }
            fs::rename(&source, &target).map_err(|error| io(&source, error))?;
        }
        let moved = |path: &str| {
            let rest = path.strip_prefix(from)?;
            (rest.is_empty() || rest.starts_with('/')).then(|| format!("{to}{rest}"))
        };
        for key in ["links", "imported", "linked"] {
            let map = member(&mut state["projects"][project], key);
            let old: Vec<String> = map.keys().filter(|p| moved(p).is_some()).cloned().collect();
            for path in old {
                if let (Some(value), Some(new)) = (map.remove(&path), moved(&path)) {
                    // The old name of an imported file stays known, or the next import would
                    // bring it back.
                    if key == "imported" {
                        map.insert(path, value.clone());
                    }
                    map.insert(new, value);
                }
            }
        }
        for tab in state["tabs"].as_array_mut().into_iter().flatten() {
            if tab["project"] == project
                && let Some(new) = tab["path"].as_str().and_then(moved)
            {
                tab["path"] = new.into();
            }
        }
        self.save_state(&state)
    }

    /// Moves a script or a folder into `trash/`.
    pub fn delete(&self, project: &str, path: &str, confirmed: bool) -> Result<()> {
        if !confirmed {
            return Err(Error::Unconfirmed(path.to_owned()));
        }
        // Deleting a link removes only the link; nothing behind a link is deleted from here
        if self.linked(project)?.contains_key(path) {
            return self.edit_projects(|projects| {
                member(&mut projects[project], "linked").remove(path);
            });
        }
        if self.link_above(project, path)?.is_some() {
            return Err(Error::Unsafe(path.to_owned()));
        }
        let source = self.file("projects", project, path)?;
        let trash = self.file("trash", project, path)?;
        // An earlier deleted file of the same name keeps its place.
        let target = (0..)
            .map(|n| match n {
                0 => trash.clone(),
                n => PathBuf::from(format!("{}.{n}", trash.display())),
            })
            .find(|candidate| !candidate.exists())
            .expect("some number is free");
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).map_err(|error| io(parent, error))?;
        }
        fs::rename(&source, &target).map_err(|error| io(&source, error))
    }

    fn buffer(&self, id: &str) -> Result<PathBuf> {
        if id.contains(['/', '\\']) {
            return Err(Error::Unsafe(id.to_owned()));
        }
        inside(&self.root, &format!("recovery/{id}.json"))
    }

    /// Keeps the text of an editor which has unsaved changes.
    pub fn autosave(&self, buffer: &Buffer) -> Result<()> {
        let value = json!({
            "project": buffer.project,
            "path": buffer.path,
            "text": buffer.text,
            "base": buffer.base.map(|stamp| stamp.0),
        });
        write_atomic(&self.buffer(&buffer.id)?, value.to_string().as_bytes())
    }

    /// Forgets a buffer once it is saved or the user gave it up.
    pub fn discard(&self, id: &str) -> Result<()> {
        let path = self.buffer(id)?;
        match fs::remove_file(&path) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(io(&path, error)),
            _ => Ok(()),
        }
    }

    /// The buffers left by the last run, and the files which could not be read as buffers.
    pub fn recovered(&self) -> Result<(Vec<Buffer>, Vec<PathBuf>)> {
        let directory = self.root.join("recovery");
        let entries = match fs::read_dir(&directory) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok((Vec::new(), Vec::new()));
            }
            Err(error) => return Err(io(&directory, error)),
        };
        let (mut buffers, mut broken) = (Vec::new(), Vec::new());
        for entry in entries.filter_map(|entry| entry.ok()) {
            let path = entry.path();
            if path.extension().is_none_or(|e| e != "json") {
                continue;
            }
            match read_buffer(&path) {
                Some(buffer) => buffers.push(buffer),
                None => broken.push(path),
            }
        }
        buffers.sort_by(|a, b| a.id.cmp(&b.id));
        broken.sort();
        Ok((buffers, broken))
    }
}

fn read_buffer(path: &Path) -> Option<Buffer> {
    let value: Value = serde_json::from_slice(&fs::read(path).ok()?).ok()?;
    Some(Buffer {
        id: path.file_stem()?.to_str()?.to_owned(),
        project: value["project"].as_str()?.to_owned(),
        path: value["path"].as_str()?.to_owned(),
        text: value["text"].as_str()?.to_owned(),
        base: value["base"].as_u64().map(Stamp),
    })
}

fn tabs_value(tabs: &[Tab]) -> Value {
    tabs.iter()
        .map(|tab| {
            json!({
                "project": tab.project,
                "path": tab.path,
                "caret": tab.caret,
                "active": tab.active,
            })
        })
        .collect()
}
