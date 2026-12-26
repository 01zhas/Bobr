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

//! "File → Export…" and "Import…": projects as `.dbp` archives of DBeaver, the scripts of a
//! project as files, and the settings of the client.

use std::path::{Path, PathBuf};

use bobr_workspace::{Store, archive};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::{WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{App, Context, Entity, Window, div, px};

use super::import::run;
use super::model::{Saved, merge};
use crate::i18n::tr;
use crate::layout::data::Data;
use crate::settings::model::Values;

/// What is exported or imported.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum What {
    Projects,
    Scripts,
    Settings,
}

const WHAT: [(What, &str); 3] = [
    (What::Projects, "exchange.projects"),
    (What::Scripts, "exchange.scripts"),
    (What::Settings, "exchange.settings"),
];

struct Project {
    name: String,
    chosen: bool,
    /// The name it gets when it is imported.
    target: Entity<InputState>,
}

pub struct ExchangeDialog {
    data: PathBuf,
    saved: Entity<Saved>,
    import: bool,
    what: What,
    /// The archive, the folder of scripts or the file of settings.
    path: Entity<InputState>,
    /// The projects of the client for an export, those of the archive for an import.
    projects: Vec<Project>,
    /// The project of the scripts.
    project: usize,
    passwords: bool,
    message: Option<String>,
}

/// Opens the dialog in the window. `data` is the data folder of the client.
pub fn show(data: PathBuf, import: bool, window: &mut Window, cx: &mut App) {
    let saved = match super::view::saved(&data, cx) {
        Ok(saved) => saved,
        Err(error) => return window.push_notification(error.to_string(), cx),
    };
    let dialog = cx.new(|cx| ExchangeDialog::new(data, saved, import, window, cx));
    let title = match import {
        true => "command.import",
        false => "command.export",
    };
    window.open_dialog(cx, move |frame, _, _| {
        frame.title(tr(title)).w(px(620.)).child(dialog.clone())
    });
}

fn store(data: &Path) -> Result<Store, String> {
    Store::open(data.join("workspace")).map_err(|error| error.to_string())
}

/// The state of the workspace with the connections which the wizard saved.
fn state(data: &Path) -> Result<serde_json::Value, String> {
    let mut state = store(data)?.state().map_err(|error| error.to_string())?;
    merge(data, &mut state);
    Ok(state)
}

/// The names of the projects of the client.
fn own_projects(data: &Path) -> Vec<String> {
    let state = state(data).unwrap_or_default();
    let projects = state["projects"].as_object();
    projects
        .into_iter()
        .flatten()
        .map(|(n, _)| n.clone())
        .collect()
}

/// `name`, or `name 2` and so on when there is such a project.
fn free_name(name: &str, taken: &[String]) -> String {
    let taken = |name: &str| taken.iter().any(|t| t.eq_ignore_ascii_case(name));
    let mut found = name.to_owned();
    let mut number = 1;
    while taken(&found) {
        number += 1;
        found = format!("{name} {number}");
    }
    found
}

impl ExchangeDialog {
    pub fn new(
        data: PathBuf,
        saved: Entity<Saved>,
        import: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let path = cx.new(|cx| InputState::new(window, cx));
        let mut dialog = Self {
            data,
            saved,
            import,
            what: What::Projects,
            path,
            projects: Vec::new(),
            project: 0,
            passwords: false,
            message: None,
        };
        dialog.set_what(What::Projects, window, cx);
        dialog
    }

    pub fn message(&self) -> Option<&str> {
        self.message.as_deref()
    }

    pub fn set_what(&mut self, what: What, window: &mut Window, cx: &mut Context<Self>) {
        self.what = what;
        self.message = None;
        self.project = 0;
        let home = std::env::home_dir().unwrap_or_default();
        let suggested = match what {
            _ if self.import => PathBuf::new(),
            What::Projects => home.join("bobr-projects.dbp"),
            What::Scripts => home.join("bobr-scripts"),
            What::Settings => home.join("bobr-settings.json"),
        };
        self.set_path(&suggested.to_string_lossy(), window, cx);
        // the projects of an archive are known once it is read
        let names = match (self.import, what) {
            (true, What::Projects) => Vec::new(),
            _ => own_projects(&self.data),
        };
        self.list(names, window, cx);
    }

    fn list(&mut self, names: Vec<String>, window: &mut Window, cx: &mut Context<Self>) {
        let taken = match self.import {
            true => own_projects(&self.data),
            false => Vec::new(),
        };
        self.projects = names
            .into_iter()
            .map(|name| {
                let target = free_name(&name, &taken);
                let target = cx.new(|cx| InputState::new(window, cx).default_value(target));
                Project {
                    name,
                    chosen: true,
                    target,
                }
            })
            .collect();
        cx.notify();
    }

