//! Folders of connections and the object filters of a connection, changed from the tree. What
//! the wizard saved and what was imported are both changed.

use bobr_catalog::ObjectKind;
use bobr_workspace::filters::{self, ObjectFilter};
use bobr_workspace::folders;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState, Textarea, TextareaState};
use gpui_kit::component::{WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{App, Context, Focusable as _, SharedString, Window, div, px};
use serde_json::{Value, json};

use super::super::filtering;
use super::super::model::{List, Node};
use super::{TreePanel, data};
use crate::connection;
use crate::i18n::tr;

impl TreePanel {
    /// The project and the folder under the cursor, else the first project.
    fn folder_at_cursor(&self) -> Option<(String, String)> {
        let first = || Some((self.snapshot.projects.first()?.clone(), String::new()));
        match &self.tree.cursor {
            Some(Node::ConnectionFolder { project, folder }) => {
                Some((project.clone(), folder.clone()))
            }
            Some(Node::Project(project) | Node::Connections(project)) => {
                Some((project.clone(), String::new()))
            }
            Some(Node::Connection { project, id }) => Some((
                project.clone(),
                self.snapshot.profile(project, id)?.folder.clone(),
            )),
            _ => first(),
        }
    }

    pub fn add_folder(&mut self, project: &str, parent: &str, name: &str, cx: &mut Context<Self>) {
        let parent = (!parent.is_empty()).then_some(parent);
        let mut added = Ok(String::new());
        let stored = data(cx).store.edit_projects(|projects| {
            added = folders::add(&mut projects[project], parent, name);
        });
        self.report(added.map(drop).and(stored), cx);
    }

    /// Renames or moves a folder with everything in it.
    pub fn move_folder(&mut self, project: &str, from: &str, to: &str, cx: &mut Context<Self>) {
        if from == to {
            return;
        }
        let taken = self
            .snapshot
            .folders
            .get(project)
            .is_some_and(|all| all.contains(to));
        if taken {
            return self.report(Err(bobr_workspace::Error::Exists(to.to_owned())), cx);
        }
        let mut moved = Ok(());
        let stored = data(cx).store.edit_projects(|projects| {
            let project = &mut projects[project];
            // a folder which only connections of the wizard use is not in the state yet
            if !folders::list(project).contains(from) {
                project["folders"][from] = json!({});
            }
            moved = folders::rename(project, from, to);
        });
        let result = moved.and(stored);
        if result.is_ok() {
            self.move_saved(project, from, Some(to), cx);
        }
        self.report(result, cx);
    }

    /// Removes a folder; its connections go to the folder above it.
    pub fn remove_folder(&mut self, project: &str, path: &str, cx: &mut Context<Self>) {
        let mut removed = Ok(());
        let stored = data(cx).store.edit_projects(|projects| {
            let project = &mut projects[project];
            if !folders::list(project).contains(path) {
                project["folders"][path] = json!({});
            }
            removed = folders::remove(project, path, false);
        });
        let result = removed.and(stored);
        if result.is_ok() {
            let parent = path.rsplit_once('/').map(|(parent, _)| parent);
            self.move_saved(project, path, parent, cx);
        }
        self.tree.cursor = None;
        self.tree.selected.clear();
        self.report(result, cx);
    }

    fn move_saved(&mut self, project: &str, from: &str, to: Option<&str>, cx: &mut Context<Self>) {
        let root = data(cx).root().to_owned();
        let result = connection::view::saved(&root, cx)
            .and_then(|saved| saved.update(cx, |saved, _| saved.move_folder(project, from, to)));
        if let Err(error) = result {
            cx.global_mut::<crate::layout::panels::Shared>()
                .log
                .push(error.to_string());
        }
    }

    pub(super) fn report(
        &mut self,
        result: Result<(), bobr_workspace::Error>,
        cx: &mut Context<Self>,
    ) {
        if let Err(error) = result {
            cx.global_mut::<crate::layout::panels::Shared>()
                .log
                .push(error.to_string());
        }
        self.hub.update(cx, |_, cx| cx.notify());
        self.changed(cx);
    }

    pub(super) fn ask_new_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Among files it is a folder on disk, elsewhere one of connections
        if let Some((project, parent)) = self.files_at_cursor() {
            return self.ask_name(
                "navigator.new_folder",
                "",
                window,
                cx,
                move |this, name, _, cx| this.new_file_folder(&project, &parent, &name, cx),
            );
        }
        let Some((project, parent)) = self.folder_at_cursor() else {
            return;
        };
        self.ask_name(
            "navigator.new_folder",
            "",
            window,
            cx,
            move |this, name, _, cx| {
                this.add_folder(&project, &parent, &name, cx);
            },
        );
    }

    /// Asks for the new name of the folder under the cursor, or for the folder to move it to.
    /// `false` when the cursor is not on a folder of connections.
    pub(super) fn ask_folder(
        &mut self,
        moving: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(Node::ConnectionFolder { project, folder }) = self.tree.cursor.clone() else {
            return false;
        };
        let (above, name) = folder.rsplit_once('/').unwrap_or(("", &folder));
        let (above, name) = (above.to_owned(), name.to_owned());
        let title = if moving {
            "navigator.move"
        } else {
            "menu.rename"
        };
        let value = if moving { above.clone() } else { name.clone() };
        self.ask_name(title, &value, window, cx, move |this, typed, _, cx| {
            let typed = typed.trim_matches('/');
            let join = |above: &str, name: &str| match above {
                "" => name.to_owned(),
                above => format!("{above}/{name}"),
            };
            let to = match moving {
                true => join(typed, &name),
                false if typed.is_empty() || typed.contains('/') => return,
                false => join(&above, typed),
            };
            this.move_folder(&project, &folder, &to, cx);
        });
        true
    }

    pub(super) fn ask_name(
        &mut self,
        title: &str,
        value: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
        done: impl Fn(&mut Self, String, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let value = value.to_owned();
        let input = cx.new(|cx| InputState::new(window, cx).default_value(value));
        input.focus_handle(cx).focus(window, cx);
        let this = cx.weak_entity();
        let title = tr(title);
        let done = std::rc::Rc::new(done);
        window.open_dialog(cx, move |dialog, _, _| {
            let (this, input_value, done) = (this.clone(), input.clone(), done.clone());
            dialog
                .title(SharedString::from(title.clone()))
                .child(Input::new(&input))
                .footer(h_flex().justify_end().child(
                    Button::new("ok").label(tr("button.ok")).primary().on_click(
                        move |_, window, cx| {
                            let typed = input_value.read(cx).value().trim().to_owned();
                            window.close_dialog(cx);
                            _ = this.update(cx, |this, cx| done(this, typed, window, cx));
                        },
                    ),
                ))
        });
    }

    /// `false` when the folder under the cursor is not one of connections.
    pub(super) fn ask_delete_folder(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(Node::ConnectionFolder { project, folder }) = self.tree.cursor.clone() else {
            return false;
        };
        let this = cx.weak_entity();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let (this, project, folder) = (this.clone(), project.clone(), folder.clone());
            alert
                .title(tr("menu.delete"))
                .child(format!("{folder}: {}", tr("navigator.delete_folder")))
                .ok_text(tr("menu.delete"))
                .show_cancel(true)
                .on_ok(move |_, _, cx| {
                    _ = this.update(cx, |this, cx| this.remove_folder(&project, &folder, cx));
                    true
                })
        });
        true
    }

    /// The list which "Filter" on the node under the cursor is about.
    pub(super) fn filtered_list(&self) -> Option<List> {
        match self.tree.cursor.as_ref()? {
            Node::Group {
                project,
                id,
                path,
                kind,
            } => Some(List {
                project: project.clone(),
                id: id.clone(),
                path: path.clone(),
                kind: *kind,
            }),
            // the schemas are shown directly under a connection or a database
            Node::Connection { project, id } => Some(List {
                project: project.clone(),
                id: id.clone(),
                path: Vec::new(),
                kind: ObjectKind::Schema,
            }),
            Node::Object { project, id, path }
                if path.last().is_some_and(|s| s.kind == ObjectKind::Database) =>
            {
                Some(List {
                    project: project.clone(),
                    id: id.clone(),
                    path: path.clone(),
                    kind: ObjectKind::Schema,
                })
            }
            _ => None,
        }
    }

    /// The masks which the list has now, and where they are written.
    pub(super) fn filter_of(&self, list: &List) -> Option<(String, Option<String>, ObjectFilter)> {
        let profile = self.snapshot.profile(&list.project, &list.id)?;
        let database = profile.configuration["database"].as_str();
        let (class, parent) = filtering::key(
            &profile.filters,
            &profile.provider,
            database,
            &list.path,
            list.kind,
        )?;
        let filter = profile.filters.get(&class).and_then(|all| match &parent {
            Some(parent) => all.custom.get(parent),
            None => all.global.as_ref(),
        });
        let filter = filter.cloned().unwrap_or_default();
        Some((class, parent, filter))
    }

    /// Writes the filter of a list; one without masks is removed.
    pub fn set_filter(
        &mut self,
        list: &List,
        include: Vec<String>,
        exclude: Vec<String>,
        cx: &mut Context<Self>,
    ) {
        let Some((_, _, old)) = self.filter_of(list) else {
            return;
        };
        let filter = (!include.is_empty() || !exclude.is_empty()).then_some(ObjectFilter {
            enabled: true,
            include,
            exclude,
            ..old
        });
        self.write_filter(list, filter, cx);
    }

    /// Switches the filter of the list under the cursor off and on; its masks are kept.
    pub fn toggle_filter(&mut self, cx: &mut Context<Self>) {
        let Some(list) = self.list_at_cursor() else {
            return;
        };
        let Some((_, _, old)) = self.filter_of(&list) else {
            return;
        };
        if old.include.is_empty() && old.exclude.is_empty() {
            return;
        }
        let enabled = !old.enabled;
        self.write_filter(&list, Some(ObjectFilter { enabled, ..old }), cx);
    }

    fn write_filter(&mut self, list: &List, filter: Option<ObjectFilter>, cx: &mut Context<Self>) {
        let Some((class, parent, _)) = self.filter_of(list) else {
            return;
        };
        let parent = parent.as_deref();
        let root = data(cx).root().to_owned();
        let saved = connection::view::saved(&root, cx)
            .ok()
            .filter(|saved| saved.read(cx).profile(&list.id).is_some());
        let result = match saved {
            Some(saved) => saved.update(cx, |saved, _| {
                saved.set_filter(&list.id, &class, parent, filter.as_ref())
            }),
            None => data(cx)
                .store
                .edit_projects(|projects| {
                    let profile = &mut projects[&list.project]["profiles"][&list.id];
                    if let Value::Object(_) = profile {
                        filters::set(profile, &class, parent, filter.as_ref());
                    }
                })
                .map_err(|error| {
                    bobr_core::Error::new(bobr_core::ErrorCode::Internal, error.to_string())
                }),
        };
        if let Err(error) = result {
            cx.global_mut::<crate::layout::panels::Shared>()
                .log
                .push(error.to_string());
        }
        self.hub.update(cx, |_, cx| cx.notify());
        self.changed(cx);
    }

    pub(super) fn ask_filter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(list) = self.filtered_list() else {
            return;
        };
        let Some((_, _, old)) = self.filter_of(&list) else {
            return;
        };
        let area = |masks: &[String], window: &mut Window, cx: &mut App| {
            let text = masks.join("\n");
            cx.new(|cx| TextareaState::new(window, cx).default_value(text))
        };
        // a filter which is switched off shows nothing to edit but keeps its masks
        let include = area(&old.include, window, cx);
        let exclude = area(&old.exclude, window, cx);
        include.focus_handle(cx).focus(window, cx);
        let this = cx.weak_entity();
        window.open_dialog(cx, move |dialog, _, _| {
            let (this, list) = (this.clone(), list.clone());
            let (included, excluded) = (include.clone(), exclude.clone());
            let field = |label: &str, state| {
                v_flex()
                    .gap_1()
                    .child(div().text_sm().child(tr(label)))
                    .child(Textarea::new(state).h(px(100.)))
            };
            dialog
                .title(tr("navigator.filter_title"))
                .child(field("navigator.filter_include", &include))
                .child(field("navigator.filter_exclude", &exclude))
                .child(div().text_xs().child(tr("navigator.filter_hint")))
                .footer(h_flex().justify_end().child(
                    Button::new("ok").label(tr("button.ok")).primary().on_click(
                        move |_, window, cx| {
                            let masks = |state: &gpui_kit::Entity<TextareaState>, cx: &App| {
                                state
                                    .read(cx)
                                    .value()
                                    .lines()
                                    .map(str::trim)
                                    .filter(|line| !line.is_empty())
                                    .map(str::to_owned)
                                    .collect::<Vec<_>>()
                            };
                            let (include, exclude) = (masks(&included, cx), masks(&excluded, cx));
                            window.close_dialog(cx);
                            _ = this.update(cx, |this, cx| {
                                this.set_filter(&list, include, exclude, cx)
                            });
                        },
                    ),
                ))
        });
    }
}
