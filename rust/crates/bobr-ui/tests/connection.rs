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

//! Connections: what is stored, where the password goes, and the wizard with a made up driver.

use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use bobr_core::credentials::{Kept, Secret, SecretStore, StoreUnavailable};
use bobr_ui::connection::model::{FILE, Saved};
use bobr_ui::connection::view::tester;
use bobr_ui::connection::view::{Tester, Wizard, WizardEvent};
use bobr_ui::connection::{self, Java};
use bobr_ui::layout::{MainWindow, Source, data::Data};
use gpui_kit::prelude::*;
use gpui_kit::{AnyWindowHandle, Entity, TestAppContext, px, size};

#[derive(Clone, Default)]
struct Store(Arc<Mutex<HashMap<String, String>>>);

impl SecretStore for Store {
    fn set(&self, account: &str, secret: &Secret) -> Result<(), StoreUnavailable> {
        let mut map = self.0.lock().expect("store");
        map.insert(account.to_owned(), secret.expose().to_owned());
        Ok(())
    }

    fn get(&self, account: &str) -> Result<Option<Secret>, StoreUnavailable> {
        Ok(self.0.lock().expect("store").get(account).map(Secret::new))
    }

    fn delete(&self, account: &str) -> Result<(), StoreUnavailable> {
        self.0.lock().expect("store").remove(account);
        Ok(())
    }
}

