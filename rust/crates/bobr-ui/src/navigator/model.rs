//! What the trees of the navigator show, without any UI: stable node keys, the answers of the
//! databases, and the flat list of rows of one view.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use bobr_catalog::search::Index;
use bobr_catalog::{Answer, ConnectionId, Key, Object, ObjectKind, Request, Segment};
use bobr_providers::{generic, pg};
use bobr_workspace::filters::{self, Filters};
use bobr_workspace::folders;
use serde_json::{Value, json};

use super::filtering;
use crate::layout::data::Data;
use crate::settings::model::{self as settings, Scope};

/// The top folders of a project in the Files view, as in CE.
pub const FILE_FOLDERS: [&str; 4] = ["Bookmarks", "Dashboards", "Diagrams", "Scripts"];

/// The rows the text filter is about, `DatabaseNavigatorTreeFilterObjectType` of CE.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Filtered {
    #[default]
    All,
    Connections,
    /// Databases and schemas.
    Containers,
    /// What lies inside a schema.
    Objects,
}

impl Filtered {
    fn covers(self, node: &Node) -> bool {
        let container = |path: &[Segment]| {
            path.last()
                .is_some_and(|s| matches!(s.kind, ObjectKind::Database | ObjectKind::Schema))
        };
        match self {
            Filtered::All => true,
            Filtered::Connections => matches!(node, Node::Connection { .. }),
            Filtered::Containers => matches!(node, Node::Object { path, .. } if container(path)),
            Filtered::Objects => matches!(node, Node::Object { path, .. } if !container(path)),
        }
    }
}

/// The preferences of the navigator, `NavigatorPreferences` of CE.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Options {
    pub host: bool,
    pub description: bool,
    pub child_count: bool,
    pub folders_first: bool,
    pub alphabetically: bool,
    pub ignore_case: bool,
    pub color_all: bool,
    pub tooltips: bool,
    pub expand_on_connect: bool,
    pub restore_filter: bool,
    pub object_double_click: DoubleClick,
    pub connection_double_click: DoubleClick,
    pub statistics: bool,
    pub node_actions: bool,
    pub placeholders: bool,
    pub localize_folders: bool,
    pub object_tips: bool,
    pub file_tooltips: bool,
    pub table_grid: bool,
    pub sync_editor: bool,
    pub refresh_editors: bool,
    pub sql_preview: bool,
    pub fetch_size: usize,
    pub restore_depth: usize,
}

/// What a double click on a row does.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DoubleClick {
    #[default]
    Properties,
    Expand,
    Connect,
    /// A new SQL editor of the connection.
    Editor,
}

impl Options {
    pub fn read(data: &Data) -> Self {
        let values = data.values();
        let text = |key: &str| values.effective(&Scope::Global, key);
        let on = |key: &str| text(key).as_bool() == Some(true);
        let number = |key: &str| {
            let value = text(key).as_u64().unwrap_or_default();
            usize::try_from(value).unwrap_or(usize::MAX)
        };
        let click = |key: &str| match text(key).as_str() {
            Some("expand") => DoubleClick::Expand,
            Some("connect") => DoubleClick::Connect,
            Some("editor") => DoubleClick::Editor,
            _ => DoubleClick::Properties,
        };
        Self {
            host: on(settings::NAVIGATOR_HOST),
            description: on(settings::NAVIGATOR_DESCRIPTION),
            child_count: on(settings::NAVIGATOR_CHILD_COUNT),
            folders_first: on(settings::NAVIGATOR_FOLDERS_FIRST),
            alphabetically: on(settings::NAVIGATOR_ALPHABETICALLY),
            ignore_case: on(settings::NAVIGATOR_IGNORE_CASE),
            color_all: on(settings::NAVIGATOR_COLOR_ALL),
            tooltips: on(settings::NAVIGATOR_TOOLTIPS),
            expand_on_connect: on(settings::NAVIGATOR_EXPAND_ON_CONNECT),
            restore_filter: on(settings::NAVIGATOR_RESTORE_FILTER),
            object_double_click: click(settings::NAVIGATOR_OBJECT_DOUBLE_CLICK),
            connection_double_click: click(settings::NAVIGATOR_CONNECTION_DOUBLE_CLICK),
            statistics: on(settings::NAVIGATOR_STATISTICS),
            node_actions: on(settings::NAVIGATOR_NODE_ACTIONS),
            placeholders: on(settings::NAVIGATOR_PLACEHOLDERS),
            localize_folders: on(settings::NAVIGATOR_LOCALIZE_FOLDERS),
            object_tips: on(settings::NAVIGATOR_OBJECT_TIPS),
            file_tooltips: on(settings::NAVIGATOR_FILE_TOOLTIPS),
            table_grid: on(settings::NAVIGATOR_TABLE_GRID),
            sync_editor: on(settings::NAVIGATOR_SYNC_EDITOR),
            refresh_editors: on(settings::NAVIGATOR_REFRESH_EDITORS),
            sql_preview: on(settings::NAVIGATOR_SQL_PREVIEW),
            fetch_size: number(settings::NAVIGATOR_FETCH_SIZE),
            restore_depth: number(settings::NAVIGATOR_RESTORE_DEPTH),
        }
    }

