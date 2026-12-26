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
use gpui_kit::component::input::{Input, InputState, Textarea, TextareaState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::tab::{Tab, TabBar};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    App, Context, Entity, EventEmitter, Global, PathPromptOptions, Task, Window, div, px,
};

use super::model::network_profiles;
use super::model::{Draft, NETWORK_PROFILE, NETWORK_SECRETS, PROPERTIES, Saved};
use super::network::Offer;
use crate::connection::Network;
use crate::connection::{Java, Profile, Refusal};
use crate::i18n::tr;
use crate::policy::Policy;
use serde_json::Value;

/// Tries to connect. It may block. [`tester`] does it with the JDBC worker.
pub type Tester = Arc<dyn Fn(Profile, Option<Password>) -> Result<(), Refusal> + Send + Sync>;

const TABS: [&str; 6] = [
    "connection.tab.main",
    "connection.tab.ssh",
    "connection.tab.proxy",
    "connection.tab.properties",
    "connection.tab.behavior",
    "connection.tab.commands",
];
/// The commands of the connection events, in the order they run.
const COMMAND_FIELDS: &[&str] = &[
    "behavior.command.BEFORE_CONNECT",
    "behavior.command.AFTER_CONNECT",
    "behavior.command.BEFORE_DISCONNECT",
    "behavior.command.AFTER_DISCONNECT",
];
/// The text fields of the connection tab.
const BEHAVIOR_FIELDS: &[&str] = &[
    "behavior.defaultSchema",
    "behavior.keepAlive",
    "behavior.closeIdle",
];
/// The `authType` values of the SSH handler of DBeaver.
const AUTH_TYPES: &[&str] = &["PASSWORD", "PUBLIC_KEY", "AGENT"];
/// The text fields of the SSH and proxy tabs.
const SSH_FIELDS: &[&str] = &[
    "ssh.host",
    "ssh.port",
    "ssh.user",
    "ssh.password",
    "ssh.keyPath",
];
const PROXY_FIELDS: &[&str] = &[
    "proxy.socks-host",
    "proxy.socks-port",
    "proxy.user",
    "proxy.password",
];

