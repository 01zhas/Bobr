//! Commands on the selected rows: object filters made from them, a new index or constraint from
//! columns, moving connections and files into folders, copying names and running a script with
//! `psql`.

use bobr_catalog::ObjectKind;
use bobr_providers::pg;
use bobr_sql::Dialect;
use gpui_kit::component::WindowExt as _;
use gpui_kit::{ClipboardItem, Context, Window};
use serde_json::Value;

use super::super::model::{DoubleClick, FILE_FOLDERS, List, Node};
use super::{TreePanel, data};

const FILTERS: &str = "navigator-filter.json";
use crate::connection;
use crate::i18n::tr;
use crate::layout::panels::{self, Request};

/// The list an object row belongs to and its name there.
fn listed_in(node: &Node) -> Option<(List, String)> {
    let Node::Object { project, id, path } = node else {
        return None;
    };
    let (last, above) = path.split_last()?;
    let list = List {
        project: project.clone(),
        id: id.clone(),
        path: above.to_vec(),
        kind: last.kind,
    };
    Some((list, last.name.to_string()))
}

impl TreePanel {
    /// Hides the selected objects, or shows only them.
    pub fn filter_selected(&mut self, hide: bool, cx: &mut Context<Self>) {
        let mut lists: Vec<(List, Vec<String>)> = Vec::new();
        for (list, name) in self.tree.selected.iter().filter_map(listed_in) {
            match lists.iter_mut().find(|(known, _)| *known == list) {
                Some((_, names)) => names.push(name),
                None => lists.push((list, vec![name])),
            }
        }
        for (list, mut names) in lists {
            let Some((_, _, old)) = self.filter_of(&list) else {
                continue;
            };
            let (mut include, mut exclude) = (old.include, old.exclude);
            let target = if hide { &mut exclude } else { &mut include };
            names.sort();
            names.retain(|name| !target.contains(name));
            target.extend(names);
            self.set_filter(&list, include, exclude, cx);
        }
        self.tree.selected.clear();
    }

    /// The list under the cursor, or the list of its object.
    pub(super) fn list_at_cursor(&self) -> Option<List> {
        self.filtered_list().or_else(|| {
            let cursor = self.tree.cursor.as_ref()?;
            listed_in(cursor).map(|(list, _)| list)
        })
    }

    /// Removes the filter of the list under the cursor, or of the list of its object.
    pub fn clear_filter(&mut self, cx: &mut Context<Self>) {
        if let Some(list) = self.list_at_cursor() {
            self.set_filter(&list, Vec::new(), Vec::new(), cx);
        }
    }

    /// The selected columns of one table, as the list of a statement, in the order of the tree.
    pub fn selected_columns(&self) -> Option<(List, String)> {
        let mut table = None;
        let mut names = Vec::new();
        for row in &self.rows {
            if !self.tree.selected.contains(&row.node) || row.note.is_some() {
                continue;
            }
            let (list, name) = listed_in(&row.node)?;
            if list.kind != ObjectKind::Column || table.as_ref().is_some_and(|t| *t != list) {
                return None;
            }
            table = Some(list);
            names.push(bobr_sql::quote(Dialect::PostgreSql, &name));
        }
        Some((table?, names.join(", ")))
    }

    /// The dialog of a new index, or of a new constraint, with the selected columns filled in.
    pub(super) fn new_from_columns(
        &mut self,
        kind: ObjectKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((list, columns)) = self.selected_columns() else {
            return;
        };
        let text = match kind {
            ObjectKind::Key => format!("UNIQUE ({columns})"),
            _ => columns,
        };
        let group = Node::Group {
            project: list.project,
            id: list.id,
            path: list.path,
            kind,
        };
        self.new_object_in(group, Some((1, text)), window, cx);
    }