    /// The name of a folder of objects.
    fn folder(self, key: &str) -> String {
        match self.localize_folders {
            true => crate::i18n::tr(key),
            false => rust_i18n::t!(key, locale = "en").into_owned(),
        }
    }

    /// The key by which names are ordered.
    fn order(self, name: &str) -> String {
        match self.ignore_case {
            true => name.to_lowercase(),
            false => name.to_owned(),
        }
    }
}

/// What a row is. It does not change when the tree is read again, so expansion, selection and
/// favorites are kept by it.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Node {
    Project(String),
    /// The folder of the connections of a project, in the Projects view.
    Connections(String),
    ConnectionFolder {
        project: String,
        folder: String,
    },
    Connection {
        project: String,
        id: String,
    },
    /// "Tables", "Columns" and the like under a connection or an object.
    Group {
        project: String,
        id: String,
        path: Vec<Segment>,
        kind: ObjectKind,
    },
    /// A database object; `path` ends with the object itself.
    Object {
        project: String,
        id: String,
        path: Vec<Segment>,
    },
    /// A folder of files, by its path inside the project.
    Dir {
        project: String,
        path: String,
    },
    File {
        project: String,
        path: String,
    },
}

impl Node {
    /// The connection the node belongs to.
    pub fn connection(&self) -> Option<(&str, &str)> {
        match self {
            Node::Connection { project, id }
            | Node::Group { project, id, .. }
            | Node::Object { project, id, .. } => Some((project, id)),
            _ => None,
        }
    }

    /// The node above, down from which a jump opens the tree.
    pub fn parent(&self) -> Option<Node> {
        match self {
            Node::Project(_) => None,
            Node::Connections(project) | Node::ConnectionFolder { project, .. } => {
                Some(Node::Project(project.clone()))
            }
            Node::Connection { project, .. } => Some(Node::Project(project.clone())),
            Node::Group {
                project, id, path, ..
            } => Some(object_or_connection(project, id, path)),
            Node::Object { project, id, path } => {
                let (last, above) = path.split_last()?;
                // Schemas are listed directly under the connection or a database, the rest in
                // groups
                Some(if in_database(above) && last.kind == ObjectKind::Schema {
                    object_or_connection(project, id, above)
                } else {
                    Node::Group {
                        project: project.clone(),
                        id: id.clone(),
                        path: above.to_vec(),
                        kind: last.kind,
                    }
                })
            }
            Node::Dir { project, path } | Node::File { project, path } => {
                Some(match path.rsplit_once('/') {
                    Some((folder, _)) => Node::Dir {
                        project: project.clone(),
                        path: folder.to_owned(),
                    },
                    None => Node::Project(project.clone()),
                })
            }
        }
    }

    /// For the favorites file.
    pub fn to_json(&self) -> Value {
        let segments = |path: &[Segment]| -> Value {
            path.iter()
                .map(|s| json!([format!("{:?}", s.kind), s.name]))
                .collect()
        };
        match self {
            Node::Connection { project, id } => json!(["connection", project, id]),
            Node::Object { project, id, path } => {
                json!(["object", project, id, segments(path)])
            }
            Node::Dir { project, path } => json!(["dir", project, path]),
            Node::File { project, path } => json!(["file", project, path]),
            Node::Project(project) => json!(["project", project]),
            Node::Connections(project) => json!(["connections", project]),
            Node::ConnectionFolder { project, folder } => json!(["folder", project, folder]),
            Node::Group {
                project,
                id,
                path,
                kind,
            } => json!(["group", project, id, segments(path), format!("{kind:?}")]),
        }
    }

    pub fn from_json(value: &Value) -> Option<Node> {
        let text = |at: usize| value[at].as_str().map(str::to_owned);
        let project = text(1)?;
        let kind = |name: &Value| {
            let kinds = pg::KINDS.iter().chain(&[ObjectKind::Database]);
            kinds
                .copied()
                .find(|kind| Some(format!("{kind:?}").as_str()) == name.as_str())
        };
        let path = |segments: &Value| {
            segments
                .as_array()?
                .iter()
                .map(|segment| Some(Segment::new(kind(&segment[0])?, segment[1].as_str()?)))
                .collect::<Option<Vec<_>>>()
        };
        Some(match value[0].as_str()? {
            "connection" => Node::Connection {
                project,
                id: text(2)?,
            },
            "object" => Node::Object {
                project,
                id: text(2)?,
                path: path(&value[3])?,
            },
            "group" => Node::Group {
                project,
                id: text(2)?,
                path: path(&value[3])?,
                kind: kind(&value[4])?,
            },
            "project" => Node::Project(project),
            "connections" => Node::Connections(project),
            "folder" => Node::ConnectionFolder {
                project,
                folder: text(2)?,
            },
            "dir" => Node::Dir {
                project,
                path: text(2)?,
            },
            "file" => Node::File {
                project,
                path: text(2)?,
            },
            _ => return None,
        })
    }
}

/// Whether the path names no schema: the connection itself or one of its databases.
fn in_database(path: &[Segment]) -> bool {
    path.iter()
        .all(|segment| segment.kind == ObjectKind::Database)
}