    pub fn set_path(&mut self, path: &str, window: &mut Window, cx: &mut Context<Self>) {
        let path = path.to_owned();
        self.path
            .update(cx, |input, cx| input.set_value(path, window, cx));
    }

    fn path(&self, cx: &App) -> Result<PathBuf, String> {
        let path = self.path.read(cx).value().trim().to_owned();
        match path.is_empty() {
            true => Err(tr("exchange.no_path")),
            false => Ok(path.into()),
        }
    }

    /// Reads which projects the archive holds.
    pub fn read(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let found = self
            .path(cx)
            .and_then(|path| archive::projects(&path).map_err(|error| error.to_string()));
        match found {
            Ok(names) => {
                self.message = None;
                self.list(names, window, cx);
            }
            Err(message) => {
                self.message = Some(message);
                self.list(Vec::new(), window, cx);
            }
        }
    }

    /// Does what the dialog says.
    pub fn run(&mut self, cx: &mut Context<Self>) {
        // shortcut: on the thread of the window, so that nothing else writes the state at the
        // same time; a job when projects with thousands of files make it noticeable
        let done = self.path(cx).and_then(|path| match self.what {
            What::Projects if self.import => self.import_projects(&path, cx),
            What::Projects => self.export_projects(&path),
            What::Scripts => self.scripts(&path),
            What::Settings => self.settings(&path),
        });
        self.message = Some(done.unwrap_or_else(|why| why));
        cx.notify();
    }

    fn chosen(&self) -> impl Iterator<Item = &Project> {
        self.projects.iter().filter(|project| project.chosen)
    }

    fn export_projects(&self, path: &Path) -> Result<String, String> {
        let names: Vec<String> = self.chosen().map(|p| p.name.clone()).collect();
        if names.is_empty() {
            return Err(tr("exchange.no_project"));
        }
        if path.exists() {
            return Err(format!("{} {}", tr("exchange.exists"), path.display()));
        }
        archive::export(&store(&self.data)?, &state(&self.data)?, &names, path)
            .map_err(|error| error.to_string())?;
        Ok(format!("{} {}", tr("exchange.written"), path.display()))
    }

    fn import_projects(&self, path: &Path, cx: &mut Context<Self>) -> Result<String, String> {
        let names: Vec<(String, String)> = self
            .chosen()
            .map(|p| {
                let target = p.target.read(cx).value().trim().to_owned();
                (p.name.clone(), target)
            })
            .collect();
        if names.is_empty() {
            return Err(tr("exchange.no_project"));
        }
        let targets: Vec<String> = names.iter().map(|(_, target)| target.clone()).collect();
        let mut taken = own_projects(&self.data);
        for target in &targets {
            if free_name(target, &taken) != *target {
                return Err(format!("{} {target}", tr("exchange.project_exists")));
            }
            taken.push(target.clone());
        }
        let store = store(&self.data)?;
        let unpacked = self.data.join(format!("import-{}", std::process::id()));
        let passwords = self.passwords;
        let done = archive::extract(path, &names, &unpacked)
            .map_err(|error| error.to_string())
            .and_then(|()| {
                let report = self.saved.update(cx, |saved, _| {
                    let vault = passwords.then(|| saved.vault_mut());
                    run(&store, &unpacked, vault)
                })?;
                archive::adopt_files(&store, &unpacked, &targets)
                    .map_err(|error| error.to_string())?;
                Ok(report)
            });
        // what was unpacked may hold the passwords of the archive
        let _ = std::fs::remove_dir_all(&unpacked);
        let report = done?;
        let mut lines = vec![
            format!("{}: {}", tr("import.connections"), report.imported.profiles),
            format!("{}: {}", tr("import.scripts"), report.imported.scripts),
            format!("{}: {}", tr("import.passwords"), report.passwords),
        ];
        lines.extend(report.imported.problems.into_iter().take(5));
        Ok(lines.join("\n"))
    }

    fn scripts(&self, folder: &Path) -> Result<String, String> {
        let project = self
            .projects
            .get(self.project)
            .ok_or_else(|| tr("exchange.no_project"))?;
        let copy = match self.import {
            true => archive::import_scripts,
            false => archive::export_scripts,
        };
        let (written, kept) =
            copy(&store(&self.data)?, &project.name, folder).map_err(|error| error.to_string())?;
        let mut said = format!("{}: {written}", tr("import.scripts"));
        if !kept.is_empty() {
            said = format!("{said}\n{} {}", tr("exchange.exists"), kept.join(", "));
        }
        Ok(said)
    }

