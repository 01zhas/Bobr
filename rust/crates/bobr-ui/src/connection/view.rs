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

//! The connection wizard: driver files, the fields of the PostgreSQL form, a test and the buttons.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use bobr_core::credentials::Kept;
use bobr_providers::Password;
use bobr_providers::pg::{self, FieldKind};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    App, Context, Entity, EventEmitter, Global, PathPromptOptions, Task, Window, div, px,
};

use super::model::{Draft, Saved};
use crate::connection::{Java, Profile};
use crate::i18n::tr;

/// Tries to connect. It may block. [`tester`] does it with the JDBC worker.
pub type Tester = Arc<dyn Fn(Profile, Option<Password>) -> Result<(), String> + Send + Sync>;

/// Opens the connection as the window does and closes it at once.
pub fn tester(java: Java) -> Tester {
    Arc::new(move |profile, password| {
        let active = super::open(&java, &profile, password, 0)?;
        active.worker.stop(std::time::Duration::from_secs(5));
        Ok(())
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WizardEvent {
    Saved(String),
    Removed(String),
    Cancelled,
}

pub struct Wizard {
    connections: Entity<Saved>,
    draft: Draft,
    name: Entity<InputState>,
    /// By the order of the form; a choice has none.
    fields: Vec<Option<Entity<InputState>>>,
    jar: Entity<InputState>,
    java: Java,
    tester: Tester,
    /// What the last action said.
    message: Option<String>,
    failed: bool,
    /// The running test; closing the wizard drops it.
    test: Option<Task<()>>,
}

impl EventEmitter<WizardEvent> for Wizard {}

/// The saved connections of the application, kept so that a password entered for this session
/// stays known.
struct SharedSaved(Entity<Saved>);

impl Global for SharedSaved {}

/// The one [`Saved`] of the data directory `root`, with the credential store of the system.
pub fn saved(root: &Path, cx: &mut App) -> Result<Entity<Saved>, bobr_core::Error> {
    if let Some(shared) = cx.try_global::<SharedSaved>() {
        return Ok(shared.0.clone());
    }
    let saved = Saved::open(root, bobr_credentials::system_store())?;
    let saved = cx.new(|_| saved);
    cx.set_global(SharedSaved(saved.clone()));
    Ok(saved)
}

/// The saved password of a connection which the wizard stored.
pub fn password(root: &Path, id: &str, cx: &mut App) -> Option<Password> {
    let saved = saved(root, cx).ok()?;
    let saved = saved.read(cx);
    let draft = saved.draft(Some(id), "").ok()?;
    saved.target(&draft).ok()?.1
}

/// Opens the wizard in a dialog of the window: for the saved connection `id`, or for a new
/// connection of `project`.
pub fn show(root: &Path, project: &str, id: Option<&str>, window: &mut Window, cx: &mut App) {
    let drafted = saved(root, cx).and_then(|saved| {
        let draft = saved.read(cx).draft(id, project)?;
        Ok((saved, draft))
    });
    let (saved, draft) = match drafted {
        Ok(drafted) => drafted,
        Err(error) => return window.push_notification(error.to_string(), cx),
    };
    let java = Java::from_environment(root);
    let tester = tester(java.clone());
    let wizard = cx.new(|cx| Wizard::new(saved, draft, java, tester, window, cx));
    window
        .subscribe(&wizard, cx, |_, _: &WizardEvent, window, cx| {
            window.close_dialog(cx);
            // the lists of connections are read again
            window.refresh();
        })
        .detach();
    let title = match id {
        Some(_) => "navigator.edit_connection",
        None => "command.new_connection",
    };
    window.open_dialog(cx, move |dialog, _, _| {
        dialog.title(tr(title)).w(px(620.)).child(wizard.clone())
    });
}

impl Wizard {
    pub fn new(
        connections: Entity<Saved>,
        draft: Draft,
        java: Java,
        tester: Tester,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut input = |value: &str, masked: bool, hint: String| {
            let value = value.to_owned();
            cx.new(|cx| {
                InputState::new(window, cx)
                    .masked(masked)
                    .placeholder(hint)
                    .default_value(value)
            })
        };
        let name = input(&draft.name, false, String::new());
        let fields = pg::form()
            .iter()
            .map(|field| {
                let value = draft.values.get(field.id).map_or("", String::as_str);
                match field.kind {
                    FieldKind::Choice(_) => None,
                    FieldKind::Secret => {
                        // a saved password is not read back into the form
                        let hint = if draft.id.is_some() && draft.save_password {
                            tr("connection.password_saved")
                        } else {
                            String::new()
                        };
                        Some(input("", true, hint))
                    }
                    _ => Some(input(value, false, String::new())),
                }
            })
            .collect();
        let jar = input("", false, tr("connection.jar_path"));
        Self {
            connections,
            draft,
            name,
            fields,
            jar,
            java,
            tester,
            message: None,
            failed: false,
            test: None,
        }
    }

    /// The draft with what the fields hold now.
    fn filled(&self, cx: &Context<Self>) -> Draft {
        let mut draft = self.draft.clone();
        draft.name = self.name.read(cx).value().to_string();
        let mut values = BTreeMap::new();
        for (field, input) in pg::form().iter().zip(&self.fields) {
            let value = match input {
                Some(input) => input.read(cx).value().to_string(),
                None => draft.values.get(field.id).cloned().unwrap_or_default(),
            };
            values.insert(field.id.to_owned(), value);
        }
        draft.values = values;
        draft
    }

    fn say(&mut self, message: String, failed: bool, cx: &mut Context<Self>) {
        self.message = Some(message);
        self.failed = failed;
        cx.notify();
    }

    pub fn message(&self) -> Option<&str> {
        self.message.as_deref()
    }

    /// Copies a jar into the folder of the drivers, from which the worker loads them.
    pub fn add_jar(&mut self, path: String, cx: &mut Context<Self>) {
        let path = PathBuf::from(path.trim());
        let name = path.file_name().filter(|_| path.is_file());
        let Some(name) = name.filter(|_| path.extension().is_some_and(|e| e == "jar")) else {
            let message = format!("{}: {}", tr("connection.no_file"), path.display());
            return self.say(message, true, cx);
        };
        let folder = &self.java.drivers;
        let target = folder.join(name);
        if target == path {
            return;
        }
        match std::fs::create_dir_all(folder).and_then(|()| std::fs::copy(&path, &target)) {
            Ok(_) => {
                self.message = None;
                cx.notify();
            }
            Err(error) => self.say(format!("{}: {error}", target.display()), true, cx),
        }
    }

    fn browse(&mut self, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: None,
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else {
                return;
            };
            _ = this.update(cx, |this, cx| {
                for path in paths {
                    this.add_jar(path.to_string_lossy().into_owned(), cx);
                }
            });
        })
        .detach();
    }

    pub fn test(&mut self, cx: &mut Context<Self>) {
        let draft = self.filled(cx);
        let (profile, password) = match self.connections.read(cx).target(&draft) {
            Ok(target) => target,
            Err(error) => return self.say(error.to_string(), true, cx),
        };
        let tester = self.tester.clone();
        let result = cx
            .background_executor()
            .spawn(async move { tester(profile, password) });
        self.say(tr("connection.testing"), false, cx);
        self.test = Some(cx.spawn(async move |this, cx| {
            let result = result.await;
            _ = this.update(cx, |this, cx| {
                this.test = None;
                match result {
                    Ok(()) => this.say(tr("connection.connected"), false, cx),
                    Err(reason) => this.say(reason, true, cx),
                }
            });
        }));
    }

    pub fn save(&mut self, cx: &mut Context<Self>) {
        let draft = self.filled(cx);
        let saved = self.connections.update(cx, |connections, cx| {
            let saved = connections.save(&draft);
            cx.notify();
            saved
        });
        match saved {
            Ok((id, kept)) => {
                if draft.save_password && kept == Some(Kept::Session) {
                    self.say(tr("connection.password_session"), true, cx);
                    self.draft.id = Some(id.clone());
                }
                cx.emit(WizardEvent::Saved(id));
            }
            Err(error) => self.say(error.to_string(), true, cx),
        }
    }

    fn remove(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.draft.id.clone() else {
            return;
        };
        let removed = self.connections.update(cx, |connections, cx| {
            let removed = connections.remove(&id);
            cx.notify();
            removed
        });
        match removed {
            Ok(_) => cx.emit(WizardEvent::Removed(id)),
            Err(error) => self.say(error.to_string(), true, cx),
        }
    }

    fn choice(
        &self,
        id: &'static str,
        choices: &'static [&str],
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let current = self.draft.values.get(id).cloned().unwrap_or_default();
        let this = cx.entity();
        let label = if current.is_empty() {
            tr("connection.default")
        } else {
            current.clone()
        };
        Button::new(id)
            .label(label)
            .dropdown_menu(move |mut menu, _, _| {
                for value in std::iter::once(&"").chain(choices) {
                    let this = this.clone();
                    let value = (*value).to_owned();
                    let text = if value.is_empty() {
                        tr("connection.default")
                    } else {
                        value.clone()
                    };
                    menu = menu.item(PopupMenuItem::new(text).checked(value == current).on_click(
                        move |_, _, cx| {
                            this.update(cx, |this, cx| {
                                this.draft.values.insert(id.to_owned(), value.clone());
                                cx.notify();
                            });
                        },
                    ));
                }
                menu
            })
    }

    fn row(label: String, control: impl IntoElement) -> gpui_kit::Div {
        h_flex()
            .gap_2()
            .child(div().w(px(160.)).child(label))
            .child(div().flex_1().child(control))
    }
}

/// The label of a field in the chosen language; the form names it in English.
fn label(id: &str) -> String {
    tr(&format!("connection.field.{id}"))
}

impl Render for Wizard {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let driver = self
            .connections
            .read(cx)
            .drivers()
            .get(&self.draft.driver)
            .map_or_else(String::new, |driver| driver.label.clone());
        let mut form = v_flex()
            .gap_2()
            .child(Self::row(tr("connection.driver"), driver))
            .child(Self::row(tr("connection.name"), Input::new(&self.name)));
        for (field, input) in pg::form().iter().zip(&self.fields) {
            form = match (input, field.kind) {
                (Some(input), FieldKind::Secret) => form
                    .child(Self::row(label(field.id), Input::new(input).mask_toggle()))
                    .child(Self::row(
                        String::new(),
                        Checkbox::new("save-password")
                            .label(tr("connection.save_password"))
                            .checked(self.draft.save_password)
                            .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                this.draft.save_password = *checked;
                                cx.notify();
                            })),
                    )),
                (Some(input), _) => form.child(Self::row(label(field.id), Input::new(input))),
                (None, FieldKind::Choice(choices)) => form.child(Self::row(
                    label(field.id),
                    self.choice(field.id, choices, cx),
                )),
                (None, _) => form,
            };
        }
        let mut files = v_flex().gap_1();
        let folder = self.java.drivers.display().to_string();
        files = files.child(div().text_xs().child(folder));
        for jar in self.java.jars() {
            let name = Path::new(&jar).file_name().unwrap_or_default();
            files = files.child(div().text_xs().child(name.to_string_lossy().into_owned()));
        }
        files = files.child(
            h_flex()
                .gap_2()
                .child(div().flex_1().child(Input::new(&self.jar)))
                .child(
                    Button::new("add-jar")
                        .label(tr("connection.add_file"))
                        .on_click(cx.listener(|this, _, window, cx| {
                            let path = this.jar.read(cx).value().to_string();
                            this.add_jar(path, cx);
                            this.jar.update(cx, |jar, cx| jar.set_value("", window, cx));
                        })),
                )
                .child(
                    Button::new("browse-jar")
                        .label(tr("connection.browse"))
                        .on_click(cx.listener(|this, _, _, cx| this.browse(cx))),
                ),
        );
        let color = if self.failed {
            cx.theme().danger
        } else {
            cx.theme().muted_foreground
        };
        form.child(Self::row(tr("connection.files"), files))
            .children(
                self.message
                    .clone()
                    .map(|message| div().text_color(color).child(message)),
            )
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("test")
                            .label(tr("connection.test"))
                            .disabled(self.test.is_some())
                            .on_click(cx.listener(|this, _, _, cx| this.test(cx))),
                    )
                    .when(self.draft.id.is_some(), |row| {
                        row.child(
                            Button::new("remove")
                                .label(tr("connection.remove"))
                                .danger()
                                .on_click(cx.listener(|this, _, _, cx| this.remove(cx))),
                        )
                    })
                    .child(div().flex_1())
                    .child(
                        Button::new("cancel")
                            .label(tr("connection.cancel"))
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(WizardEvent::Cancelled))),
                    )
                    .child(
                        Button::new("save")
                            .label(tr("connection.save"))
                            .primary()
                            .on_click(cx.listener(|this, _, _, cx| this.save(cx))),
                    ),
            )
    }
}
