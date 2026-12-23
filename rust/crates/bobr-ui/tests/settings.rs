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
//! Preferences, the first start and the diagnostics report.

// No glob import of `gpui_kit`: `gpui_kit::test` would replace the `#[test]` of its own macro
use std::fs;
use std::path::PathBuf;
use std::rc::Rc;

use bobr_ui::layout::{self, MainWindow, data::Data};
use bobr_ui::settings::model::{CONFIRM_DANGEROUS, FETCH_SIZE, Scope};
use bobr_ui::settings::view::SettingsView;
use gpui_kit::component::WindowExt as _;
use gpui_kit::prelude::*;
use gpui_kit::{AnyWindowHandle, Entity, TestAppContext, px, size};

fn directory(name: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!("bobr-settings-{name}-{}", Data::buffer_id()));
    fs::create_dir_all(&path).unwrap();
    path
}

fn start(cx: &mut TestAppContext, root: &PathBuf) -> (AnyWindowHandle, Entity<MainWindow>) {
    cx.update(|cx| {
        bobr_ui::init(cx);
        layout::init(cx);
    });
    let data = Data::open(root).unwrap();
    let mut main = None;
    let window = cx.open_window(size(px(1200.), px(800.)), |window, cx| {
        let view = cx.new(|cx| MainWindow::new(data, window, cx));
        main = Some(view.clone());
        gpui_kit::base::Root::new(view, window, cx)
    });
    cx.run_until_parked();
    (window.into(), main.unwrap())
}

#[gpui_kit::test]
fn a_connection_value_is_applied_reset_and_survives_a_restart(cx: &mut TestAppContext) {
    let root = directory("scopes");
    let (window, _) = start(cx, &root);
    let connection = Scope::Connection("General".into(), "one".into());
    let view = cx
        .update_window(window, |_, window, cx| {
            let data = Rc::new(Data::open(&root).unwrap());
            let scopes = vec![(connection.clone(), "Connection".to_owned())];
            cx.new(|cx| SettingsView::new(data, scopes, window, cx))
        })
        .unwrap();
    cx.update_window(window, |_, window, cx| {
        view.update(cx, |view, cx| {
            view.set(CONFIRM_DANGEROUS, false.into(), cx);
            view.choose_scope(1, window, cx);
            assert_eq!(view.value(CONFIRM_DANGEROUS), false);
            view.set(CONFIRM_DANGEROUS, true.into(), cx);
            view.set(FETCH_SIZE, 50.into(), cx);
            view.reset(FETCH_SIZE, window, cx);
        });
    })
    .unwrap();
    // Nothing is written before "Apply"
    assert!(!root.join("settings.json").exists());
    cx.update_window(window, |_, window, cx| {
        view.update(cx, |view, cx| view.apply(window, cx));
    })
    .unwrap();

    let values = Data::open(&root).unwrap().values();
    assert_eq!(values.effective(&Scope::Global, CONFIRM_DANGEROUS), false);
    assert_eq!(values.effective(&connection, CONFIRM_DANGEROUS), true);
    assert_eq!(values.own(&connection, FETCH_SIZE), None);
}

#[gpui_kit::test]
fn the_search_leaves_the_matching_parameters(cx: &mut TestAppContext) {
    let root = directory("search");
    let (window, _) = start(cx, &root);
    cx.update_window(window, |_, window, cx| {
        let data = Rc::new(Data::open(&root).unwrap());
        let view = cx.new(|cx| SettingsView::new(data, Vec::new(), window, cx));
        view.update(cx, |view, cx| {
            view.search("page", window, cx);
            let keys: Vec<_> = view.shown(cx).iter().map(|param| param.key).collect();
            assert_eq!(keys, [FETCH_SIZE]);
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn the_first_start_is_asked_about_only_without_settings(cx: &mut TestAppContext) {
    let root = directory("first");
    let (window, main) = start(cx, &root);
    cx.update_window(window, |_, window, cx| {
        main.update(cx, |main, cx| main.first_run(window, cx));
        assert!(window.has_active_dialog(cx));
        window.close_dialog(cx);
        main.update(cx, |main, cx| main.sample_project(window, cx));
        let data = Data::open(&root).unwrap();
        assert!(!data.scripts("General").is_empty());
        data.save_values(data.values()).unwrap();
        main.update(cx, |main, cx| main.first_run(window, cx));
        assert!(!window.has_active_dialog(cx));
    })
    .unwrap();
}