fn object_or_connection(project: &str, id: &str, path: &[Segment]) -> Node {
    let (project, id) = (project.to_owned(), id.to_owned());
    if path.is_empty() {
        Node::Connection { project, id }
    } else {
        Node::Object {
            project,
            id,
            path: path.to_vec(),
        }
    }
}

/// A connection profile as the workspace has it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Profile {
    pub project: String,
    pub id: String,
    pub name: String,
    pub provider: String,
    pub driver: String,
    pub folder: String,
    /// The `configuration` object of `data-sources.json`, without secrets.
    pub configuration: Value,
    /// Which objects the connection hides, by the Java class of the objects.
    pub filters: BTreeMap<String, Filters>,
    /// The navigator settings of DBeaver, `DataSourceNavigatorSettings`.
    pub show_system: bool,
    pub read_only: bool,
    /// Its "Simple" view: tables, views and their containers only, without folders.
    pub only_entities: bool,
    pub hide_folders: bool,
}

/// The projects, connections and files on disk at one moment.
#[derive(Default)]
pub struct Snapshot {
    pub projects: Vec<String>,
    pub profiles: Vec<Profile>,
    pub files: BTreeMap<String, Vec<String>>,
    /// The file folders of each project, the empty ones too.
    pub dirs: BTreeMap<String, Vec<String>>,
    pub options: Options,
    /// The connection folders of each project, the empty ones too.
    pub folders: BTreeMap<String, BTreeSet<String>>,
    links: BTreeMap<(String, String), String>,
}

impl Snapshot {
    pub fn read(data: &Data) -> Self {
        let state = data.state();
        let projects = data.projects();
        let mut this = Self {
            options: Options::read(data),
            ..Self::default()
        };
        for project in &projects {
            let stored = &state["projects"][project];
            for (id, profile) in stored["profiles"].as_object().into_iter().flatten() {
                let text = |key: &str| profile[key].as_str().unwrap_or_default().to_owned();
                let flag = |key: &str| {
                    profile[key].as_bool() == Some(true) || profile[key].as_str() == Some("true")
                };
                this.profiles.push(Profile {
                    project: project.clone(),
                    id: id.clone(),
                    name: text("name"),
                    provider: text("provider"),
                    driver: text("driver"),
                    folder: text("folder"),
                    configuration: profile["configuration"].clone(),
                    filters: filters::filters(profile),
                    read_only: profile["read-only"].as_bool() == Some(true),
                    show_system: flag("show-system-objects"),
                    only_entities: flag("navigator-show-only-entities"),
                    hide_folders: flag("navigator-hide-folders"),
                });
            }
            for (path, link) in stored["links"].as_object().into_iter().flatten() {
                if let Some(name) = link["default-datasource"]
                    .as_str()
                    .and_then(|id| stored["profiles"][id]["name"].as_str())
                {
                    this.links
                        .insert((project.clone(), path.clone()), name.to_owned());
                }
            }
            this.files.insert(project.clone(), data.scripts(project));
            this.dirs
                .insert(project.clone(), data.script_folders(project));
            this.folders.insert(project.clone(), folders::list(stored));
        }
        this.profiles.sort_by(|a, b| a.name.cmp(&b.name));
        this.projects = projects;
        this
    }

    pub fn profile(&self, project: &str, id: &str) -> Option<&Profile> {
        self.profiles
            .iter()
            .find(|p| p.project == project && p.id == id)
    }
}

/// The state of one list of the database.
#[derive(Clone, Debug)]
pub enum Listed {
    /// Asked; the ticket tells a late answer of an earlier request apart.
    Loading(u64),
    Ready {
        objects: Vec<Object>,
        partial: bool,
    },
    Failed(String),
}

/// Which list of which connection.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct List {
    pub project: String,
    pub id: String,
    pub path: Vec<Segment>,
    pub kind: ObjectKind,
}

/// What all the views share about the databases.
#[derive(Default)]
pub struct Catalogs {
    /// The generation of the open connection of a profile, by its project and id.
    open: HashMap<(String, String), u64>,
    lists: HashMap<List, Listed>,
    /// The connections by the number they have in the search index.
    numbers: Vec<(String, String)>,
    pub index: Index,
    tickets: u64,
}

impl Catalogs {
    pub fn number(&mut self, project: &str, id: &str) -> ConnectionId {
        let key = (project.to_owned(), id.to_owned());
        let at = self
            .numbers
            .iter()
            .position(|n| *n == key)
            .unwrap_or_else(|| {
                self.numbers.push(key);
                self.numbers.len() - 1
            });
        ConnectionId(at as u64)
    }

    /// The node a hit of the search leads to.
    pub fn node_of(&self, connection: ConnectionId, path: &[Segment]) -> Option<Node> {
        let (project, id) = self.numbers.get(usize::try_from(connection.0).ok()?)?;
        Some(object_or_connection(project, id, path))
    }

    pub fn connected(&self, project: &str, id: &str) -> bool {
        self.open.contains_key(&(project.to_owned(), id.to_owned()))
    }

