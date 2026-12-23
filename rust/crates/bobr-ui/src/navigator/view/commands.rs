//! Commands on the selected rows: object filters made from them, a new index or constraint from
//! columns, moving connections and files into folders, copying names and running a script with
//! `psql`.

use bobr_catalog::ObjectKind;
use bobr_providers::pg;
use bobr_sql::Dialect;
use gpui_kit::component::WindowExt as _;
use gpui_kit::{ClipboardItem, Context, Window};
use serde_json::Value;

use super::super::model::{FILE_FOLDERS, List, Node};
use super::{TreePanel, data};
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

    /// Removes the filter of the list under the cursor, or of the list of its object.
    pub fn clear_filter(&mut self, cx: &mut Context<Self>) {
        let list = self.filtered_list().or_else(|| {
            let cursor = self.tree.cursor.as_ref()?;
            listed_in(cursor).map(|(list, _)| list)
        });
        if let Some(list) = list {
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

    pub(super) fn copy_names(&mut self, qualified: bool, cx: &mut Context<Self>) {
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
        let mut file = data(cx).root().join("workspace/projects").join(&project);
        file.extend(path.split('/'));
        let request = Request::Tool {
            project,
            id,
            database: None,
            restore: true,
            file: Some(file),
        };
        panels::request(request, window, cx);
    }
}