    /// The names of the selected rows, one per line. Qualified names are those a statement would
    /// use, and whole paths for files.
    pub fn selected_names(&self, qualified: bool) -> String {
        let cursor = self.tree.cursor.as_ref();
        let chosen = |node: &Node| match self.tree.selected.is_empty() {
            true => Some(node) == cursor,
            false => self.tree.selected.contains(node),
        };
        let names: Vec<String> = self
            .rows
            .iter()
            .filter(|row| row.note.is_none() && chosen(&row.node))
            .map(|row| match &row.node {
                Node::Object { path, .. } if qualified => {
                    let (_, inside) = pg::within(path);
                    let parts: Vec<String> = inside
                        .iter()
                        .map(|segment| bobr_sql::quote(Dialect::PostgreSql, &segment.name))
                        .collect();
                    parts.join(".")
                }
                Node::File { project, path } | Node::Dir { project, path } if qualified => {
                    format!("{project}/{path}")
                }
                _ => row.name.clone(),
            })
            .collect();
        names.join("\n")
    }

    /// Copies the names of the selected rows, and remembers the rows for a paste.
    pub fn copy_names(&mut self, qualified: bool, cx: &mut Context<Self>) {
        let cursor = self.tree.cursor.clone();
        let copied: Vec<Node> = match self.tree.selected.is_empty() {
            true => cursor.into_iter().collect(),
            false => self.tree.selected.iter().cloned().collect(),
        };
        self.hub.update(cx, |hub, _| hub.copied = copied);
        let names = self.selected_names(qualified);
        if !names.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(names));
        }
    }

    /// Puts a connection into a folder of its project; `folder` is empty for the top.
    pub fn move_connection(
        &mut self,
        project: &str,
        id: &str,
        folder: &str,
        cx: &mut Context<Self>,
    ) {
        let root = data(cx).root().to_owned();
        let saved = connection::view::saved(&root, cx)
            .ok()
            .filter(|saved| saved.read(cx).profile(id).is_some());
        let result = match saved {
            Some(saved) => saved
                .update(cx, |saved, _| saved.move_connection(id, folder))
                .map_err(|error| error.to_string()),
            None => data(cx)
                .store
                .edit_projects(|projects| {
                    let profile = &mut projects[project]["profiles"][id];
                    if let Value::Object(profile) = profile {
                        match folder {
                            "" => drop(profile.remove("folder")),
                            folder => drop(profile.insert("folder".into(), folder.into())),
                        }
                    }
                })
                .map_err(|error| error.to_string()),
        };
        if let Err(error) = result {
            cx.global_mut::<panels::Shared>().log.push(error);
        }
        self.hub.update(cx, |_, cx| cx.notify());
        self.changed(cx);
    }

    /// What dropping the row `dragged` on the row `onto` does: a connection goes into a folder of
    /// its project, a file or folder into a folder of files of its project.
    pub fn drop_row(
        &mut self,
        dragged: &Node,
        onto: &Node,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match dragged {
            Node::Connection { project, id } => {
                let folder = match onto {
                    Node::ConnectionFolder {
                        project: to,
                        folder,
                    } if to == project => folder,
                    Node::Project(to) | Node::Connections(to) if to == project => "",
                    _ => return,
                };
                self.move_connection(project, id, folder, cx);
            }
            Node::File { project, path } | Node::Dir { project, path } => {
                let folder = match onto {
                    Node::Dir { project: to, path } if to == project => path,
                    Node::Project(to) if to == project => "",
                    _ => return,
                };
                let name = path.rsplit('/').next().unwrap_or(path);
                let to = match folder {
                    "" => name.to_owned(),
                    folder => format!("{folder}/{name}"),
                };
                let inside = folder == path || folder.starts_with(&format!("{path}/"));
                if FILE_FOLDERS.contains(&path.as_str()) || inside {
                    return;
                }
                if let Err(error) = self.move_file(project, path, &to, cx) {
                    window.push_notification(error, cx);
                }
            }
            _ => {}
        }
    }

    /// Runs the script under the cursor with `psql` on the connection it is bound to, through
    /// the restore dialog.
    pub(super) fn run_native(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Node::File { project, path }) = self.tree.cursor.clone() else {
            return;
        };
        let name = data(cx).connection_of(&project, &path);
        let profile = self
            .snapshot
            .profiles
            .iter()
            .find(|p| p.project == project && Some(&p.name) == name.as_ref());
        let hub = self.hub.read(cx);
        let Some(id) = profile
            .map(|profile| profile.id.clone())
            .filter(|id| hub.open.iter().any(|o| o.project == project && o.id == *id))
        else {
            window.push_notification(tr("navigator.file_not_connected"), cx);
            return;
        };
        let file = match data(cx).store.path(&project, &path) {
            Ok(file) => file,
            Err(error) => return self.log(Err(error.to_string()), cx),
        };
        let request = Request::Tool {
            project,
            id,
            database: None,
            restore: true,
            file: Some(file),
        };
        panels::request(request, window, cx);
    }

    pub fn toggle_connected(&mut self, cx: &mut Context<Self>) {
        self.tree.connected_only = !self.tree.connected_only;
        self.changed(cx);
    }

    /// Opens every folder of files and of connections.
    pub fn expand_all(&mut self, cx: &mut Context<Self>) {
        for (project, folders) in &self.snapshot.folders {
            for folder in folders {
                self.tree.expanded.insert(Node::ConnectionFolder {
                    project: project.clone(),
                    folder: folder.clone(),
                });
            }
        }
        for project in &self.snapshot.projects {
            self.tree.expanded.insert(Node::Project(project.clone()));
            let tops = FILE_FOLDERS.iter().map(|top| (*top).to_owned());
            let dirs = self.snapshot.dirs.get(project).into_iter().flatten();
            for path in tops.chain(dirs.cloned()) {
                self.tree.expanded.insert(Node::Dir {
                    project: project.clone(),
                    path,
                });
            }
        }
        self.changed(cx);
    }

    /// The simple view of the connection under the cursor shows only tables and views, without
    /// folders; the advanced one shows everything.
    pub fn set_simple_view(&mut self, simple: bool, cx: &mut Context<Self>) {
        let cursor = self.tree.cursor.as_ref().and_then(Node::connection);
        let Some((project, id)) = cursor.map(|(p, i)| (p.to_owned(), i.to_owned())) else {
            return;
        };
        let root = data(cx).root().to_owned();
        let saved = connection::view::saved(&root, cx)
            .ok()
            .filter(|saved| saved.read(cx).profile(&id).is_some());
        let result = match saved {
            Some(saved) => saved
                .update(cx, |saved, _| saved.set_simple_view(&id, simple))
                .map_err(|error| error.to_string()),
            None => data(cx)
                .store
                .edit_projects(|projects| {
                    if let Value::Object(profile) = &mut projects[&project]["profiles"][&id] {
                        for name in connection::model::SIMPLE_VIEW {
                            match simple {
                                true => drop(profile.insert(name.into(), true.into())),
                                false => drop(profile.remove(name)),
                            }
                        }
                    }
                })
                .map_err(|error| error.to_string()),
        };
        self.log(result, cx);
    }

    /// Writes what was copied where the cursor is: a connection becomes a copy of itself in the
    /// folder, a script a copy in the folder of files. Passwords saved by this client go with
    /// the connection.
    pub fn paste(&mut self, cx: &mut Context<Self>) {
        for node in self.hub.read(cx).copied.clone() {
            match node {
                Node::Connection { project, id } => self.paste_connection(&project, &id, cx),
                Node::File { project, path } => self.paste_file(&project, &path, cx),
                _ => {}
            }
        }
    }

    fn paste_connection(&mut self, project: &str, id: &str, cx: &mut Context<Self>) {
        let folder = match &self.tree.cursor {
            Some(Node::ConnectionFolder { folder, .. }) => folder.clone(),
            Some(Node::Connection { project, id }) => self
                .snapshot
                .profile(project, id)
                .map_or_else(String::new, |p| p.folder.clone()),
            _ => String::new(),
        };
        let taken = |name: &str| {
            let profiles = &self.snapshot.profiles;
            profiles
                .iter()
                .any(|p| p.project == project && p.name == name)
        };
        let Some(profile) = self.snapshot.profile(project, id) else {
            return;
        };
        let name = free_name(&profile.name, "", taken);
        let root = data(cx).root().to_owned();
        let saved = connection::view::saved(&root, cx)
            .ok()
            .filter(|saved| saved.read(cx).profile(id).is_some());
        let result = match saved {
            Some(saved) => saved
                .update(cx, |saved, _| saved.duplicate(id, &name, &folder))
                .map_err(|error| error.to_string()),
            None => data(cx)
                .store
                .edit_projects(|projects| {
                    let profiles = &mut projects[project]["profiles"];
                    let mut copy = profiles[id].clone();
                    copy["name"] = name.as_str().into();
                    copy["folder"] = folder.as_str().into();
                    let new = (1..)
                        .map(|n| format!("{id}-copy{n}"))
                        .find(|new| profiles[new].is_null())
                        .expect("some number is free");
                    profiles[new] = copy;
                })
                .map_err(|error| error.to_string()),
        };
        self.log(result, cx);
    }

    fn paste_file(&mut self, project: &str, path: &str, cx: &mut Context<Self>) {
        let Some((to, folder)) = self.files_at_cursor() else {
            return;
        };
        let name = path.rsplit('/').next().unwrap_or(path);
        let (stem, extension) = match name.rfind('.') {
            Some(at) if at > 0 => name.split_at(at),
            _ => (name, ""),
        };
        let join = |name: &str| match folder.as_str() {
            "" => name.to_owned(),
            folder => format!("{folder}/{name}"),
        };
        let files = self.snapshot.files.get(&to);
        let taken = |name: &str| files.is_some_and(|files| files.contains(&join(name)));
        let name = match taken(name) {
            true => free_name(stem, extension, taken),
            false => name.to_owned(),
        };
        let store = &data(cx).store;
        let result = store
            .read_script(project, path)
            .and_then(|(content, _)| store.save_script(&to, &join(&name), &content, None))
            .map(drop)
            .map_err(|error| error.to_string());
        self.log(result, cx);
    }

    fn log(&mut self, result: Result<(), String>, cx: &mut Context<Self>) {
        if let Err(error) = result {
            cx.global_mut::<panels::Shared>().log.push(error);
        }
        self.hub.update(cx, |_, cx| cx.notify());
        self.changed(cx);
    }

    /// Connects, disconnects, edits or opens an editor, as the preference for a double click on
    /// a connection says.
    pub(super) fn open_connection(
        &mut self,
        project: String,
        id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let open = self.hub.read(cx).open.iter().find_map(|active| {
            (active.project == project && active.id == id).then_some(active.generation)
        });
        let connected = self.hub.read(cx).catalogs.connected(&project, &id);
        match (self.snapshot.options.connection_double_click, open) {
            (DoubleClick::Properties, _) => {
                let root = data(cx).root().to_owned();
                connection::view::show(&root, &project, Some(&id), window, cx);
            }
            (DoubleClick::Connect, _) if connected => {
                panels::request(Request::Disconnect { project, id }, window, cx);
            }
            (DoubleClick::Editor, Some(generation)) => {
                connection::global(cx).update(cx, |all, cx| all.select(generation, cx));
                panels::request(Request::Sql(String::new()), window, cx);
            }
            _ => panels::request(Request::Connect { project, id }, window, cx),
        }
    }

    pub(super) fn save_filter(&self, cx: &mut Context<Self>) {
        let data = data(cx);
        let mut stored = data.read_json(FILTERS).unwrap_or_default();
        if !stored.is_object() {
            stored = Value::Object(Default::default());
        }
        stored[self.name] = self.tree.filter.as_str().into();
        if let Err(error) = data.write_json(FILTERS, &stored) {
            cx.global_mut::<panels::Shared>()
                .log
                .push(error.to_string());
        }
    }

    pub(super) fn restore_filter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.snapshot.options.restore_filter {
            return;
        }
        let stored = data(cx).read_json(FILTERS);
        let text = stored.as_ref().and_then(|all| all[self.name].as_str());
        if let Some(text) = text.filter(|text| !text.is_empty()) {
            let text = text.to_owned();
            self.tree.filter.clone_from(&text);
            self.filter
                .update(cx, |input, cx| input.set_value(text, window, cx));
        }
    }
}

/// `name 2`, `name 3` and so on, the first one which is free.
fn free_name(name: &str, extension: &str, taken: impl Fn(&str) -> bool) -> String {
    (2..)
        .map(|n| format!("{name} {n}{extension}"))
        .find(|candidate| !taken(candidate))
        .expect("some number is free")
}
