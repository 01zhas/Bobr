//! What the client keeps on disk: the workspace of [`bobr_workspace::Store`], the layout of the
//! window and the settings. A layout or settings file which cannot be read is replaced by the
//! default one; neither touches the workspace with its profiles, scripts and unsaved buffers.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use bobr_workspace::{Store, write_atomic};
use serde_json::Value;

use crate::settings::model::{Scope, Values};

/// Changed when the panels change so much that an old layout cannot be restored.
pub const LAYOUT_VERSION: usize = 2;

/// The project of a new script when the workspace has none.
pub const DEFAULT_PROJECT: &str = "General";

pub struct Data {
    root: PathBuf,
    pub store: Store,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Appearance {
    #[default]
    System,
    Light,
    Dark,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub appearance: Appearance,
    /// `None` follows the system language.
    pub locale: Option<String>,
    pub scale: f32,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            // The chosen look of Bobr, docs/bobr/ui-style.md
            appearance: Appearance::Dark,
            locale: None,
            scale: 1.0,
        }
    }
}

impl Data {
    pub fn open(root: impl Into<PathBuf>) -> Result<Self, bobr_workspace::Error> {
        let root = root.into();
        let store = Store::open(root.join("workspace"))?;
        Ok(Self { root, store })
    }

    /// `$XDG_DATA_HOME/bobr`, or `~/.local/share/bobr`; on macOS
    /// `~/Library/Application Support/bobr`.
    pub fn default_root() -> Option<PathBuf> {
        let absolute = |name: &str| {
            std::env::var_os(name)
                .map(PathBuf::from)
                .filter(|path| path.is_absolute())
        };
        let user = if cfg!(target_os = "macos") {
            "Library/Application Support"
        } else {
            ".local/share"
        };
        absolute("XDG_DATA_HOME")
            .or_else(|| absolute("HOME").map(|home| home.join(user)))
            .map(|data| data.join("bobr"))
    }

    pub(crate) fn read_json(&self, name: &str) -> Option<Value> {
        serde_json::from_slice(&fs::read(self.root.join(name)).ok()?).ok()
    }

    pub(crate) fn write_json(
        &self,
        name: &str,
        value: &Value,
    ) -> Result<(), bobr_workspace::Error> {
        write_atomic(&self.root.join(name), format!("{value:#}\n").as_bytes())
    }

    /// The content of `settings.json`.
    pub fn values(&self) -> Values {
        Values::from_value(self.read_json("settings.json").unwrap_or_default())
    }

    pub fn save_values(&self, values: Values) -> Result<(), bobr_workspace::Error> {
        self.write_json("settings.json", &values.into_value())
    }

    /// The global settings of the look.
    pub fn settings(&self) -> Settings {
        let values = self.values();
        let text = |key: &str| values.effective(&Scope::Global, key);
        Settings {
            appearance: match text("appearance").as_str() {
                Some("light") => Appearance::Light,
                Some("system") => Appearance::System,
                _ => Appearance::Dark,
            },
            locale: text("locale")
                .as_str()
                .filter(|locale| *locale != "system")
                .map(str::to_owned),
            scale: text("scale")
                .as_str()
                .and_then(|scale| scale.parse().ok())
                .unwrap_or(1.0),
        }
    }

    /// Writes the look; the other settings stay.
    pub fn save_settings(&self, settings: &Settings) -> Result<(), bobr_workspace::Error> {
        let appearance = match settings.appearance {
            Appearance::System => "system",
            Appearance::Light => "light",
            Appearance::Dark => "dark",
        };
        let mut values = self.values();
        let locale = settings.locale.as_deref().unwrap_or("system");
        values.set(&Scope::Global, "appearance", Some(appearance.into()));
        values.set(&Scope::Global, "locale", Some(locale.into()));
        values.set(
            &Scope::Global,
            "scale",
            Some(settings.scale.to_string().into()),
        );
        self.save_values(values)
    }

    /// The saved `{"dock": …, "window": [x, y, width, height]}`, if it can be read.
    pub fn layout(&self) -> Option<Value> {
        self.read_json("layout.json")
    }

    pub fn save_layout(&self, layout: &Value) -> Result<(), bobr_workspace::Error> {
        self.write_json("layout.json", layout)
    }

    /// Projects of the imported state and of the script files.
    pub fn projects(&self) -> Vec<String> {
        let mut names: BTreeSet<String> = self
            .state()
            .get("projects")
            .and_then(Value::as_object)
            .into_iter()
            .flat_map(|projects| projects.keys().cloned())
            .collect();
        for entry in fs::read_dir(self.root.join("workspace/projects"))
            .into_iter()
            .flatten()
            .flatten()
        {
            if entry.path().is_dir()
                && let Ok(name) = entry.file_name().into_string()
            {
                names.insert(name);
            }
        }
        names.into_iter().collect()
    }