    /// Takes over the open connections of the window and returns the profiles which were just
    /// connected. What was read on a connection which is gone is forgotten.
    pub fn set_open(&mut self, open: HashMap<(String, String), u64>) -> Vec<(String, String)> {
        let before = std::mem::replace(&mut self.open, open);
        for (profile, generation) in &before {
            if self.open.get(profile) != Some(generation) {
                let (project, id) = profile.clone();
                self.refresh(&Node::Connection { project, id });
            }
        }
        let new = self.open.iter();
        new.filter(|(profile, generation)| before.get(*profile) != Some(*generation))
            .map(|(profile, _)| profile.clone())
            .collect()
    }

    pub fn listed(&self, list: &List) -> Option<&Listed> {
        self.lists.get(list)
    }

    /// Marks a list as asked. The ticket goes back into [`Self::answer`].
    pub fn start(&mut self, list: List) -> (u64, Key) {
        self.tickets += 1;
        let key = Key {
            connection: self.number(&list.project, &list.id),
            access: "".into(),
            path: list.path.clone(),
            request: Request::List(list.kind),
        };
        self.lists.insert(list, Listed::Loading(self.tickets));
        (self.tickets, key)
    }

    /// Takes an answer. One which was asked before a refresh or a disconnect changes nothing.
    pub fn answer(&mut self, list: &List, ticket: u64, key: &Key, answer: Answer) {
        if !matches!(self.lists.get(list), Some(Listed::Loading(t)) if *t == ticket) {
            return;
        }
        self.index.apply(key, &answer);
        let listed = match answer {
            Answer::Complete(objects) => Listed::Ready {
                objects,
                partial: false,
            },
            Answer::Partial(objects) => Listed::Ready {
                objects,
                partial: true,
            },
            Answer::Denied(error) | Answer::Failed(error) => Listed::Failed(error.report()),
            Answer::Stale => {
                self.lists.remove(list);
                return;
            }
        };
        self.lists.insert(list.clone(), listed);
    }

    /// Forgets what is under a node, so that it is read again when it is shown.
    pub fn refresh(&mut self, node: &Node) {
        let Some((project, id)) = node.connection() else {
            return;
        };
        let under: &[Segment] = match node {
            Node::Object { path, .. } | Node::Group { path, .. } => path,
            _ => &[],
        };
        let kind = match node {
            Node::Group { kind, .. } => Some(*kind),
            _ => None,
        };
        let (project, id) = (project.to_owned(), id.to_owned());
        self.lists.retain(|list, _| {
            !(list.project == project
                && list.id == id
                && list.path.starts_with(under)
                && kind.is_none_or(|kind| list.path.len() > under.len() || list.kind == kind))
        });
        let number = self.number(&project, &id);
        self.index.remove(number, under);
    }
}

/// `PostgreSchema.isSystem`.
fn is_system_schema(provider: &str, name: &str) -> bool {
    provider == pg::ID
        && (name.eq_ignore_ascii_case("information_schema") || name.starts_with("pg_"))
}

/// Tables, views and what they are made of, and the containers around them.
fn is_entity(kind: ObjectKind) -> bool {
    use ObjectKind::*;
    matches!(
        kind,
        Database | Schema | Table | View | ForeignTable | Column | Partition
    )
}

/// The kinds which a provider lists under a path, without the rights.
fn children(provider: &str, path: &[Segment]) -> Vec<ObjectKind> {
    let kinds = if provider == pg::ID {
        pg::children(path)
    } else {
        generic::children(path)
    };
    kinds
        .iter()
        .copied()
        .filter(|kind| *kind != ObjectKind::Privilege)
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum View {
    Connections,
    Projects,
    Files,
}

/// Why a list under a node shows no objects, or not all of them.
#[derive(Clone, Debug, PartialEq)]
pub enum Note {
    Loading,
    Error(String),
    Empty,
    Partial,
    /// A long list is cut; a click shows more of it.
    /// A long list is cut; a click shows more of it.
    More,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    /// The node, or for a note the node it is about.
    pub node: Node,
    pub note: Option<Note>,
    pub depth: usize,
    pub name: String,
    /// The type of a column, or the connection of a script.
    pub detail: String,
    /// The comment of a database object, for the tooltip.
    pub comment: String,
    /// `None` is a leaf.
    pub expanded: Option<bool>,
}

/// One view of the tree: what is open, selected and searched.
#[derive(Default)]
pub struct Tree {
    pub expanded: HashSet<Node>,
    /// The row the keys move.
    pub cursor: Option<Node>,
    pub selected: HashSet<Node>,
    pub filter: String,
    pub filtered: Filtered,
    pub favorites_only: bool,
    /// Only connections which are open are shown.
    pub connected_only: bool,
    /// How many further portions of a long list are shown.
    pub pages: HashMap<Node, usize>,
}

struct Walk<'a> {
    tree: &'a Tree,
    snapshot: &'a Snapshot,
    catalogs: &'a Catalogs,
    favorites: &'a BTreeSet<String>,
    filter: String,
    rows: Vec<Row>,
    /// Lists which an open node needs and nobody asked for yet.
    missing: Vec<List>,
}

/// A node and its name, before it is known whether it is shown.
struct Item {
    node: Node,
    name: String,
    detail: String,
    comment: String,
    leaf: bool,
}