    /// The settings hold no connection and no password.
    fn settings(&self, path: &Path) -> Result<String, String> {
        let data = Data::open(&self.data).map_err(|error| error.to_string())?;
        if self.import {
            let text = std::fs::read(path).map_err(|error| error.to_string())?;
            let value = serde_json::from_slice::<serde_json::Value>(&text)
                .ok()
                .filter(serde_json::Value::is_object)
                .ok_or_else(|| tr("exchange.not_settings"))?;
            data.save_values(Values::from_value(value))
                .map_err(|error| error.to_string())?;
            return Ok(tr("exchange.restart"));
        }
        if path.exists() {
            return Err(format!("{} {}", tr("exchange.exists"), path.display()));
        }
        let text = format!("{:#}\n", data.values().into_value());
        std::fs::write(path, text).map_err(|error| error.to_string())?;
        Ok(format!("{} {}", tr("exchange.written"), path.display()))
    }
}

impl Render for ExchangeDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let this = cx.entity();
        let kinds = h_flex().gap_2().children(WHAT.map(|(what, key)| {
            let button = Button::new(key).label(tr(key));
            let button = match what == self.what {
                true => button.primary(),
                false => button,
            };
            button.on_click(cx.listener(move |this, _, window, cx| {
                this.set_what(what, window, cx);
            }))
        }));
        let path_label = match self.what {
            What::Projects => "exchange.archive",
            What::Scripts => "exchange.folder",
            What::Settings => "exchange.file",
        };
        let path = h_flex()
            .gap_2()
            .child(div().flex_1().child(Input::new(&self.path)))
            .children((self.import && self.what == What::Projects).then(|| {
                Button::new("read-archive")
                    .label(tr("transfer.read"))
                    .on_click(cx.listener(|this, _, window, cx| this.read(window, cx)))
            }));
        let projects = match self.what {
            What::Settings => None,
            What::Scripts => {
                let names: Vec<String> = self.projects.iter().map(|p| p.name.clone()).collect();
                let current = names.get(self.project).cloned().unwrap_or_default();
                let pick = Button::new("script-project").label(current).dropdown_menu(
                    move |mut menu, _, _| {
                        for (at, name) in names.iter().enumerate() {
                            let this = this.clone();
                            menu = menu.item(PopupMenuItem::new(name.clone()).on_click(
                                move |_, _, cx| {
                                    this.update(cx, |this, cx| {
                                        this.project = at;
                                        cx.notify();
                                    });
                                },
                            ));
                        }
                        menu
                    },
                );
                Some(v_flex().child(pick))
            }
            What::Projects => Some(v_flex().gap_1().children(
                self.projects.iter().enumerate().map(|(at, project)| {
                    h_flex()
                        .gap_2()
                        .child(
                            Checkbox::new(("project", at))
                                .label(project.name.clone())
                                .checked(project.chosen)
                                .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                                    this.projects[at].chosen = *checked;
                                    cx.notify();
                                })),
                        )
                        .children(
                            self.import
                                .then(|| div().flex_1().child(Input::new(&project.target))),
                        )
                }),
            )),
        };
        let passwords = (self.import && self.what == What::Projects).then(|| {
            Checkbox::new("take-archive-passwords")
                .label(tr("import.consent"))
                .checked(self.passwords)
                .on_click(cx.listener(|this, checked: &bool, _, cx| {
                    this.passwords = *checked;
                    cx.notify();
                }))
        });
        let run = match self.import {
            true => "command.import",
            false => "command.export",
        };
        // the connections of other programs have their own page
        let foreign = self.import.then(|| {
            let data = self.data.clone();
            Button::new("foreign")
                .label(tr("foreign.title"))
                .on_click(move |_, window, cx| {
                    window.close_dialog(cx);
                    super::foreign_view::show(data.clone(), window, cx);
                })
        });
        v_flex()
            .gap_2()
            .child(kinds)
            .children(foreign.map(|button| h_flex().child(button)))
            .child(div().text_sm().child(tr(path_label)))
            .child(path)
            .children(projects)
            .children(passwords)
            .children(self.message.clone().map(|message| {
                v_flex().children(message.lines().map(|line| div().child(line.to_owned())))
            }))
            .child(
                h_flex()
                    .gap_2()
                    .child(div().flex_1())
                    .child(
                        Button::new("close-exchange")
                            .label(tr("import.close"))
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(
                        Button::new("run-exchange")
                            .label(tr(run))
                            .primary()
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.run(cx);
                                // the lists of connections and files are read again
                                window.refresh();
                            })),
                    ),
            )
    }
}
