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

//! "New Connection from JDBC URL": the drivers which understand the address, then the wizard
//! filled from it. The address is not stored.

use std::path::{Path, PathBuf};

use gpui_kit::base::actions::Confirm;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{ActiveTheme as _, Selectable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{App, Context, Entity, Focusable as _, Window, div, px};

use super::model::{Draft, Saved};
use crate::i18n::tr;

pub struct UrlDialog {
    saved: Entity<Saved>,
    project: String,
    address: Entity<InputState>,
    /// The driver which was clicked; otherwise the first one which fits.
    chosen: Option<String>,
}

/// Opens the dialog in the window, for a new connection of `project`.
pub fn show(root: &Path, project: &str, window: &mut Window, cx: &mut App) {
    let saved = match super::view::saved(root, cx) {
        Ok(saved) => saved,
        Err(error) => return window.push_notification(error.to_string(), cx),
    };
    let java = super::Java::from_environment(root);
    saved.update(cx, |saved, _| saved.read_drivers(&java.drivers));
    let project = project.to_owned();
    let dialog = cx.new(|cx| UrlDialog::new(saved, project, window, cx));
    let address = dialog.read(cx).address.clone();
    let root: PathBuf = root.to_owned();
    window.open_dialog(cx, move |frame, _, _| {
        let (confirmed, root) = (dialog.clone(), root.clone());
        let proceed = Button::new("url-proceed")
            .label(tr("url.proceed"))
            .primary()
            .on_click(|_, window, cx| {
                window.dispatch_action(Box::new(Confirm { secondary: false }), cx)
            });
        let cancel = Button::new("url-cancel")
            .label(tr("button.cancel"))
            .on_click(|_, window, cx| window.close_dialog(cx));
        frame
            .title(tr("url.title"))
            .w(px(520.))
            .child(dialog.clone())
            .on_ok(move |_, window, cx| {
                let dialog = confirmed.read(cx);
                let Some(draft) = dialog.draft(cx) else {
                    return false;
                };
                let (saved, root) = (dialog.saved.clone(), root.clone());
                // the wizard opens once this dialog is gone
                window.defer(cx, move |window, cx| {
                    super::view::open(&root, saved, draft, window, cx)
                });
                true
            })
            .footer(h_flex().gap_2().justify_end().child(cancel).child(proceed))
    });
    // after the dialog remembers where the keyboard was
    address.focus_handle(cx).focus(window, cx);
}

impl UrlDialog {
    fn new(
        saved: Entity<Saved>,
        project: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let address = cx.new(|cx| {
            InputState::new(window, cx).placeholder("jdbc:postgresql://localhost:5432/postgres")
        });
        cx.subscribe(&address, |_, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        })
        .detach();
        Self {
            saved,
            project,
            address,
            chosen: None,
        }
    }

    /// Ids and names of the drivers which fit the address, and the one which is selected.
    fn fitting(&self, cx: &App) -> (Vec<(String, String)>, Option<String>) {
        let url = self.address.read(cx).value();
        let drivers = self.saved.read(cx).drivers_for(&url);
        let drivers: Vec<_> = drivers
            .into_iter()
            .map(|driver| (driver.id.clone(), driver.label.clone()))
            .collect();
        let chosen = self.chosen.clone();
        let chosen = chosen.filter(|chosen| drivers.iter().any(|(id, _)| id == chosen));
        let chosen = chosen.or_else(|| drivers.first().map(|(id, _)| id.clone()));
        (drivers, chosen)
    }

    fn draft(&self, cx: &App) -> Option<Draft> {
        let driver = self.fitting(cx).1?;
        let url = self.address.read(cx).value();
        let saved = self.saved.read(cx);
        saved.draft_from_url(&driver, &self.project, &url).ok()
    }
}

impl Render for UrlDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (drivers, chosen) = self.fitting(cx);
        let missing = drivers.is_empty() && !self.address.read(cx).value().trim().is_empty();
        let drivers = drivers.into_iter().map(|(id, label)| {
            let selected = chosen.as_deref() == Some(id.as_str());
            Button::new(gpui_kit::SharedString::from(format!("url-driver-{id}")))
                .label(label)
                .ghost()
                .selected(selected)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.chosen = Some(id.clone());
                    cx.notify();
                }))
        });
        v_flex()
            .gap_2()
            .child(div().child(tr("url.address")))
            .child(Input::new(&self.address))
            .child(div().child(tr("url.drivers")))
            .child(v_flex().min_h(px(120.)).children(drivers))
            .when(missing, |this| {
                let none = div().text_color(cx.theme().danger);
                this.child(none.child(tr("url.no_drivers")))
            })
    }
}