impl Item {
    fn folder(node: Node, name: impl Into<String>) -> Self {
        Self {
            node,
            name: name.into(),
            detail: String::new(),
            comment: String::new(),
            leaf: false,
        }
    }
}

/// The name of a group of objects, as a key of the translations.
pub fn group_key(kind: ObjectKind) -> &'static str {
    match kind {
        ObjectKind::Database => "navigator.databases",
        ObjectKind::Schema => "navigator.schemas",
        ObjectKind::Table => "navigator.tables",
        ObjectKind::View => "navigator.views",
        ObjectKind::Column => "navigator.columns",
        ObjectKind::Key => "navigator.keys",
        ObjectKind::Index => "navigator.indexes",
        ObjectKind::Partition => "navigator.partitions",
        ObjectKind::Procedure => "navigator.functions",
        ObjectKind::DataType => "navigator.types",
        ObjectKind::Sequence => "navigator.sequences",
        ObjectKind::Trigger => "navigator.triggers",
        ObjectKind::Tablespace => "navigator.tablespaces",
        ObjectKind::Extension => "navigator.extensions",
        ObjectKind::EventTrigger => "navigator.event_triggers",
        ObjectKind::ForeignWrapper => "navigator.foreign_wrappers",
        ObjectKind::ForeignServer => "navigator.foreign_servers",
        ObjectKind::Publication => "navigator.publications",
        ObjectKind::Subscription => "navigator.subscriptions",
        ObjectKind::ServerSession => "navigator.sessions",
        ObjectKind::Lock => "navigator.locks",
        ObjectKind::Policy => "navigator.policies",
        ObjectKind::Rule => "navigator.rules",
        ObjectKind::Dependency => "navigator.dependencies",
        ObjectKind::Reference => "navigator.references",
        ObjectKind::ForeignTable => "navigator.foreign_tables",
        ObjectKind::Aggregate => "navigator.aggregates",
        _ => "navigator.roles",
    }
}

