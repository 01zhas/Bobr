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

//! The connections of another program in a window: no database is needed.

use std::fs;

use bobr_core::credentials::NoStore;
use bobr_ui::connection::foreign_view::ForeignDialog;
use bobr_ui::connection::model::{FILE, Saved};
use bobr_ui::layout::data::Data;
use bobr_workspace::foreign::Source;
use gpui_kit::prelude::*;
use gpui_kit::{TestAppContext, px, size};

#[gpui_kit::test]
fn connections_of_pgadmin_are_saved(cx: &mut TestAppContext) {
    cx.update(|cx| {
        bobr_ui::init(cx);
        bobr_ui::layout::init(cx);
    });
    let root = std::env::temp_dir().join(format!("bobr-foreign-{}", Data::buffer_id()));
    fs::create_dir_all(&root).unwrap();
    let servers = root.join("servers.json");
    let json = r#"{"Servers": {"1": {"Name": "Shop", "Host": "db.example", "Port": 5433,
        "Username": "ann", "ConnectionParameters": {"sslmode": "require"}}}}"#;
    fs::write(&servers, json).unwrap();

    let data = root.clone();
    let mut made = None;
    let window = cx.open_window(size(px(800.), px(600.)), |window, cx| {
        let saved = Saved::open(&data, Box::new(NoStore)).unwrap();
        let saved = cx.new(|_| saved);
        let dialog = cx.new(|cx| ForeignDialog::new(data.clone(), saved.clone(), window, cx));
        made = Some((dialog.clone(), saved));
        gpui_kit::base::Root::new(dialog, window, cx)
    });
    let (window, (dialog, saved)): (gpui_kit::AnyWindowHandle, _) = (window.into(), made.unwrap());
    cx.update_window(window, |_, window, cx| {
        dialog.update(cx, |form, cx| {
            form.set_source(Source::PgAdmin, window, cx);
            form.set_path(&servers.to_string_lossy(), window, cx);
            form.read(cx);
            assert_eq!(form.found().count(), 1, "{:?}", form.message());
            form.import(cx);
            // the same file once more gets another name
            form.read(cx);
            form.import(cx);
        });
    })
    .unwrap();
    cx.run_until_parked();
    cx.update(|cx| {
        let saved = saved.read(cx);
        let mut names: Vec<&str> = saved.iter().map(|(_, p)| p.name.as_str()).collect();
        names.sort_unstable();
        assert_eq!(names, ["Shop", "Shop 2"]);
        let (_, profile) = saved.iter().next().unwrap();
        assert_eq!(profile.settings["host"], "db.example");
        assert_eq!(profile.settings["port"], "5433");
        assert_eq!(profile.settings["sslmode"], "require");
        assert!(!profile.settings.contains_key("database"));
    });
    assert!(root.join(FILE).is_file());
    fs::remove_dir_all(root).unwrap();
}
