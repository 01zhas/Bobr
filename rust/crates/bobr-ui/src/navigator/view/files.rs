//! Projects and the files in them, changed from the tree.

use std::path::{Path, PathBuf};

use bobr_workspace::Error;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{WindowExt as _, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{Context, PathPromptOptions, SharedString, Window};

use super::super::model::{Node, View};
use super::{TreePanel, data};
use crate::i18n::tr;

/// Where the file `name` lies in a folder of a project; `folder` is empty for the project itself.
fn join(folder: &str, name: &str) -> String {
    match folder {
        "" => name.to_owned(),
        folder => format!("{folder}/{name}"),
    }
}

impl TreePanel {
    /// The project and the folder which a new file goes to, when the cursor is among files.
    pub(super) fn files_at_cursor(&self) -> Option<(String, String)> {
        match self.tree.cursor.as_ref()? {
            Node::Dir { project, path } => Some((project.clone(), path.clone())),
            Node::File { project, path } => Some((
                project.clone(),
                path.rsplit_once('/')
                    .map_or("", |(folder, _)| folder)
                    .into(),
            )),
            Node::Project(project) if self.view == View::Files => {
                Some((project.clone(), String::new()))
            }
            _ => None,
        }
    }

    /// The same, else the scripts of the default project.
    fn scripts_at_cursor(&self, cx: &Context<Self>) -> Option<(String, String)> {
        self.files_at_cursor()
            .or_else(|| Some((data(cx).default_project()?, "Scripts".into())))
    }

    pub fn new_project(&mut self, name: &str, cx: &mut Context<Self>) {
        let result = data(cx).store.create_project(name);
        if result.is_ok() {
            let project = Node::Project(name.to_owned());
            self.tree.expanded.insert(project.clone());
            self.tree.select(project);
        }
        self.report(result, cx);
    }

    /// New scripts and connections go to the project of the cursor from now on.
    pub fn set_active_project(&mut self, cx: &mut Context<Self>) {
        let project = match &self.tree.cursor {
            Some(Node::Project(project) | Node::Connections(project)) => project,
            Some(Node::ConnectionFolder { project, .. } | Node::Connection { project, .. }) => {
                project
            }
            Some(Node::Dir { project, .. } | Node::File { project, .. }) => project,
            _ => return,
        };
        let result = data(cx).store.set_active_project(project);
        self.report(result, cx);
    }

    /// Creates an empty script, `.sql` when the name has no extension, and opens it.
    pub fn new_file(
        &mut self,
        project: &str,
        folder: &str,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if name.is_empty() || name.contains(['/', '\\']) {
            return;
        }
        let mut path = join(folder, name);
        if Path::new(name).extension().is_none() {
            path.push_str(".sql");
        }
        let result = data(cx).store.save_script(project, &path, b"", None);
        let made = result.is_ok();
        self.report(result.map(drop), cx);
        if made {
            let node = Node::File {
                project: project.to_owned(),
                path,
            };
            self.reveal(node.clone(), cx);
            self.open(&node, window, cx);
        }
    }

    pub fn new_file_folder(
        &mut self,
        project: &str,
        folder: &str,
        name: &str,
        cx: &mut Context<Self>,
    ) {
        if name.is_empty() || name.contains(['/', '\\']) {
            return;
        }
        let path = join(folder, name);
        let result = data(cx).store.create_folder(project, &path);
        let made = result.is_ok();
        self.report(result, cx);
        if made {
            let project = project.to_owned();
            self.reveal(Node::Dir { project, path }, cx);
        }
    }

    /// Copies files from anywhere into a folder of a project. A name which is taken is refused.
    pub fn load_files(
        &mut self,
        project: &str,
        folder: &str,
        sources: &[PathBuf],
        cx: &mut Context<Self>,
    ) {
        for source in sources {
            let Some(name) = source.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            let path = join(folder, name);
            let result = std::fs::read(source)
                .map_err(|error| Error::Io(source.display().to_string(), error))
                .and_then(|content| {
                    data(cx)
                        .store
                        .save_script(project, &path, &content, None)
                        .map(drop)
                });
            self.report(result, cx);
        }
    }

    /// Shows a file or folder from elsewhere in a folder of a project, without copying it.
    pub fn link_resource(
        &mut self,
        project: &str,
        folder: &str,
        target: &Path,
        cx: &mut Context<Self>,
    ) {
        let Some(name) = target.file_name().and_then(|name| name.to_str()) else {
            return;
        };
        let result = data(cx)
            .store
            .link_resource(project, &join(folder, name), target);
        self.report(result, cx);
    }

    pub(super) fn ask_link(&mut self, folders: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some((project, folder)) = self.scripts_at_cursor(cx) else {
            return;
        };
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: !folders,
            directories: folders,
            multiple: true,
            prompt: None,
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else {
                return;
            };
            _ = this.update(cx, |this, cx| {
                for path in &paths {
                    this.link_resource(&project, &folder, path, cx);
                }
            });
        })
        .detach();
    }

    /// Writes a copy of the file under the cursor to `target`.
    pub fn save_copy(&mut self, project: &str, path: &str, target: &Path, cx: &mut Context<Self>) {
        let result = data(cx)
            .store
            .read_script(project, path)
            .and_then(|(content, _)| bobr_workspace::write_atomic(target, &content));
        self.report(result, cx);
    }

    /// Makes a script run on a connection of its project, or on none.
    pub fn bind_file(
        &mut self,
        project: &str,
        path: &str,
        connection: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        let result = data(cx).store.link(project, path, connection);
        self.report(result, cx);
    }

    pub(super) fn ask_new_project(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.ask_name(
            "navigator.new_project",
            "",
            window,
            cx,
            |this, name, _, cx| {
                this.new_project(&name, cx);
            },
        );
    }

    pub(super) fn ask_new_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((project, folder)) = self.scripts_at_cursor(cx) else {
            return;
        };
        self.ask_name(
            "navigator.new_file",
            "",
            window,
            cx,
            move |this, name, window, cx| {
                this.new_file(&project, &folder, &name, window, cx);
            },
        );
    }

    pub(super) fn ask_load_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((project, folder)) = self.scripts_at_cursor(cx) else {
            return;
        };
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: None,
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else {
                return;
            };
            _ = this.update(cx, |this, cx| {
                this.load_files(&project, &folder, &paths, cx)
            });
        })
        .detach();
    }

    pub(super) fn ask_save_copy(&mut self, cx: &mut Context<Self>) {
        let Some(Node::File { project, path }) = self.tree.cursor.clone() else {
            return;
        };
        let start = std::env::home_dir().unwrap_or_else(|| PathBuf::from("/"));
        let name = path.rsplit('/').next().unwrap_or(&path).to_owned();
        let target = cx.prompt_for_new_path(&start, Some(&name));
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(target))) = target.await else {
                return;
            };
            _ = this.update(cx, |this, cx| this.save_copy(&project, &path, &target, cx));
        })
        .detach();
    }

    /// Shows the file or folder under the cursor in the file manager of the system.
    pub(super) fn reveal_in_file_manager(&mut self, cx: &mut Context<Self>) {
        let (project, path) = match &self.tree.cursor {
            Some(Node::Project(project)) => (project, ""),
            Some(Node::Dir { project, path } | Node::File { project, path }) => (project, &**path),
            _ => return,
        };
        let target = match path {
            "" => Ok(data(cx).root().join("workspace/projects").join(project)),
            path => data(cx).store.path(project, path),
        };
        let target = match target {
            Ok(target) => target,
            Err(error) => return self.report(Err(error), cx),
        };
        // The fixed top folders are shown before anything is saved in them
        if target.exists() {
            cx.reveal_path(&target);
        } else {
            self.report(Err(Error::Missing(path.to_owned())), cx);
        }
    }

    pub(super) fn ask_bind_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Node::File { project, path }) = self.tree.cursor.clone() else {
            return;
        };
        let choices: Vec<(Option<String>, String)> = self
            .snapshot
            .profiles
            .iter()
            .filter(|profile| profile.project == project)
            .map(|profile| (Some(profile.id.clone()), profile.name.clone()))
            .chain([(None, tr("navigator.no_connection"))])
            .collect();
        let this = cx.weak_entity();
        window.open_dialog(cx, move |dialog, _, _| {
            let list = v_flex()
                .id("bind-list")
                .gap_1()
                .children(choices.iter().enumerate().map(|(at, (id, name))| {
                    let (this, project, path) = (this.clone(), project.clone(), path.clone());
                    let id = id.clone();
                    Button::new(("bind", at))
                        .label(SharedString::from(name.clone()))
                        .ghost()
                        .on_click(move |_, window, cx| {
                            window.close_dialog(cx);
                            _ = this.update(cx, |this, cx| {
                                this.bind_file(&project, &path, id.as_deref(), cx)
                            });
                        })
                }));
            dialog
                .title(SharedString::from(tr("navigator.bind")))
                .child(list)
        });
    }
}