impl Walk<'_> {
    fn items(&mut self, parent: Option<&Node>, view: View) -> Vec<Item> {
        let snapshot = self.snapshot;
        match parent {
            None => match (view, snapshot.projects.as_slice()) {
                // With one project the navigator starts with its connections
                (View::Connections, [only]) => self.connections(only, ""),
                _ => snapshot
                    .projects
                    .iter()
                    .map(|p| Item::folder(Node::Project(p.clone()), p))
                    .collect(),
            },
            Some(Node::Project(project)) => match view {
                View::Connections => self.connections(project, ""),
                View::Projects => vec![
                    Item::folder(
                        Node::Connections(project.clone()),
                        crate::i18n::tr("navigator.connections"),
                    ),
                    Item::folder(
                        Node::Dir {
                            project: project.clone(),
                            path: "Scripts".into(),
                        },
                        "Scripts",
                    ),
                ],
                View::Files => {
                    let shown = |name: &&str| {
                        let prefix = format!("{name}/");
                        let under = |paths: &BTreeMap<String, Vec<String>>| {
                            let paths = paths.get(project).into_iter().flatten();
                            paths.into_iter().any(|path| path.starts_with(&prefix))
                        };
                        snapshot.options.placeholders
                            || under(&snapshot.files)
                            || under(&snapshot.dirs)
                    };
                    let mut items: Vec<Item> = FILE_FOLDERS
                        .iter()
                        .copied()
                        .filter(shown)
                        .map(|name| {
                            Item::folder(
                                Node::Dir {
                                    project: project.clone(),
                                    path: name.into(),
                                },
                                name,
                            )
                        })
                        .collect();
                    items.extend(
                        self.files(project, "")
                            .into_iter()
                            .filter(|item| !FILE_FOLDERS.contains(&item.name.as_str())),
                    );
                    items
                }
            },
            Some(Node::Connections(project)) => self.connections(project, ""),
            Some(Node::ConnectionFolder { project, folder }) => self.connections(project, folder),
            Some(Node::Dir { project, path }) => self.files(project, path),
            Some(node @ Node::Connection { project, id }) => {
                if !self.catalogs.connected(project, id) {
                    return Vec::new();
                }
                self.objects_under(node, project, id, &[])
            }
            Some(node @ Node::Object { project, id, path }) => {
                self.objects_under(node, project, id, path)
            }
            Some(Node::Group {
                project,
                id,
                path,
                kind,
            }) => self.listed(
                List {
                    project: project.clone(),
                    id: id.clone(),
                    path: path.clone(),
                    kind: *kind,
                },
                parent.expect("a group"),
            ),
            Some(Node::File { .. }) => Vec::new(),
        }
    }

    fn connections(&self, project: &str, folder: &str) -> Vec<Item> {
        let profiles = || {
            self.snapshot
                .profiles
                .iter()
                .filter(|p| p.project == project)
        };
        // The direct subfolders of this folder
        let folders = self
            .snapshot
            .folders
            .get(project)
            .into_iter()
            .flatten()
            .filter_map(|path| {
                let name = match folder {
                    "" => path.as_str(),
                    folder => path.strip_prefix(folder)?.strip_prefix('/')?,
                };
                (!name.is_empty() && !name.contains('/')).then_some(name)
            });
        let mut items: Vec<Item> = folders
            .into_iter()
            .map(|name| {
                let path = if folder.is_empty() {
                    name.to_owned()
                } else {
                    format!("{folder}/{name}")
                };
                Item::folder(
                    Node::ConnectionFolder {
                        project: project.to_owned(),
                        folder: path,
                    },
                    name,
                )
            })
            .collect();
        let shown = |p: &&Profile| {
            p.folder == folder
                && (!self.tree.connected_only || self.catalogs.connected(project, &p.id))
        };
        items.extend(profiles().filter(shown).map(|p| {
            let mut item = Item::folder(
                Node::Connection {
                    project: project.to_owned(),
                    id: p.id.clone(),
                },
                &p.name,
            );
            if self.snapshot.options.host {
                item.detail = p.configuration["host"].as_str().unwrap_or_default().into();
            }
            item
        }));
        self.mix(items)
    }

    /// Folders stay above the rest, unless the preference mixes them by name.
    fn mix(&self, mut items: Vec<Item>) -> Vec<Item> {
        let options = self.snapshot.options;
        if !options.folders_first {
            items.sort_by_cached_key(|item| options.order(&item.name));
        }
        items
    }

    fn files(&self, project: &str, folder: &str) -> Vec<Item> {
        let prefix = if folder.is_empty() {
            String::new()
        } else {
            format!("{folder}/")
        };
        let mut folders: BTreeSet<&str> = self
            .snapshot
            .dirs
            .get(project)
            .into_iter()
            .flatten()
            .filter_map(|path| path.strip_prefix(&prefix))
            .filter(|rest| !rest.contains('/'))
            .collect();
        let mut files = Vec::new();
        for path in self.snapshot.files.get(project).into_iter().flatten() {
            let Some(rest) = path.strip_prefix(&prefix) else {
                continue;
            };
            match rest.split_once('/') {
                Some((name, _)) => {
                    folders.insert(name);
                }
                None => files.push(Item {
                    node: Node::File {
                        project: project.to_owned(),
                        path: path.clone(),
                    },
                    name: rest.to_owned(),
                    detail: self
                        .snapshot
                        .links
                        .get(&(project.to_owned(), path.clone()))
                        .cloned()
                        .unwrap_or_default(),
                    comment: String::new(),
                    leaf: true,
                }),
            }
        }
        let mut items: Vec<Item> = folders
            .into_iter()
            .map(|name| {
                Item::folder(
                    Node::Dir {
                        project: project.to_owned(),
                        path: format!("{prefix}{name}"),
                    },
                    name,
                )
            })
            .collect();
        items.extend(files);
        self.mix(items)
    }

    fn provider(&self, project: &str, id: &str) -> &str {
        self.snapshot
            .profile(project, id)
            .map_or(generic::ID, |p| p.provider.as_str())
    }

    /// Schemas are shown directly, every other kind in its group.
    fn objects_under(
        &mut self,
        node: &Node,
        project: &str,
        id: &str,
        path: &[Segment],
    ) -> Vec<Item> {
        let kinds = children(self.provider(project, id), path);
        let mut items = Vec::new();
        if in_database(path) && kinds.contains(&ObjectKind::Schema) {
            items = self.listed(
                List {
                    project: project.to_owned(),
                    id: id.to_owned(),
                    path: path.to_vec(),
                    kind: ObjectKind::Schema,
                },
                node,
            );
        }
        let profile = self.snapshot.profile(project, id);
        let only_entities = profile.is_some_and(|p| p.only_entities);
        let hide_folders = profile.is_some_and(|p| p.hide_folders);
        for kind in kinds {
            if (in_database(path) && kind == ObjectKind::Schema)
                || (only_entities && !is_entity(kind))
            {
                continue;
            }
            let (project, id, path) = (project.to_owned(), id.to_owned(), path.to_vec());
            if hide_folders {
                let list = List {
                    project,
                    id,
                    path,
                    kind,
                };
                items.extend(self.listed(list, node));
            } else {
                let list = List {
                    project: project.clone(),
                    id: id.clone(),
                    path: path.clone(),
                    kind,
                };
                let mut item = Item::folder(
                    Node::Group {
                        project,
                        id,
                        path,
                        kind,
                    },
                    self.snapshot.options.folder(group_key(kind)),
                );
                if self.snapshot.options.child_count
                    && let Some(Listed::Ready { objects, .. }) = self.catalogs.listed(&list)
                {
                    item.detail = objects.len().to_string();
                }
                items.push(item);
            }
        }
        items
    }

    /// What to say under a node whose folders are hidden: the lists under it are still read,
    /// or one of them failed.
    fn flat_note(&self, node: &Node, shown: usize) -> Option<Note> {
        let (project, id, path) = match node {
            Node::Connection { project, id } if self.catalogs.connected(project, id) => {
                (project, id, &[][..])
            }
            Node::Object { project, id, path } if self.tree.expanded.contains(node) => {
                (project, id, path.as_slice())
            }
            _ => return None,
        };
        let only_entities = self.snapshot.profile(project, id)?.only_entities;
        for kind in children(self.provider(project, id), path) {
            if only_entities && !is_entity(kind) {
                continue;
            }
            let list = List {
                project: project.clone(),
                id: id.clone(),
                path: path.to_vec(),
                kind,
            };
            match self.catalogs.listed(&list) {
                None | Some(Listed::Loading(_)) => return Some(Note::Loading),
                Some(Listed::Failed(error)) => return Some(Note::Error(error.clone())),
                Some(Listed::Ready { .. }) => {}
            }
        }
        (shown == 0).then_some(Note::Empty)
    }

    /// The objects of a list. A list which was not asked for is noted as missing.
    fn listed(&mut self, list: List, _parent: &Node) -> Vec<Item> {
        let Some(Listed::Ready { objects, .. }) = self.catalogs.listed(&list) else {
            // While filtering, closed nodes are searched only as far as they are read
            if self.catalogs.listed(&list).is_none() && self.filter.is_empty() {
                self.missing.push(list);
            }
            return Vec::new();
        };
        let provider = self.provider(&list.project, &list.id);
        let filter = self
            .snapshot
            .profile(&list.project, &list.id)
            .and_then(|profile| {
                let database = profile.configuration["database"].as_str();
                filtering::of(&profile.filters, provider, database, &list.path, list.kind)
            });
        let show_system = self
            .snapshot
            .profile(&list.project, &list.id)
            .is_some_and(|profile| profile.show_system);
        let options = self.snapshot.options;
        let mut items: Vec<Item> = objects
            .iter()
            .filter(|object| filter.is_none_or(|filter| filter.matches(&object.name)))
            .filter(|object| {
                show_system
                    || object.kind != ObjectKind::Schema
                    || !is_system_schema(provider, &object.name)
            })
            .map(|object| {
                let mut path = list.path.clone();
                path.push(Segment::new(object.kind, object.name.clone()));
                let closed = object
                    .properties
                    .iter()
                    .any(|(name, value)| &**name == "connectable" && &**value == "false");
                let leaf = closed || children(provider, &path).is_empty();
                let property = |wanted: &str| {
                    let found = object.properties.iter().find(|(name, _)| &**name == wanted);
                    found.map_or_else(String::new, |(_, value)| value.to_string())
                };
                let comment = property("comment");
                let mut detail = match object.kind {
                    ObjectKind::Column if options.object_tips => property("type"),
                    ObjectKind::Table if options.statistics => property("size"),
                    ObjectKind::Reference => property("table"),
                    _ => String::new(),
                };
                if options.description && !comment.is_empty() {
                    detail = match detail.is_empty() {
                        true => comment.clone(),
                        false => format!("{detail}  {comment}"),
                    };
                }
                Item {
                    node: Node::Object {
                        project: list.project.clone(),
                        id: list.id.clone(),
                        path,
                    },
                    name: object.name.to_string(),
                    detail,
                    comment,
                    leaf,
                }
            })
            .collect();
        if options.alphabetically {
            items.sort_by_cached_key(|item| options.order(&item.name));
        }
        items
    }

    /// What to say under an open node about the list it shows.
    fn note(&self, node: &Node, shown: usize) -> Option<Note> {
        if let Some((project, id)) = node.connection()
            && self
                .snapshot
                .profile(project, id)
                .is_some_and(|profile| profile.hide_folders)
            && !matches!(node, Node::Group { .. })
        {
            return self.flat_note(node, shown);
        }
        let list = match node {
            Node::Connection { project, id } => {
                if !self.catalogs.connected(project, id) {
                    return None;
                }
                if !children(self.provider(project, id), &[]).contains(&ObjectKind::Schema) {
                    return None;
                }
                List {
                    project: project.clone(),
                    id: id.clone(),
                    path: Vec::new(),
                    kind: ObjectKind::Schema,
                }
            }
            Node::Group {
                project,
                id,
                path,
                kind,
            } => List {
                project: project.clone(),
                id: id.clone(),
                path: path.clone(),
                kind: *kind,
            },
            Node::Object { project, id, path }
                if in_database(path) && !path.is_empty() && self.tree.expanded.contains(node) =>
            {
                List {
                    project: project.clone(),
                    id: id.clone(),
                    path: path.clone(),
                    kind: ObjectKind::Schema,
                }
            }
            Node::Object { .. } => return None,
            _ => return (shown == 0).then_some(Note::Empty),
        };
        match self.catalogs.listed(&list) {
            None | Some(Listed::Loading(_)) => Some(Note::Loading),
            Some(Listed::Failed(error)) => Some(Note::Error(error.clone())),
            Some(Listed::Ready { partial: true, .. }) => Some(Note::Partial),
            Some(Listed::Ready { objects, .. }) => objects.is_empty().then_some(Note::Empty),
        }
    }

    /// Appends the rows under `parent`; returns whether one of them matches the filter.
    fn walk(&mut self, parent: Option<&Node>, view: View, depth: usize, within: bool) -> bool {
        let searching = !self.filter.is_empty() || self.tree.favorites_only;
        let mut any = false;
        let mut items = self.items(parent, view);
        // a long list of the database is shown portion by portion, but not while it is searched
        let mut more = None;
        if let Some(parent @ (Node::Group { .. } | Node::Object { .. } | Node::Connection { .. })) =
            parent
            && !searching
        {
            let size = self.snapshot.options.fetch_size.max(1);
            let pages = self.tree.pages.get(parent).copied().unwrap_or_default();
            let limit = size.saturating_mul(pages + 1);
            if items.len() > limit {
                items.truncate(limit);
                more = Some(parent.clone());
            }
        }
        for item in items {
            let open = self.tree.expanded.contains(&item.node);
            let favorite = self.favorites.contains(&item.node.to_json().to_string());
            let matches = (self.filter.is_empty()
                || self.tree.filtered.covers(&item.node)
                    && item.name.to_lowercase().contains(&self.filter))
                && (!self.tree.favorites_only || within || favorite);
            let at = self.rows.len();
            self.rows.push(Row {
                node: item.node.clone(),
                note: None,
                depth,
                name: item.name,
                detail: item.detail,
                comment: item.comment,
                expanded: (!item.leaf).then_some(open),
            });
            let mut below = false;
            if !item.leaf && (open || searching) {
                let within = within || (self.tree.favorites_only && favorite);
                below = self.walk(Some(&item.node), view, depth + 1, within);
                if searching && below {
                    self.rows[at].expanded = Some(true);
                } else if searching && !open {
                    self.rows.truncate(at + 1);
                }
                let shown = self.rows.len() - at - 1;
                if !searching && let Some(note) = self.note(&item.node, shown) {
                    self.rows.push(Row {
                        node: item.node,
                        note: Some(note),
                        depth: depth + 1,
                        name: String::new(),
                        detail: String::new(),
                        comment: String::new(),
                        expanded: None,
                    });
                }
            }
            if searching && !matches && !below {
                self.rows.truncate(at);
            }
            any |= matches || below;
        }
        if let Some(node) = more {
            self.rows.push(Row {
                node,
                note: Some(Note::More),
                depth,
                name: String::new(),
                detail: String::new(),
                comment: String::new(),
                expanded: None,
            });
        }
        any
    }
}

