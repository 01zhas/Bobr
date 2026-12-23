/*
 * DBeaver - Universal Database Manager
 * Copyright (C) 2010-2026 DBeaver Corp and others
 *
 * Licensed under the Apache License, Version 2.0 (the "License");
 * you may not use this file except in compliance with the License.
 * You may obtain a copy of the License at
 *
 *     http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing, software
 * distributed under the License is distributed on an "AS IS" BASIS,
 * WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
 * See the License for the specific language governing permissions and
 * limitations under the License.
 */

//! What a diagram keeps between openings and what the user adds to the catalog: places, notes,
//! relations of the diagram, the look and, for a diagram of the user's own, its tables. Every
//! change can be taken back.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::model::{Diagram, safe};

/// Which columns a card shows.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Attributes {
    #[default]
    All,
    /// The primary key and the columns of foreign keys.
    Keys,
    Primary,
    None,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Notation {
    /// The cardinality written at each end.
    #[default]
    Numbers,
    CrowsFoot,
    Idef1x,
}

/// How the diagram looks.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Style {
    pub attributes: Attributes,
    pub types: bool,
    pub required: bool,
    pub comments: bool,
    /// Columns in the order of their names.
    pub sorted: bool,
    /// The schema in front of every table name.
    pub schema_names: bool,
    pub views: bool,
    pub partitions: bool,
    pub notation: Notation,
    /// Lines go straight from card to card instead of in right angles.
    pub straight: bool,
    /// Lines take the colour of their `ON DELETE` rule.
    pub colour_deletes: bool,
    /// Card titles take a colour of their schema.
    pub colour_schemas: bool,
    pub grid: bool,
    pub snap: bool,
    /// The small picture of the whole diagram in the corner.
    pub overview: bool,
    /// The pages of printing: Letter instead of A4, on its side, the margin in millimetres,
    /// and the diagram at its size over several pages instead of shrunk onto one.
    pub letter: bool,
    pub landscape: bool,
    pub margin: u8,
    pub split: bool,
}

impl Default for Style {
    fn default() -> Self {
        Self {
            attributes: Attributes::All,
            types: true,
            required: false,
            comments: false,
            sorted: false,
            schema_names: false,
            views: true,
            partitions: false,
            notation: Notation::Numbers,
            straight: false,
            colour_deletes: false,
            colour_schemas: true,
            grid: false,
            snap: false,
            overview: false,
            letter: false,
            landscape: false,
            margin: 10,
            split: false,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Note {
    pub text: String,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    /// `#rrggbb`.
    pub color: Option<String>,
    /// Drawn behind the cards.
    pub back: bool,
}

/// A relation which only the diagram knows.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Logical {
    pub name: String,
    pub from: String,
    pub from_columns: Vec<String>,
    pub to: String,
    pub to_columns: Vec<String>,
}

/// The look of one card, apart from its colour.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Look {
    /// No background of its own.
    pub transparent: bool,
    /// Width of the border in points; `0` is the usual one.
    pub border: u8,
    /// Size of the card and its text in percent; `0` is the usual one.
    pub size: u16,
    /// `#rrggbb` of its text.
    pub text: Option<String>,
    /// A font family of the system; the usual one without it.
    pub font: Option<String>,
}

impl Look {
    pub fn scale(&self) -> f32 {
        match self.size {
            0 => 1.,
            size => f32::from(size.clamp(60, 250)) / 100.,
        }
    }
}

/// What is kept of a diagram, by table name: a renamed table is a new one, and the old name is
/// shown as missing rather than given to another table.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Saved {
    pub positions: BTreeMap<String, (f32, f32)>,
    pub hidden: BTreeSet<String>,
    pub colors: BTreeMap<String, String>,
    pub looks: BTreeMap<String, Look>,
    /// Tables whose columns are chosen apart from the others.
    pub visibility: BTreeMap<String, Attributes>,
    pub notes: Vec<Note>,
    pub relations: Vec<Logical>,
    /// Logical keys: the columns which identify a row of a table without a primary key.
    pub keys: BTreeMap<String, Vec<String>>,
    /// Corners the user put into lines, by `Relation::id`.
    pub bends: BTreeMap<String, Vec<(f32, f32)>>,
    pub style: Style,
    /// The name of a diagram of the user's own.
    pub name: Option<String>,
    /// Its tables, as `(schema, table)`.
    pub members: Vec<(String, String)>,
    /// Its tables of other connections and databases.
    pub others: Vec<Member>,
}

/// A table of another connection or database than the diagram's own.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Member {
    /// The id of the connection.
    pub connection: String,
    pub database: Option<String>,
    pub schema: String,
    pub table: String,
}

