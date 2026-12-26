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

//! What a command line asks of the window, at its start or later from another start.

use futures_channel::mpsc::UnboundedReceiver;
use futures_util::StreamExt as _;

use super::*;
use crate::connection;
use crate::instance::Command;

/// The parts of a `-con` specification which only say what to do with the connection, or how the
/// navigator of DBeaver shows it.
const ACTIONS: [&str; 12] = [
    "connect",
    "openConsole",
    "create",
    "save",
    "savePassword",
    "folder",
    "autoCommit",
    "showSystemObjects",
    "showUtilityObjects",
    "showOnlyEntities",
    "hideFolders",
    "hideSchemas",
];

/// A specification apart: what to find a saved connection by, what to do with it, and what
/// describes a connection which is not saved.
struct Spec {
    saved: Vec<String>,
    connect: bool,
    console: bool,
    create: bool,
    described: String,
}

fn parse(spec: &str) -> Spec {
    let mut found = Spec {
        saved: Vec::new(),
        connect: true,
        console: false,
        create: true,
        described: String::new(),
    };
    if !spec.contains('=') {
        found.saved.push(spec.to_owned());
        return found;
    }
    let mut rest = Vec::new();
    for part in spec.split('|') {
        let (key, value) = part.split_once('=').unwrap_or((part, ""));
        let yes = value.eq_ignore_ascii_case("true");
        match key {
            "id" | "name" => found.saved.push(value.to_owned()),
            "connect" => found.connect = yes,
            "openConsole" => found.console = yes,
            "create" => found.create = yes,
            _ if ACTIONS.contains(&key) => {}
            _ => rest.push(part),
        }
    }
    found.described = rest.join("|");
    found
}

impl MainWindow {
    /// Does the commands of later starts, one after another.
    pub fn listen(
        &mut self,
        mut commands: UnboundedReceiver<Command>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.spawn_in(window, async move |this, cx| {
            while let Some(command) = commands.next().await {
                let done = this.update_in(cx, |this, window, cx| {
                    this.run_command(command, window, cx);
                    window.activate_window();
                    cx.activate(true);
                });
                if done.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    /// Opens the files and then the connections, so that the files get the connection.
    pub fn run_command(&mut self, command: Command, window: &mut Window, cx: &mut Context<Self>) {
        if command.close_tabs {
            self.close_many(None, window, cx);
        }
        if command.disconnect_all {
            let open: Vec<_> = connection::global(cx).read(cx).all().to_vec();
            for active in open {
                self.close_connection(active, window, cx);
            }
        }
        for file in command.files {
            self.open_file(file, window, cx);
        }
        for spec in &command.connections {
            self.connect_specified(spec, window, cx);
        }
        if command.stop {
            cx.quit();
        }
    }

    fn connect_specified(&mut self, spec: &str, window: &mut Window, cx: &mut Context<Self>) {
        let spec = parse(spec);
        let project = Self::current_project(cx);
        let mut profiles = Self::data(cx).profiles();
        // the current project first, as DBeaver looks only there
        profiles.sort_by_key(|p| p.project != project);
        let saved = spec.saved.iter().find_map(|key| {
            let found = profiles.iter().find(|p| p.id == *key || p.name == *key);
            found.cloned()
        });
        let profile = match saved {
            Some(mut profile) => {
                // what the specification says replaces what is saved, for this time
                for part in spec.described.split('|') {
                    match part.split_once('=') {
                        Some(("database", value)) if !value.is_empty() => {
                            profile.settings.database = Some(value.to_owned());
                        }
                        Some(("user", value)) if !value.is_empty() => {
                            profile.settings.user = Some(value.to_owned());
                        }
                        _ => {}
                    }
                }
                profile
            }
            None => {
                let described = match spec.create && !spec.described.is_empty() {
                    true => crate::cli::specified(&spec.described),
                    false => Err(tr("command_line.not_found")),
                };
                match described {
                    Ok(mut profile) => {
                        profile.project = project;
                        profile.id = format!("command-line-{}", Data::buffer_id());
                        if let Some(name) = spec.saved.last() {
                            profile.name = name.clone();
                        }
                        profile
                    }
                    Err(why) => return self.report(why, window, cx),
                }
            }
        };
        if spec.console {
            window.dispatch_action(Box::new(NewScript), cx);
        }
        if spec.connect {
            self.connect_profile(profile, window, cx);
        }
    }
}
