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

//! The diagrams of the user's own of a connection: create, open, rename, delete and import a
//! `.erd` file of DBeaver.

use std::path::{Path, PathBuf};

use gpui_kit::component::button::Button;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{Context, Entity, PathPromptOptions, SharedString, Window, div, px};

use super::doc::{Saved, own, own_file};
use super::export::read_erd;
use crate::i18n::tr;
use crate::layout::panels::{self, Request};

pub struct DiagramList {
    folder: PathBuf,
    database: Option<String>,
    /// The tables selected in the navigator, which a new diagram starts with.
    chosen: Vec<(String, String)>,
    name: Entity<InputState>,
    error: Option<String>,
}

/// A file of the folder which no diagram has yet.
fn free_file(folder: &Path, name: &str) -> PathBuf {
    let data = folder.join(format!("{}.json", super::model::safe(name)));
    if !data.exists() {
        return data;
    }
    (2..)
        .map(|i| folder.join(format!("{}-{i}.json", super::model::safe(name))))
        .find(|file| !file.exists())
        .unwrap_or(data)
}

impl DiagramList {
    pub fn new(
        data: &Path,
        connection: &str,
        database: Option<String>,
        chosen: Vec<(String, String)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let file = own_file(data, connection, "");
        Self {
            folder: file.parent().map(Path::to_path_buf).unwrap_or_default(),
            database,
            chosen,
            name: cx.new(|cx| InputState::new(window, cx).placeholder(tr("erd.name"))),
            error: None,
        }
    }

    fn open(&self, name: String, file: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        window.close_dialog(cx);
        let request = Request::OwnDiagram {
            database: self.database.clone(),
            name,
            file,
        };
        panels::request(request, window, cx);
    }

    fn store(&mut self, state: Saved, window: &mut Window, cx: &mut Context<Self>) {
        let name = state.name.clone().unwrap_or_default();
        let file = free_file(&self.folder, &name);
        match state.store(&file) {
            Ok(()) => self.open(name, file, window, cx),
            Err(error) => {
                self.error = Some(error);
                cx.notify();
            }
        }
    }

    fn typed(&self, cx: &Context<Self>) -> Option<String> {
        let name = self.name.read(cx).value().trim().to_string();
        (!name.is_empty()).then_some(name)
    }

    pub fn create(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(name) = self.typed(cx) else {
            self.error = Some(tr("erd.name_needed"));
            return cx.notify();
        };
        let state = Saved {
            name: Some(name),
            members: self.chosen.clone(),
            ..Saved::default()
        };
        self.store(state, window, cx);
    }

    fn rename(&mut self, file: &Path, cx: &mut Context<Self>) {
        let Some(name) = self.typed(cx) else {
            self.error = Some(tr("erd.name_needed"));
            return cx.notify();
        };
        let renamed = Saved::load(file).and_then(|mut state| {
            state.name = Some(name);
            state.store(file)
        });
        self.error = renamed.err();
        cx.notify();
    }

    fn delete(&mut self, file: &Path, cx: &mut Context<Self>) {
        self.error = std::fs::remove_file(file).err().map(|e| e.to_string());
        cx.notify();
    }

    fn import(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: None,
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let read = std::fs::read_to_string(&path)
                .map_err(|error| error.to_string())
                .and_then(|text| read_erd(&text));
            _ = this.update_in(cx, |this, window, cx| match read {
                Ok(mut state) => {
                    if state.name.as_deref().is_none_or(str::is_empty) {
                        state.name = path.file_stem().map(|s| s.to_string_lossy().into_owned());
                    }
                    this.store(state, window, cx);
                }
                Err(error) => {
                    this.error = Some(format!("{}: {error}", path.display()));
                    cx.notify();
                }
            });
        })
        .detach();
    }
}

impl Render for DiagramList {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let button =
            |id: String, label: String| Button::new(SharedString::from(id)).small().label(label);
        let rows: Vec<_> = own(&self.folder)
            .into_iter()
            .enumerate()
            .map(|(i, (name, file))| {
                let (open, renamed, deleted) = (file.clone(), file.clone(), file);
                let title = name.clone();
                h_flex()
                    .gap_1()
                    .child(div().flex_1().child(name))
                    .child(
                        button(format!("open-diagram-{i}"), tr("navigator.open")).on_click(
                            cx.listener(move |this, _, window, cx| {
                                this.open(title.clone(), open.clone(), window, cx)
                            }),
                        ),
                    )
                    .child(
                        button(format!("rename-diagram-{i}"), tr("menu.rename"))
                            .on_click(cx.listener(move |this, _, _, cx| this.rename(&renamed, cx))),
                    )
                    .child(
                        button(format!("delete-diagram-{i}"), tr("erd.delete"))
                            .on_click(cx.listener(move |this, _, _, cx| this.delete(&deleted, cx))),
                    )
            })
            .collect();
        v_flex()
            .gap_2()
            .child(
                v_flex()
                    .id("own-diagrams")
                    .max_h(px(300.))
                    .overflow_y_scroll()
                    .gap_1()
                    .children(rows),
            )
            .child(
                h_flex()
                    .gap_1()
                    .child(div().flex_1().child(Input::new(&self.name)))
                    .child(
                        button("create-diagram".to_owned(), tr("erd.create"))
                            .on_click(cx.listener(|this, _, window, cx| this.create(window, cx))),
                    )
                    .child(
                        button("import-diagram".to_owned(), tr("erd.import"))
                            .on_click(cx.listener(|this, _, window, cx| this.import(window, cx))),
                    ),
            )
            .children(self.error.clone().map(|error| div().text_xs().child(error)))
    }
}