impl Member {
    /// What stands in front of the names of the tables of a connection and database.
    pub fn prefix(connection: &str, database: Option<&str>) -> String {
        format!("{connection}/{}/", database.unwrap_or_default())
    }

    /// How the diagram calls the table.
    pub fn name(&self) -> String {
        let prefix = Self::prefix(&self.connection, self.database.as_deref());
        format!("{prefix}{}.{}", self.schema, self.table)
    }
}

impl Saved {
    /// Takes over the places of the shown tables.
    pub fn place(&mut self, diagram: &Diagram) {
        for table in &diagram.tables {
            self.positions
                .insert(table.name.clone(), (table.x, table.y));
            if table.hidden {
                self.hidden.insert(table.name.clone());
            } else {
                self.hidden.remove(&table.name);
            }
        }
    }

    /// Forgets a table of the user's own diagram, with what hung on it.
    pub fn remove(&mut self, name: &str) {
        self.members.retain(|(s, t)| format!("{s}.{t}") != name);
        self.others.retain(|member| member.name() != name);
        self.positions.remove(name);
        self.hidden.remove(name);
        self.colors.remove(name);
        self.looks.remove(name);
        self.visibility.remove(name);
        self.keys.remove(name);
        self.relations.retain(|r| r.from != name && r.to != name);
        self.bends
            .retain(|id, _| !id.starts_with(&format!("{name}/")));
    }

    /// Adds a relation under a name no other relation of the diagram has.
    pub fn relate(&mut self, mut relation: Logical) {
        if relation.name.is_empty() {
            relation.name = (1..)
                .map(|i| format!("logical_{i}"))
                .find(|name| !self.relations.iter().any(|r| r.name == *name))
                .unwrap_or_default();
        }
        self.relations.push(relation);
    }

    pub fn load(file: &Path) -> Result<Self, String> {
        match std::fs::read(file) {
            Ok(text) => serde_json::from_slice(&text).map_err(|error| error.to_string()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error.to_string()),
        }
    }

    pub fn store(&self, file: &Path) -> Result<(), String> {
        let text = serde_json::to_vec_pretty(self).map_err(|error| error.to_string())?;
        if let Some(folder) = file.parent() {
            std::fs::create_dir_all(folder).map_err(|error| error.to_string())?;
        }
        bobr_workspace::write_atomic(file, &text).map_err(|error| error.to_string())
    }
}

/// The states which can be gone back and forth to.
#[derive(Debug, Default)]
pub struct History {
    undo: Vec<Saved>,
    redo: Vec<Saved>,
}

/// How many changes can be taken back.
const DEPTH: usize = 100;

impl History {
    /// Remembers the state before a change.
    pub fn push(&mut self, before: Saved) {
        if self.undo.len() == DEPTH {
            self.undo.remove(0);
        }
        self.undo.push(before);
        self.redo.clear();
    }

    /// The state before the last change; `now` can be returned to with [`History::redo`].
    pub fn undo(&mut self, now: &Saved) -> Option<Saved> {
        let before = self.undo.pop()?;
        self.redo.push(now.clone());
        Some(before)
    }

    pub fn redo(&mut self, now: &Saved) -> Option<Saved> {
        let after = self.redo.pop()?;
        self.undo.push(now.clone());
        Some(after)
    }

    pub fn clear(&mut self) {
        self.undo.clear();
        self.redo.clear();
    }
}

/// Where the look which new diagrams start with is kept, for a diagram kept in `file`.
pub fn defaults(file: &Path) -> Option<PathBuf> {
    let root = file
        .ancestors()
        .find(|p| p.file_name().is_some_and(|n| n == "diagrams"))?;
    Some(root.join("style.json"))
}

/// Where the diagrams of the user's own of a connection are kept.
pub fn folder(data: &Path, connection: &str) -> PathBuf {
    data.join("diagrams").join(safe(connection)).join("own")
}

pub fn own_file(data: &Path, connection: &str, name: &str) -> PathBuf {
    folder(data, connection).join(format!("{}.json", safe(name)))
}

/// The diagrams of the user's own in a folder, by name. A file which cannot be read is left
/// where it is and not listed.
pub fn own(folder: &Path) -> Vec<(String, PathBuf)> {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return Vec::new();
    };
    let mut found: Vec<(String, PathBuf)> = entries
        .filter_map(|entry| entry.ok())
        .filter_map(|entry| {
            let saved = Saved::load(&entry.path()).ok()?;
            Some((saved.name?, entry.path()))
        })
        .collect();
    found.sort();
    found
}