impl Tree {
    /// The rows of a view and the lists which have to be asked for.
    pub fn rows(
        &self,
        view: View,
        snapshot: &Snapshot,
        catalogs: &Catalogs,
        favorites: &BTreeSet<String>,
    ) -> (Vec<Row>, Vec<List>) {
        let mut walk = Walk {
            tree: self,
            snapshot,
            catalogs,
            favorites,
            filter: self.filter.trim().to_lowercase(),
            rows: Vec::new(),
            missing: Vec::new(),
        };
        walk.walk(None, view, 0, false);
        (walk.rows, walk.missing)
    }

    /// Selects one node only.
    pub fn select(&mut self, node: Node) {
        self.selected.clear();
        self.selected.insert(node.clone());
        self.cursor = Some(node);
    }

    /// Adds a node to the selection or takes it out.
    pub fn toggle_selected(&mut self, node: Node) {
        if !self.selected.remove(&node) {
            self.selected.insert(node.clone());
        }
        self.cursor = Some(node);
    }

    /// Opens everything above a node and selects it. The filter would hide it, so it goes.
    pub fn reveal(&mut self, node: Node) {
        self.filter.clear();
        self.favorites_only = false;
        let mut above = node.parent();
        while let Some(parent) = above {
            above = parent.parent();
            self.expanded.insert(parent);
        }
        self.select(node);
    }