    /// Paths of the script files of a project, in name order. Links are not followed.
    pub fn scripts(&self, project: &str) -> Vec<String> {
        self.walk(project).0
    }

    /// Paths of the folders of a project, the empty ones too, in name order.
    pub fn script_folders(&self, project: &str) -> Vec<String> {
        self.walk(project).1
    }

    /// The chosen project when it still exists, else the first one.
    pub fn default_project(&self) -> Option<String> {
        let projects = self.projects();
        self.store
            .active_project()
            .filter(|active| projects.contains(active))
            .or_else(|| projects.into_iter().next())
    }

    fn walk(&self, project: &str) -> (Vec<String>, Vec<String>) {
        fn walk(directory: &Path, prefix: &str, found: &mut (Vec<String>, Vec<String>)) {
            for entry in fs::read_dir(directory).into_iter().flatten().flatten() {
                let Ok(name) = entry.file_name().into_string() else {
                    continue;
                };
                // Temporary files of an interrupted save start with a dot
                if name.starts_with('.') {
                    continue;
                }
                let path = format!("{prefix}{name}");
                match entry.file_type() {
                    Ok(kind) if kind.is_dir() => {
                        walk(&entry.path(), &format!("{path}/"), found);
                        found.1.push(path);
                    }
                    Ok(kind) if kind.is_file() => found.0.push(path),
                    _ => {}
                }
            }
        }
        let mut found = (Vec::new(), Vec::new());
        walk(
            &self.root.join("workspace/projects").join(project),
            "",
            &mut found,
        );
        for (path, target) in self.store.linked(project).unwrap_or_default() {
            if target.is_dir() {
                walk(&target, &format!("{path}/"), &mut found);
                found.1.push(path);
            } else {
                // A file which is gone stays listed, and says so when it is opened
                found.0.push(path);
            }
        }
        found.0.sort();
        found.1.sort();
        found
    }

    /// The imported workspace with the connections which the wizard saved, in the same shape.
    pub(crate) fn state(&self) -> Value {
        let mut state = self.store.state().unwrap_or_default();
        crate::connection::model::merge(&self.root, &mut state);
        state
    }

    /// The folder of everything the client keeps.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The connection profiles of all projects.
    pub fn profiles(&self) -> Vec<crate::connection::Profile> {
        crate::connection::profiles(&self.state())
    }

    /// Names of the connections of a project, in name order.
    pub fn connections(&self, project: &str) -> Vec<String> {
        let state = self.state();
        let mut names: Vec<String> = state["projects"][project]["profiles"]
            .as_object()
            .into_iter()
            .flat_map(|profiles| profiles.values())
            .filter_map(|profile| profile["name"].as_str().map(str::to_owned))
            .collect();
        names.sort();
        names
    }

    /// The name of the connection a script is linked to.
    pub fn connection_of(&self, project: &str, path: &str) -> Option<String> {
        let state = self.state();
        let project = &state["projects"][project];
        let id = project["links"][path]["default-datasource"].as_str()?;
        project["profiles"][id]["name"].as_str().map(str::to_owned)
    }

    /// `Scripts/Script.sql`, or with the first free number.
    pub fn new_script_path(&self, project: &str) -> String {
        let taken = self.scripts(project);
        (0..)
            .map(|n| match n {
                0 => "Scripts/Script.sql".to_owned(),
                n => format!("Scripts/Script-{n}.sql"),
            })
            .find(|path| !taken.contains(path))
            .expect("some number is free")
    }

    /// A name for a recovery buffer, unique among all runs.
    pub fn buffer_id() -> String {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let time = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |time| time.as_nanos());
        format!("{time:x}-{}", NEXT.fetch_add(1, Ordering::Relaxed))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temporary(name: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!("bobr-ui-{name}-{}", Data::buffer_id()));
        fs::create_dir_all(&path).unwrap();
        path
    }

    #[test]
    fn broken_files_give_defaults_and_keep_the_workspace() {
        let root = temporary("broken");
        let data = Data::open(&root).unwrap();
        data.store
            .save_script("General", "Scripts/a.sql", b"select 1", None)
            .unwrap();
        fs::write(root.join("layout.json"), "{ not json").unwrap();
        fs::write(root.join("settings.json"), "[1]").unwrap();
        assert_eq!(data.layout(), None);
        assert_eq!(data.settings(), Settings::default());
        assert_eq!(data.projects(), ["General"]);
        assert_eq!(data.scripts("General"), ["Scripts/a.sql"]);
        assert_eq!(data.new_script_path("General"), "Scripts/Script.sql");

        let settings = Settings {
            appearance: Appearance::Dark,
            locale: Some("ru".into()),
            scale: 1.5,
        };
        data.save_settings(&settings).unwrap();
        assert_eq!(data.settings(), settings);
        fs::remove_dir_all(root).unwrap();
    }
}
