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

//! Preferences, the first start and the commands of the Help menu.

use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{Context, SharedString, Window, div, px};

use super::MainWindow;
use crate::diagnostics;
use crate::i18n::tr;
use crate::layout::commands::{
    About, DeveloperInfo, DriverManager, ExportDiagnostics, ImportWorkspace, Preferences,
};
use crate::layout::data::DEFAULT_PROJECT;
use crate::layout::panels::Source;
use crate::settings::model::{DEVELOPER, Scope};
use crate::settings::view::{Applied, SettingsView};

/// The script of the sample project; it needs no tables.
const SAMPLE: &str = if cfg!(target_os = "macos") {
    "-- Choose a connection in the toolbar, then run with Cmd+Enter\nselect version();\n"
} else {
    "-- Choose a connection in the toolbar, then run with Ctrl+Enter\nselect version();\n"
};
const SAMPLE_PROJECT: &str = "Sample";

impl MainWindow {
    pub(super) fn driver_manager(
        &mut self,
        _: &DriverManager,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        crate::drivers::show(Self::data(cx).root(), window, cx);
    }

    pub(super) fn preferences(
        &mut self,
        _: &Preferences,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The project and the connection of the current tab can have their own values
        let mut scopes = Vec::new();
        if let Some(active) = crate::connection::active(cx) {
            scopes.push((
                Scope::Project(active.project.clone()),
                format!("{}: {}", tr("settings.project"), active.project),
            ));
            scopes.push((
                Scope::Connection(active.project.clone(), active.id.clone()),
                format!("{}: {}", tr("settings.connection"), active.name),
            ));
        } else if let Some(project) = Self::data(cx).projects().into_iter().next() {
            let name = format!("{}: {project}", tr("settings.project"));
            scopes.push((Scope::Project(project), name));
        }
        let data = Self::data(cx);
        let view = cx.new(|cx| SettingsView::new(data, scopes, window, cx));
        cx.subscribe_in(&view, window, |this, _, _: &Applied, window, cx| {
            let settings = Self::data(cx).settings();
            this.change_settings(settings, window, cx);
        })
        .detach();
        window.open_dialog(cx, move |dialog, _, _| {
            dialog
                .title(tr("command.preferences"))
                .w(px(720.))
                .child(view.clone())
        });
    }

    /// Asks for language, theme and what to start with, when Bobr was never set up here.
    pub fn first_run(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if Self::data(cx).root().join("settings.json").exists() {
            return;
        }
        let this = cx.entity();
        window.open_dialog(cx, move |dialog, _, cx| {
            let settings = this.read(cx).settings.clone();
            let locale = [("en", "settings.english"), ("ru", "settings.russian")];
            let locale = locale.map(|(locale, label)| {
                let this = this.clone();
                let mut chosen = settings.clone();
                chosen.locale = Some(locale.to_owned());
                let selected = chosen == settings;
                Button::new(SharedString::from(locale))
                    .label(tr(label))
                    .map(|button| if selected { button.primary() } else { button })
                    .on_click(move |_, window, cx| {
                        let chosen = chosen.clone();
                        this.update(cx, |this, cx| this.change_settings(chosen, window, cx));
                    })
            });
            let sample = this.clone();
            let import = this.clone();
            let done = this.clone();
            dialog.title(tr("first_run.title")).w(px(560.)).child(
                v_flex()
                    .gap_3()
                    .child(div().child(tr("first_run.text")))
                    .child(h_flex().gap_2().children(locale))
                    .child(
                        h_flex()
                            .gap_2()
                            .child(
                                Button::new("first-import")
                                    .label(tr("command.import_workspace"))
                                    .on_click(move |_, window, cx| {
                                        window.close_dialog(cx);
                                        import.update(cx, |this, cx| {
                                            this.finish_first_run(window, cx);
                                            this.import_workspace(&ImportWorkspace, window, cx)
                                        });
                                    }),
                            )
                            .child(
                                Button::new("first-sample")
                                    .label(tr("first_run.sample"))
                                    .on_click(move |_, window, cx| {
                                        window.close_dialog(cx);
                                        sample.update(cx, |this, cx| {
                                            this.finish_first_run(window, cx);
                                            this.sample_project(window, cx);
                                        });
                                    }),
                            )
                            .child(
                                Button::new("first-done")
                                    .label(tr("first_run.start"))
                                    .primary()
                                    .on_click(move |_, window, cx| {
                                        window.close_dialog(cx);
                                        done.update(cx, |this, cx| {
                                            this.finish_first_run(window, cx)
                                        });
                                    }),
                            ),
                    ),
            )
        });
    }

    /// Writes the settings, so that the first start is not asked about again.
    fn finish_first_run(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let settings = self.settings.clone();
        self.change_settings(settings, window, cx);
    }

    /// A project with one script to try a connection with.
    pub fn sample_project(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let data = Self::data(cx);
        let project = if data.projects().is_empty() {
            DEFAULT_PROJECT
        } else {
            SAMPLE_PROJECT
        };
        let path = "Scripts/sample.sql";
        if !data.scripts(project).iter().any(|script| script == path)
            && let Err(error) = data
                .store
                .save_script(project, path, SAMPLE.as_bytes(), None)
        {
            self.report(error.to_string(), window, cx);
            return;
        }
        let source = Source::Script {
            project: project.to_owned(),
            path: path.to_owned(),
        };
        self.open(source, window, cx);
    }

    pub(super) fn about(&mut self, _: &About, window: &mut Window, cx: &mut Context<Self>) {
        let text = format!("Bobr {}", env!("CARGO_PKG_VERSION"));
        window.open_alert_dialog(cx, move |alert, _, _| {
            alert.title(text.clone()).description(tr("help.about_text"))
        });
    }

    pub(super) fn export_diagnostics(
        &mut self,
        _: &ExportDiagnostics,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let report = diagnostics::report(&Self::data(cx), &self.console.java);
        let start = std::env::var_os("HOME").map_or_else(std::env::temp_dir, Into::into);
        let path = cx.prompt_for_new_path(&start, Some("bobr-diagnostics.txt"));
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(path))) = path.await else {
                return;
            };
            _ = this.update_in(cx, |this, window, cx| {
                if let Err(error) = std::fs::write(&path, report) {
                    this.report(error.to_string(), window, cx);
                }
            });
        })
        .detach();
    }

    /// Facts for a developer, only after they were switched on in the preferences.
    pub(super) fn developer_info(
        &mut self,
        _: &DeveloperInfo,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let data = Self::data(cx);
        if data.values().effective(&Scope::Global, DEVELOPER) != true {
            return self.report(tr("help.developer_off"), window, cx);
        }
        let java = &self.console.java;
        let text = format!(
            "data: {}\njava: {}\njdbc worker: {}\ndrivers: {}",
            data.root().display(),
            java.java.display(),
            java.worker.display(),
            java.drivers.display(),
        );
        window.open_alert_dialog(cx, move |alert, _, _| {
            alert
                .title(tr("command.developer_info"))
                .description(text.clone())
        });
    }
}