    /// The selected files and folders without those inside another selected folder.
    pub fn selected_files(&self) -> Vec<(String, String)> {
        let mut paths: Vec<(String, String)> = self
            .selected
            .iter()
            .filter_map(|node| match node {
                Node::Dir { project, path } | Node::File { project, path } => {
                    // The top folders of a project stay
                    (!FILE_FOLDERS.contains(&path.as_str()))
                        .then(|| (project.clone(), path.clone()))
                }
                _ => None,
            })
            .collect();
        paths.sort();
        let mut top: Vec<(String, String)> = Vec::new();
        for (project, path) in paths {
            let inside = top
                .iter()
                .any(|(p, folder)| *p == project && path.starts_with(&format!("{folder}/")));
            if !inside {
                top.push((project, path));
            }
        }
        top
    }

    /// Moves the keys of expansion, selection and cursor along with a renamed file or folder.
    pub fn moved(&mut self, project: &str, from: &str, to: &str) {
        let follow = |node: &Node| moved_node(node, project, from, to);
        self.expanded = self.expanded.iter().map(follow).collect();
        self.selected = self.selected.iter().map(follow).collect();
        self.cursor = self.cursor.as_ref().map(follow);
    }
}

/// The new path of a file at or under `from`.
pub fn moved_path(path: &str, from: &str, to: &str) -> Option<String> {
    let rest = path.strip_prefix(from)?;
    (rest.is_empty() || rest.starts_with('/')).then(|| format!("{to}{rest}"))
}

pub fn moved_node(node: &Node, project: &str, from: &str, to: &str) -> Node {
    let mut node = node.clone();
    if let Node::Dir { project: p, path } | Node::File { project: p, path } = &mut node
        && p == project
        && let Some(new) = moved_path(path, from, to)
    {
        *path = new;
    }
    node
}