fn root(name: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!("bobr-connection-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).expect("root");
    fs::write(root.join("driver.jar"), b"jar").expect("jar");
    root
}

#[test]
fn a_profile_is_saved_reopened_and_removed_without_leaving_its_password() {
    let root = root("model");
    let store = Store::default();
    let mut connections = Saved::open(&root, Box::new(store.clone())).expect("open");
    let mut draft = connections.draft(None, "General").expect("draft");
    assert_eq!(draft.values["port"], "5432");
    draft.values.insert("password".into(), "s3cret".into());
    let (id, kept) = connections.save(&draft).expect("save");
    assert_eq!(kept, Some(Kept::Saved));
    assert_eq!(
        connections.profile(&id).expect("saved").name,
        "postgres - localhost"
    );
    let file = fs::read_to_string(root.join(FILE)).expect("file");
    assert!(!file.contains("s3cret"), "{file}");

    let mut connections = Saved::open(&root, Box::new(store.clone())).expect("reopen");
    let targets = connections.targets();
    assert_eq!(targets[0].settings.host.as_deref(), Some("localhost"));
    let saved = connections.draft(Some(&id), "").expect("draft");
    let (_, password) = connections.target(&saved).expect("target");
    assert_eq!(password.expect("saved").0, "s3cret");

    // editing without typing a password keeps the saved one, a draft alone changes nothing
    let mut draft = connections.draft(Some(&id), "General").expect("edit");
    assert_eq!(draft.values["password"], "");
    draft.values.insert("host".into(), "db".into());
    assert_eq!(
        connections.profile(&id).expect("same").settings["host"],
        "localhost"
    );
    draft.name = "test".into();
    connections.save(&draft).expect("save");
    assert_eq!(store.0.lock().expect("store").len(), 1);
    assert_eq!(connections.profile(&id).expect("renamed").name, "test");

    // without "save password" it leaves the store and stays for this session
    draft.save_password = false;
    let (_, kept) = connections.save(&draft).expect("save");
    assert_eq!(kept, Some(Kept::Session));
    assert!(store.0.lock().expect("store").is_empty());

    assert!(connections.remove(&id).expect("remove"));
    assert!(connections.iter().next().is_none());
    fs::remove_dir_all(root).expect("clean");
}

#[test]
fn a_wrong_value_is_not_saved() {
    let root = root("wrong");
    let mut connections = Saved::open(&root, Box::new(Store::default())).expect("open");
    let mut draft = connections.draft(None, "General").expect("draft");
    draft.values.insert("port".into(), "0".into());
    assert!(connections.save(&draft).is_err());
    assert!(!root.join(FILE).exists());
    fs::write(root.join(FILE), "{ broken").expect("write");
    assert!(Saved::open(&root, Box::new(Store::default())).is_err());
    fs::remove_dir_all(root).expect("clean");
}

struct Open {
    window: AnyWindowHandle,
    wizard: Entity<Wizard>,
    connections: Entity<Saved>,
    events: Arc<Mutex<Vec<WizardEvent>>>,
}

fn open(cx: &mut TestAppContext, root: &std::path::Path, tester: Tester) -> Open {
    let java = Java {
        java: "java".into(),
        worker: root.join("jdbc-worker"),
        drivers: root.join("drivers"),
    };
    cx.update(bobr_ui::init);
    let connections = Saved::open(root, Box::new(Store::default())).expect("open");
    let connections = cx.new(|_| connections);
    let mut wizard = None;
    let window = cx.open_window(size(px(900.), px(800.)), |window, cx| {
        let draft = connections.read(cx).draft(None, "General").expect("draft");
        let shared = connections.clone();
        let created = cx.new(|cx| Wizard::new(shared, draft, java, tester, window, cx));
        wizard = Some(created.clone());
        gpui_kit::component::Root::new(created, window, cx)
    });
    let wizard = wizard.expect("wizard");
    let events = Arc::new(Mutex::new(Vec::new()));
    let seen = events.clone();
    cx.update(|cx| {
        cx.subscribe(&wizard, move |_, event: &WizardEvent, _| {
            seen.lock().expect("events").push(event.clone());
        })
        .detach();
    });
    cx.run_until_parked();
    Open {
        window: window.into(),
        wizard,
        connections,
        events,
    }
}

#[gpui_kit::test]
fn a_jar_is_copied_and_the_test_shows_what_the_driver_says(cx: &mut TestAppContext) {
    let root = root("wizard");
    let tester: Tester = Arc::new(|profile, _| match profile.settings.host.as_deref() {
        Some("localhost") => Ok(()),
        _ => Err("refused".into()),
    });
    let open = open(cx, &root, tester);
    let message = |cx: &mut TestAppContext| {
        cx.read(|cx| open.wizard.read(cx).message().map(str::to_owned))
            .unwrap_or_default()
    };
    let jar = root.join("driver.jar").to_string_lossy().into_owned();
    cx.update(|cx| open.wizard.update(cx, |wizard, cx| wizard.add_jar(jar, cx)));
    assert!(root.join("drivers/driver.jar").is_file());
    cx.update(|cx| open.wizard.update(cx, |wizard, cx| wizard.test(cx)));
    cx.run_until_parked();
    assert_eq!(message(cx), "Connected");
    // testing saves nothing
    assert!(cx.read(|cx| open.connections.read(cx).iter().next().is_none()));
    cx.update(|cx| open.wizard.update(cx, |wizard, cx| wizard.save(cx)));
    cx.run_until_parked();
    assert_eq!(cx.read(|cx| open.connections.read(cx).iter().count()), 1);
    assert!(matches!(
        open.events.lock().expect("events")[..],
        [WizardEvent::Saved(_)]
    ));
    let _ = open.window;
    fs::remove_dir_all(root).expect("clean");
}

/// Needs a PostgreSQL with the table `rhub_orders` and no password, `BOBR_JDBC_PG_URL` and
/// `BOBR_JDBC_PG_USER` as for `jdbc-worker/test.sh`, the compiled worker in `BOBR_JDBC_WORKER`
/// and the driver in `BOBR_JDBC_DRIVERS`.
#[gpui_kit::test]
#[ignore = "needs a database"]
fn a_live_connection_gives_the_window_its_proposals(cx: &mut TestAppContext) {
    cx.update(|cx| {
        bobr_ui::init(cx);
        bobr_ui::layout::init(cx);
    });
    let root = root("live");
    let url = std::env::var("BOBR_JDBC_PG_URL").expect("url");
    let (host, database) = url
        .strip_prefix("jdbc:postgresql://")
        .expect("a PostgreSQL url")
        .split_once('/')
        .expect("a database");
    let (host, port) = host.split_once(':').expect("a port");
    let mut saved = Saved::open(&root, Box::new(Store::default())).expect("open");
    let mut draft = saved.draft(None, "General").expect("draft");
    for (key, value) in [
        ("host", host),
        ("port", port),
        ("database", database),
        ("user", &std::env::var("BOBR_JDBC_PG_USER").expect("user")),
    ] {
        draft.values.insert(key.into(), value.into());
    }
    let (profile, password) = saved.target(&draft).expect("target");
    let java = Java::from_environment(&root);
    tester(java.clone())(profile.clone(), password.clone()).expect("the test");
    saved.save(&draft).expect("save");

    let data = Data::open(&root).expect("data");
    assert_eq!(data.connections("General").len(), 1);
    let mut main = None;
    let window = cx.open_window(size(px(1200.), px(800.)), |window, cx| {
        let view = cx.new(|cx| MainWindow::new(data, window, cx));
        main = Some(view.clone());
        gpui_kit::base::Root::new(view, window, cx)
    });
    let window: AnyWindowHandle = window.into();
    let main = main.expect("the window");
    cx.run_until_parked();
    let source = Source::New(1);
    cx.update_window(window, |_, window, cx| {
        main.update(cx, |main, cx| main.open(source.clone(), window, cx));
    })
    .expect("window");
    let active = connection::open(&java, &profile, password, 1).expect("connect");
    cx.update(|cx| connection::global(cx).update(cx, |c, cx| c.set(Some(active), cx)));
    let settle = |cx: &mut TestAppContext| {
        for _ in 0..100 {
            cx.executor()
                .advance_clock(std::time::Duration::from_millis(20));
            cx.run_until_parked();
        }
    };
    settle(cx);
    cx.simulate_input(window, "select * from rhub");
    settle(cx);
    cx.simulate_keystrokes(window, "enter");
    // the proposal brought the alias `ro`
    cx.simulate_input(window, " where ro.rhub");
    settle(cx);
    cx.simulate_keystrokes(window, "enter");
    settle(cx);
    let text = cx.update(|cx| {
        let editors = MainWindow::editors(cx);
        let editor = editors.iter().find(|e| e.read(cx).source() == &source);
        editor.expect("the editor").read(cx).text(cx)
    });
    assert!(text.starts_with("select * from rhub_orders"), "{text}");
    assert!(text.ends_with(".rhub_total"), "{text}");
    cx.update(|cx| connection::global(cx).update(cx, |c, cx| c.set(None, cx)));
    cx.run_until_parked();
    fs::remove_dir_all(root).expect("clean");
}
