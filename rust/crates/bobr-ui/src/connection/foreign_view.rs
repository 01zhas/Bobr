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

//! Taking over the connections of another program. Its passwords are taken only when the user
//! agrees, and go where a typed password goes.

use std::path::PathBuf;

use bobr_workspace::foreign::{self, Found, Left, SOURCES, Source};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputState, Textarea, TextareaState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::{Disableable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{App, Context, Entity, PathPromptOptions, Window, div, px};

use super::model::{Draft, PROPERTIES, Saved};
use crate::i18n::tr;
use crate::layout::data::{DEFAULT_PROJECT, Data};

pub struct ForeignDialog {
    data: PathBuf,
    saved: Entity<Saved>,
    source: Source,
    path: Entity<InputState>,
    /// Text copied from a JetBrains IDE, which replaces the path.
    pasted: Entity<TextareaState>,
    folder: Entity<InputState>,
    /// The encoding of a file of one of the formats which have it.
    encoding: Entity<InputState>,
    /// What was read, and whether it is to be taken.
    found: Vec<(Found, bool)>,
    passwords: bool,
    message: Option<String>,
}

/// Opens the dialog in the window. `data` is the data folder of the client.
pub fn show(data: PathBuf, window: &mut Window, cx: &mut App) {
    let saved = match super::view::saved(&data, cx) {
        Ok(saved) => saved,
        Err(error) => return window.push_notification(error.to_string(), cx),
    };
    let dialog = cx.new(|cx| ForeignDialog::new(data, saved, window, cx));
    window.open_dialog(cx, move |frame, _, _| {
        frame
            .title(tr("foreign.title"))
            .w(px(720.))
            .child(dialog.clone())
    });
}

/// `name`, or `name 2` and so on when a connection of the project is called so.
fn free_name(name: &str, taken: &[String]) -> String {
    let mut found = name.to_owned();
    let mut number = 1;
    while taken.contains(&found) {
        number += 1;
        found = format!("{name} {number}");
    }
    found
}

/// Fills the draft of a new connection with what was found. What the program did not say stays
/// empty, not at the default of the form.
fn fill(draft: &mut Draft, found: &Found, passwords: bool) {
    let mut set = |id: &str, value: &str| {
        draft.values.insert(id.to_owned(), value.to_owned());
    };
    set("host", &found.host);
    set("port", &found.port);
    set("database", &found.database);
    set("user", &found.user);
    let mut properties = Vec::new();
    for (name, value) in &found.properties {
        match name.as_str() {
            "sslmode" | "sslrootcert" | "sslcert" | "sslkey" => set(name, value),
            // a line of the field is one property
            _ if value.contains('\n') => {}
            _ => properties.push(format!("{name}={value}")),
        }
    }
    set(PROPERTIES, &properties.join("\n"));
    if let Some(ssh) = &found.ssh {
        set("ssh.enabled", "true");
        set("ssh.host", &ssh.host);
        set("ssh.user", &ssh.user);
        set("ssh.authType", ssh.auth);
        set("ssh.keyPath", &ssh.key);
        if !ssh.port.is_empty() {
            set("ssh.port", &ssh.port);
        }
    }
    let password = found.password.as_ref().filter(|_| passwords);
    if let Some(password) = password {
        set("password", password.expose());
    }
    draft.name = found.name.clone();
    draft.save_password = password.is_some();
}

impl ForeignDialog {
    pub fn new(
        data: PathBuf,
        saved: Entity<Saved>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut dialog = Self {
            data,
            saved,
            source: Source::PgAdmin,
            path: cx.new(|cx| InputState::new(window, cx)),
            pasted: cx.new(|cx| TextareaState::new(window, cx)),
            folder: cx.new(|cx| InputState::new(window, cx)),
            encoding: cx.new(|cx| InputState::new(window, cx).default_value("UTF-8")),
            found: Vec::new(),
            passwords: false,
            message: None,
        };
        dialog.set_source(Source::PgAdmin, window, cx);
        dialog
    }

    pub fn message(&self) -> Option<&str> {
        self.message.as_deref()
    }

    /// The names of what was read, with why one cannot be taken.
    pub fn found(&self) -> impl Iterator<Item = (&str, Option<Left>)> {
        self.found
            .iter()
            .map(|(found, _)| (found.name.as_str(), found.left))
    }

    pub fn set_source(&mut self, source: Source, window: &mut Window, cx: &mut Context<Self>) {
        self.source = source;
        self.found.clear();
        self.message = None;
        let home = std::env::home_dir().unwrap_or_default();
        let known = foreign::default_path(source, &home);
        let known = known.map_or_else(String::new, |path| path.display().to_string());
        self.set_path(&known, window, cx);
    }

    pub fn set_path(&mut self, path: &str, window: &mut Window, cx: &mut Context<Self>) {
        let path = path.to_owned();
        self.path
            .update(cx, |input, cx| input.set_value(path, window, cx));
        cx.notify();
    }

    pub fn read(&mut self, cx: &mut Context<Self>) {
        let pasted = self.pasted.read(cx).value();
        let path = self.path.read(cx).value().trim().to_owned();
        let home = std::env::home_dir().unwrap_or_default();
        let read = match () {
            _ if self.source == Source::DataGrip && !pasted.trim().is_empty() => {
                foreign::read_pasted(&pasted)
            }
            _ if path.is_empty() => {
                self.message = Some(tr("exchange.no_path"));
                return cx.notify();
            }
            _ => {
                let encoding = self.encoding.read(cx).value();
                foreign::read(self.source, path.as_ref(), &home, &encoding)
            }
        };
        self.found.clear();
        self.message = match read {
            Ok(found) => {
                let none = found.is_empty().then(|| tr("foreign.none"));
                let found = found.into_iter();
                self.found = found
                    .map(|found| {
                        let take = found.left.is_none();
                        (found, take)
                    })
                    .collect();
                none
            }
            Err(error) => Some(error.to_string()),
        };
        cx.notify();
    }

    pub fn set_passwords(&mut self, take: bool, cx: &mut Context<Self>) {
        self.passwords = take;
        cx.notify();
    }

    /// Saves the chosen connections in the current project.
    pub fn import(&mut self, cx: &mut Context<Self>) {
        let project = Data::open(&self.data)
            .ok()
            .and_then(|data| data.default_project())
            .unwrap_or_else(|| DEFAULT_PROJECT.to_owned());
        let folder = self.folder.read(cx).value().trim().to_owned();
        let passwords = self.passwords;
        let found = &self.found;
        let (count, problems) = self.saved.update(cx, |saved, cx| {
            let mut taken: Vec<String> = saved
                .iter()
                .filter(|(_, profile)| profile.project == project)
                .map(|(_, profile)| profile.name.clone())
                .collect();
            let (mut count, mut problems) = (0, Vec::new());
            for (found, _) in found.iter().filter(|(_, take)| *take) {
                let done = saved.draft(None, &project).and_then(|mut draft| {
                    fill(&mut draft, found, passwords);
                    draft.name = free_name(&found.name, &taken);
                    taken.push(draft.name.clone());
                    let (id, kept) = saved.save(&draft)?;
                    if !folder.is_empty() {
                        saved.move_connection(&id, &folder)?;
                    }
                    Ok(kept)
                });
                match done {
                    Ok(kept) => {
                        count += 1;
                        if kept == Some(bobr_core::credentials::Kept::Session) && passwords {
                            problems.push(tr("connection.password_session"));
                        }
                    }
                    Err(error) => problems.push(format!("{}: {error}", found.name)),
                }
            }
            cx.notify();
            (count, problems)
        });
        let mut lines = vec![format!("{}: {count}", tr("import.connections"))];
        lines.extend(problems.into_iter().take(5));
        self.message = Some(lines.join("\n"));
        // a second click would save them once more
        self.found.clear();
        cx.notify();
    }

    fn browse(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let folders = matches!(
            self.source,
            Source::DataGrip | Source::DbVisualizer | Source::Squirrel
        );
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: !folders,
            directories: folders,
            multiple: false,
            prompt: None,
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else {
                return;
            };
            _ = this.update_in(cx, |this, window, cx| {
                if let Some(path) = paths.first() {
                    this.set_path(&path.display().to_string(), window, cx);
                }
            });
        })
        .detach();
    }
}

