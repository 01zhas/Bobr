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

//! The dialog which asks for the workspace of DBeaver and for consent to take its passwords.

use std::path::{Path, PathBuf};

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{App, Context, Entity, PathPromptOptions, Window, div, px};

use super::import::{Report, default_workspace, run};
use super::model::Saved;
use crate::i18n::tr;
use crate::layout::data::Data;

pub struct ImportDialog {
    data: PathBuf,
    saved: Entity<Saved>,
    path: Entity<InputState>,
    passwords: bool,
    message: Option<String>,
}

/// Opens the dialog in the window. `data` is the data folder of the client.
pub fn show(data: PathBuf, window: &mut Window, cx: &mut App) {
    let saved = match super::view::saved(&data, cx) {
        Ok(saved) => saved,
        Err(error) => return window.push_notification(error.to_string(), cx),
    };
    let dialog = cx.new(|cx| ImportDialog::new(data, saved, window, cx));
    window.open_dialog(cx, move |frame, _, _| {
        frame
            .title(tr("command.import_workspace"))
            .w(px(620.))
            .child(dialog.clone())
    });
}

fn summary(report: &Report) -> String {
    let mut lines = vec![
        format!("{}: {}", tr("import.connections"), report.imported.profiles),
        format!("{}: {}", tr("import.scripts"), report.imported.scripts),
        format!("{}: {}", tr("import.passwords"), report.passwords),
    ];
    if report.session_only > 0 {
        lines.push(tr("connection.password_session"));
    }
    lines.extend(report.imported.problems.iter().take(5).cloned());
    lines.join("\n")
}

impl ImportDialog {
    pub fn new(
        data: PathBuf,
        saved: Entity<Saved>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let found = default_workspace().filter(|path| path.is_dir());
        let found = found.map_or_else(String::new, |path| path.display().to_string());
        let path = cx.new(|cx| InputState::new(window, cx).default_value(found));
        Self {
            data,
            saved,
            path,
            passwords: false,
            message: None,
        }
    }

    pub fn message(&self) -> Option<&str> {
        self.message.as_deref()
    }

    /// Imports the workspace at `path`, with its passwords when `passwords` is set.
    pub fn import(&mut self, path: PathBuf, passwords: bool, cx: &mut Context<Self>) {
        let store = bobr_workspace::Store::open(self.data.join("workspace"));
        // shortcut: on the thread of the window, so that nothing else writes the state at the
        // same time; a job when workspaces with thousands of files make it noticeable
        let done = store.map_err(|error| error.to_string()).and_then(|store| {
            self.saved.update(cx, |saved, _| {
                let vault = passwords.then(|| saved.vault_mut());
                run(&store, &path, vault)
            })
        });
        self.message = Some(match done {
            Ok(report) => match self.preferences(&path) {
                Ok(count) => format!(
                    "{}\n{}: {count}",
                    summary(&report),
                    tr("import.preferences")
                ),
                Err(error) => format!("{}\n{error}", summary(&report)),
            },
            Err(error) => error,
        });
        cx.notify();
    }

    /// Takes over the preferences of the workspace and returns how many were read.
    fn preferences(&self, workspace: &Path) -> Result<usize, bobr_workspace::Error> {
        let data = Data::open(&self.data)?;
        let mut values = data.values();
        let count = crate::settings::import::preferences(workspace, &mut values);
        data.save_values(values)?;
        Ok(count)
    }

    fn browse(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: None,
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else {
                return;
            };
            _ = this.update_in(cx, |this, window, cx| {
                if let Some(path) = paths.first() {
                    let path = path.display().to_string();
                    this.path
                        .update(cx, |input, cx| input.set_value(path, window, cx));
                }
            });
        })
        .detach();
    }
}

impl Render for ImportDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .gap_2()
            .child(div().child(tr("import.workspace")))
            .child(
                h_flex()
                    .gap_2()
                    .child(div().flex_1().child(Input::new(&self.path)))
                    .child(
                        Button::new("browse-workspace")
                            .label(tr("connection.browse"))
                            .on_click(cx.listener(|this, _, window, cx| this.browse(window, cx))),
                    ),
            )
            .child(
                Checkbox::new("take-passwords")
                    .label(tr("import.consent"))
                    .checked(self.passwords)
                    .on_click(cx.listener(|this, checked: &bool, _, cx| {
                        this.passwords = *checked;
                        cx.notify();
                    })),
            )
            .children(self.message.clone().map(|message| {
                v_flex().children(message.lines().map(|line| div().child(line.to_owned())))
            }))
            .child(
                h_flex()
                    .gap_2()
                    .child(div().flex_1())
                    .child(
                        Button::new("close-import")
                            .label(tr("import.close"))
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(
                        Button::new("run-import")
                            .label(tr("import.run"))
                            .primary()
                            .on_click(cx.listener(|this, _, window, cx| {
                                let path = this.path.read(cx).value().trim().to_owned();
                                this.import(path.into(), this.passwords, cx);
                                // the lists of connections and files are read again
                                window.refresh();
                            })),
                    ),
            )
    }
}