/// Opens the connection as the window does and closes it at once.
pub fn tester(java: Java) -> Tester {
    Arc::new(move |profile, password| {
        let active = super::dial(&java, &profile, password, 0)?;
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
    /// The network profiles of the project, which a connection can use instead of its own.
    shared: BTreeMap<String, Value>,
    name: Entity<InputState>,
    /// By the order of the form; a choice has none.
    fields: Vec<Option<Entity<InputState>>>,
    jar: Entity<InputState>,
    /// The inputs of the other tabs, by their draft key.
    others: BTreeMap<&'static str, Entity<InputState>>,
    /// The driver properties, one `name=value` a line.
    properties: Entity<TextareaState>,
    /// The bootstrap statements, one a line.
    queries: Entity<TextareaState>,
    tab: usize,
    /// An unknown SSH server key which the last test met.
    host_key: Option<Box<Offer>>,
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

/// Gives a profile the saved passwords of its tunnel and proxy, before it is connected.
pub fn unlock(root: &Path, profile: &mut Profile, cx: &mut App) {
    if let Ok(saved) = saved(root, cx) {
        saved.read(cx).unlock(profile);
    }
}

/// The saved password of a connection which the wizard stored.
pub fn password(root: &Path, id: &str, cx: &mut App) -> Option<Password> {
    saved(root, cx).ok()?.read(cx).password(id)
}

/// Opens the wizard in a dialog of the window: for the saved connection `id`, or for a new
/// connection of `project`.
pub fn show(root: &Path, project: &str, id: Option<&str>, window: &mut Window, cx: &mut App) {
    let drafted = saved(root, cx).and_then(|saved| {
        let draft = saved.read(cx).draft(id, project)?;
        Ok((saved, draft))
    });
    match drafted {
        Ok((saved, draft)) => open(root, saved, draft, window, cx),
        Err(error) => window.push_notification(error.to_string(), cx),
    }
}

/// Opens the wizard with a draft which is filled already.
pub(super) fn open(
    root: &Path,
    saved: Entity<Saved>,
    draft: Draft,
    window: &mut Window,
    cx: &mut App,
) {
    let title_id = draft.id.clone();
    let java = Java::from_environment(root);
    saved.update(cx, |saved, _| saved.read_drivers(&java.drivers));
    let tester = tester(java.clone());
    let shared = network_profiles(root, &draft.project);
    let restricted = Policy::of(cx).credentials;
    let wizard = cx.new(|cx| Wizard::new(saved, draft, java, tester, window, cx));
    wizard.update(cx, |wizard, _| {
        wizard.shared = shared;
        if restricted {
            wizard.draft.restricted = true;
            wizard.draft.save_password = false;
        }
    });
    window
        .subscribe(&wizard, cx, |_, _: &WizardEvent, window, cx| {
            window.close_dialog(cx);
            // the lists of connections are read again
            window.refresh();
        })
        .detach();
    let title = match title_id {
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
                        // a new connection may bring one from a typed address
                        let typed = if draft.id.is_none() { value } else { "" };
                        Some(input(typed, true, hint))
                    }
                    _ => Some(input(value, false, String::new())),
                }
            })
            .collect();
        let jar = input("", false, tr("connection.jar_path"));
        let mut others = BTreeMap::new();
        for &key in SSH_FIELDS
            .iter()
            .chain(PROXY_FIELDS)
            .chain(BEHAVIOR_FIELDS)
            .chain(COMMAND_FIELDS)
        {
            let secret = NETWORK_SECRETS.contains(&key);
            let value = draft.values.get(key).map_or("", String::as_str);
            let hint = if secret && draft.id.is_some() {
                tr("connection.password_saved")
            } else {
                String::new()
            };
            others.insert(key, input(value, secret, hint));
        }
        let text = draft.values.get(PROPERTIES).cloned().unwrap_or_default();
        let properties = cx.new(|cx| {
            TextareaState::new(window, cx)
                .rows(8)
                .placeholder("name=value")
                .default_value(text)
        });
        let text = draft.values.get("behavior.query").cloned();
        let queries = cx.new(|cx| {
            TextareaState::new(window, cx)
                .rows(4)
                .default_value(text.unwrap_or_default())
        });
        Self {
            connections,
            draft,
            shared: BTreeMap::new(),
            name,
            fields,
            jar,
            others,
            properties,
            queries,
            tab: 0,
            host_key: None,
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
        let mut values = draft.values.clone();
        for (key, input) in &self.others {
            values.insert((*key).to_owned(), input.read(cx).value().to_string());
        }
        let text = self.properties.read(cx).value().to_string();
        values.insert(PROPERTIES.to_owned(), text);
        let text = self.queries.read(cx).value().to_string();
        values.insert("behavior.query".to_owned(), text);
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
        let (mut profile, password) = match self.connections.read(cx).target(&draft) {
            Ok(target) => target,
            Err(error) => return self.say(error.to_string(), true, cx),
        };
        let chosen = draft.values.get(NETWORK_PROFILE);
        if let Some((name, shared)) = chosen.and_then(|name| self.shared.get_key_value(name)) {
            let saved = self.connections.read(cx);
            profile.network = Network::read(shared);
            for (hop, secret) in [&mut profile.network.ssh, &mut profile.network.proxy]
                .into_iter()
                .zip(NETWORK_SECRETS)
            {
                if let Some(hop) = hop {
                    hop.password = saved.shared_secret(name, secret);
                }
            }
        }
        let tester = self.tester.clone();
        let result = cx
            .background_executor()
            .spawn(async move { tester(profile, password) });
        self.say(tr("connection.testing"), false, cx);
        self.host_key = None;
        self.test = Some(cx.spawn(async move |this, cx| {
            let result = result.await;
            _ = this.update(cx, |this, cx| {
                this.test = None;
                match result {
                    Ok(()) => this.say(tr("connection.connected"), false, cx),
                    Err(refusal) => {
                        this.host_key = refusal.host_key;
                        this.say(refusal.message, true, cx);
                    }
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

    /// Adds the unknown SSH server key to `known_hosts` and tries again.
    pub fn trust(&mut self, cx: &mut Context<Self>) {
        let Some(offer) = self.host_key.take() else {
            return;
        };
        match offer.accept() {
            Ok(()) => self.test(cx),
            Err(error) => self.say(error, true, cx),
        }
    }

    /// The tab of the dialog, by the order of [`TABS`].
    pub fn show_tab(&mut self, tab: usize, cx: &mut Context<Self>) {
        self.tab = tab;
        cx.notify();
    }

    fn check(&self, key: &'static str, label: &str, cx: &Context<Self>) -> Checkbox {
        let checked = self.draft.values.get(key).is_some_and(|v| v == "true");
        Checkbox::new(key)
            .label(tr(label))
            .checked(checked)
            .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                let value = if *checked { "true" } else { "" };
                this.draft.values.insert(key.to_owned(), value.to_owned());
                cx.notify();
            }))
    }

    fn text_row(&self, key: &str) -> gpui_kit::Div {
        let input = Input::new(&self.others[key]);
        let input = if NETWORK_SECRETS.contains(&key) {
            input.mask_toggle()
        } else {
            input
        };
        Self::row(label(key), input)
    }

    fn network_tab(&self, cx: &Context<Self>) -> gpui_kit::Div {
        if self.tab == 4 {
            return self.behavior_tab(cx);
        }
        if self.tab == 5 {
            let mut form = v_flex()
                .gap_2()
                .child(div().text_xs().child(tr("connection.commands_hint")));
            for &key in COMMAND_FIELDS {
                form = form.child(self.text_row(key));
            }
            return form.child(self.check("behavior.commandWait", "connection.command_wait", cx));
        }
        if self.tab == 3 {
            return v_flex()
                .gap_2()
                .child(div().text_xs().child(tr("connection.properties_hint")))
                .child(Textarea::new(&self.properties).h(px(180.)));
        }
        let (check, keys) = match self.tab {
            1 => (("ssh.enabled", "connection.use_ssh"), SSH_FIELDS),
            _ => (("proxy.enabled", "connection.use_proxy"), PROXY_FIELDS),
        };
        let mut form = v_flex().gap_2().children(self.profile_choice(cx));
        // a shared profile brings its own tunnel and proxy
        if self
            .draft
            .values
            .get(NETWORK_PROFILE)
            .is_some_and(|v| !v.is_empty())
        {
            return form.child(div().text_xs().child(tr("connection.profile_hint")));
        }
        form = form.child(self.check(check.0, check.1, cx));
        for &key in keys {
            if key == "ssh.password" {
                form = form.child(Self::row(
                    label("ssh.authType"),
                    self.choice("ssh.authType", AUTH_TYPES, false, cx),
                ));
            }
            form = form.child(self.text_row(key));
        }
        form
    }

    fn behavior_tab(&self, cx: &Context<Self>) -> gpui_kit::Div {
        let mut form = v_flex()
            .gap_2()
            .child(Self::row(
                label("behavior.type"),
                self.choice("behavior.type", &["dev", "test", "prod"], true, cx),
            ))
            .child(self.check("behavior.read-only", "connection.read_only", cx))
            .child(self.check("behavior.showSystem", "connection.show_system", cx))
            .child(self.check("behavior.simpleView", "connection.simple_view", cx))
            .child(Self::row(
                label("behavior.autocommit"),
                self.choice("behavior.autocommit", &["true", "false"], true, cx),
            ));
        for &key in BEHAVIOR_FIELDS {
            form = form.child(self.text_row(key));
        }
        form.child(div().text_xs().child(tr("connection.queries_hint")))
            .child(Textarea::new(&self.queries).h(px(100.)))
            .child(self.check("behavior.ignoreErrors", "connection.ignore_errors", cx))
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

    /// The network profile of the connection, when the project has any.
    fn profile_choice(&self, cx: &Context<Self>) -> Option<gpui_kit::Div> {
        let current = self.draft.values.get(NETWORK_PROFILE).cloned();
        let current = current.unwrap_or_default();
        if self.shared.is_empty() && current.is_empty() {
            return None;
        }
        let none = tr("connection.no_profile");
        let label = if current.is_empty() {
            none.clone()
        } else {
            current.clone()
        };
        let names: Vec<String> = std::iter::once(String::new())
            .chain(self.shared.keys().cloned())
            .collect();
        let this = cx.entity();
        let button =
            Button::new("network-profile")
                .label(label)
                .dropdown_menu(move |mut menu, _, _| {
                    for name in &names {
                        let (this, name) = (this.clone(), name.clone());
                        let shown = if name.is_empty() {
                            none.clone()
                        } else {
                            name.clone()
                        };
                        menu =
                            menu.item(PopupMenuItem::new(shown).checked(name == current).on_click(
                                move |_, _, cx| {
                                    this.update(cx, |this, cx| {
                                        let values = &mut this.draft.values;
                                        values.insert(NETWORK_PROFILE.to_owned(), name.clone());
                                        cx.notify();
                                    });
                                },
                            ));
                    }
                    menu
                });
        Some(Self::row(tr("connection.network_profile"), button))
    }

    /// The name of the driver, or the list of them when the user has own ones.
    fn driver_choice(&self, label: String, cx: &Context<Self>) -> gpui_kit::AnyElement {
        let drivers: Vec<(String, String)> = self
            .connections
            .read(cx)
            .drivers()
            .iter()
            .map(|driver| (driver.id.clone(), driver.label.clone()))
            .collect();
        if drivers.len() < 2 {
            return label.into_any_element();
        }
        let (this, current) = (cx.entity(), self.draft.driver.clone());
        Button::new("driver")
            .label(label)
            .dropdown_menu(move |mut menu, _, _| {
                for (id, name) in &drivers {
                    let (this, id) = (this.clone(), id.clone());
                    menu = menu.item(
                        PopupMenuItem::new(name.clone())
                            .checked(id == current)
                            .on_click(move |_, _, cx| {
                                this.update(cx, |this, cx| {
                                    this.draft.driver = id.clone();
                                    cx.notify();
                                });
                            }),
                    );
                }
                menu
            })
            .into_any_element()
    }

    fn choice(
        &self,
        id: &'static str,
        choices: &'static [&str],
        // whether "not given" is one of them
        or_default: bool,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let current = self.draft.values.get(id).cloned().unwrap_or_default();
        let this = cx.entity();
        // the values of DBeaver get names; those of the driver are shown as they are
        let name = move |value: &str| match value {
            "" => tr("connection.default"),
            "PASSWORD" | "PUBLIC_KEY" | "AGENT" => tr(&format!("connection.auth.{value}")),
            "dev" | "test" | "prod" if id == "behavior.type" => {
                tr(&format!("connection.type.{value}"))
            }
            "true" | "false" if id == "behavior.autocommit" => {
                tr(&format!("connection.autocommit.{value}"))
            }
            _ => value.to_owned(),
        };
        let label = name(&current);
        Button::new(id)
            .label(label)
            .dropdown_menu(move |mut menu, _, _| {
                for value in or_default.then_some(&"").into_iter().chain(choices) {
                    let this = this.clone();
                    let value = (*value).to_owned();
                    let text = name(&value);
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
        let tabs = TabBar::new("tabs")
            .selected_index(self.tab)
            .children(TABS.map(|label| Tab::new().label(tr(label))))
            .on_click(cx.listener(|this, index: &usize, _, cx| this.show_tab(*index, cx)));
        let mut form = v_flex()
            .gap_2()
            .child(Self::row(
                tr("connection.driver"),
                self.driver_choice(driver, cx),
            ))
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
                            .disabled(self.draft.restricted)
                            .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                this.draft.save_password = *checked;
                                cx.notify();
                            })),
                    )),
                (Some(input), _) => form.child(Self::row(label(field.id), Input::new(input))),
                (None, FieldKind::Choice(choices)) => form.child(Self::row(
                    label(field.id),
                    self.choice(field.id, choices, true, cx),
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
        let form = form.child(Self::row(tr("connection.files"), files));
        let page = match self.tab {
            0 => form,
            _ => self.network_tab(cx),
        };
        v_flex()
            .gap_2()
            .child(tabs)
            .child(page)
            .children(
                self.message
                    .clone()
                    .map(|message| div().text_color(color).child(message)),
            )
            .children(self.host_key.as_ref().map(|offer| {
                let text = format!("{}: {}", offer.server, offer.fingerprint);
                h_flex().gap_2().child(div().text_xs().child(text)).child(
                    Button::new("trust")
                        .label(tr("connection.trust"))
                        .on_click(cx.listener(|this, _, _, cx| this.trust(cx))),
                )
            }))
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