impl Render for ForeignDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let this = cx.entity();
        let current = SOURCES.iter().find(|(source, _)| *source == self.source);
        let source = Button::new("foreign-source")
            .label(current.map_or("", |(_, name)| name))
            .dropdown_menu(move |mut menu, _, _| {
                for (source, name) in SOURCES {
                    let this = this.clone();
                    menu = menu.item(PopupMenuItem::new(name).on_click(move |_, window, cx| {
                        this.update(cx, |this, cx| this.set_source(source, window, cx));
                    }));
                }
                menu
            });
        let path = h_flex()
            .gap_2()
            .child(div().flex_1().child(Input::new(&self.path)))
            .child(
                Button::new("foreign-browse")
                    .label(tr("connection.browse"))
                    .on_click(cx.listener(|this, _, window, cx| this.browse(window, cx))),
            )
            .child(
                Button::new("foreign-read")
                    .label(tr("transfer.read"))
                    .on_click(cx.listener(|this, _, _, cx| this.read(cx))),
            );
        let pasted = (self.source == Source::DataGrip).then(|| {
            v_flex()
                .gap_1()
                .child(div().text_sm().child(tr("foreign.paste")))
                .child(div().h(px(80.)).child(Textarea::new(&self.pasted)))
        });
        let encoding = foreign::has_encoding(self.source).then(|| {
            h_flex()
                .gap_2()
                .child(div().text_sm().child(tr("foreign.encoding")))
                .child(div().w(px(160.)).child(Input::new(&self.encoding)))
        });
        let list = v_flex()
            .id("foreign-found")
            .max_h(px(260.))
            .overflow_y_scroll()
            .gap_1()
            .children(self.found.iter().enumerate().map(|(at, (found, take))| {
                let server = match found.host.is_empty() {
                    true => found.url.clone(),
                    false => format!("{}:{} {}", found.host, found.port, found.database),
                };
                let left = found.left.map(|left| match left {
                    Left::Database => tr("foreign.other_database"),
                    Left::Address => tr("foreign.address"),
                });
                let label = [Some(found.name.clone()), Some(found.driver.clone())];
                let label = label.into_iter().chain([Some(server), left]).flatten();
                let label: Vec<String> = label.filter(|part| !part.is_empty()).collect();
                Checkbox::new(("foreign", at))
                    .label(label.join(" · "))
                    .checked(*take)
                    .disabled(found.left.is_some())
                    .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                        this.found[at].1 = *checked;
                        cx.notify();
                    }))
            }));
        let consent = Checkbox::new("foreign-passwords")
            .label(tr("import.consent"))
            .checked(self.passwords)
            .on_click(cx.listener(|this, checked: &bool, _, cx| {
                this.set_passwords(*checked, cx);
            }));
        let none = !self.found.iter().any(|(_, take)| *take);
        v_flex()
            .gap_2()
            .child(h_flex().child(source))
            .child(path)
            .children(pasted)
            .children(encoding)
            .child(list)
            .child(div().text_sm().child(tr("foreign.folder")))
            .child(Input::new(&self.folder))
            .child(consent)
            .children(self.message.clone().map(|message| {
                v_flex().children(message.lines().map(|line| div().child(line.to_owned())))
            }))
            .child(
                h_flex()
                    .gap_2()
                    .child(div().flex_1())
                    .child(
                        Button::new("close-foreign")
                            .label(tr("import.close"))
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(
                        Button::new("run-foreign")
                            .label(tr("command.import"))
                            .primary()
                            .disabled(none)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.import(cx);
                                window.refresh();
                            })),
                    ),
            )
    }
}
