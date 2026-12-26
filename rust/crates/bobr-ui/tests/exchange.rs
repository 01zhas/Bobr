//! "File → Export…" and "Import…" in a window: no database is needed.

use std::fs;

use bobr_core::credentials::NoStore;
use bobr_ui::connection::exchange_view::{ExchangeDialog, What};
use bobr_ui::connection::model::Saved;
use bobr_ui::layout::data::Data;
use gpui_kit::prelude::*;
use gpui_kit::{TestAppContext, px, size};

#[gpui_kit::test]
fn a_project_and_the_settings_go_out_and_come_back(cx: &mut TestAppContext) {
    cx.update(|cx| {
        bobr_ui::init(cx);
        bobr_ui::layout::init(cx);
    });
    let root = std::env::temp_dir().join(format!("bobr-exchange-{}", Data::buffer_id()));
    let store = bobr_workspace::Store::open(root.join("workspace")).unwrap();
    store.create_project("General").unwrap();
    store
        .save_script("General", "Scripts/one.sql", b"SELECT 1;", None)
        .unwrap();

    let data = root.clone();
    let mut made = None;
    let window = cx.open_window(size(px(800.), px(600.)), |window, cx| {
        let saved = Saved::open(&data, Box::new(NoStore)).unwrap();
        let saved = cx.new(|_| saved);
        let out = cx.new(|cx| ExchangeDialog::new(data.clone(), saved.clone(), false, window, cx));
        let back = cx.new(|cx| ExchangeDialog::new(data.clone(), saved, true, window, cx));
        made = Some((out.clone(), back));
        gpui_kit::base::Root::new(out, window, cx)
    });
    let (window, (out, back)): (gpui_kit::AnyWindowHandle, _) = (window.into(), made.unwrap());
    let archive = root.join("out.dbp");
    let settings = root.join("settings-out.json");
    cx.update_window(window, |_, window, cx| {
        out.update(cx, |form, cx| {
            form.set_path(&archive.to_string_lossy(), window, cx);
            form.run(cx);
            assert!(archive.is_file(), "{:?}", form.message());
            form.set_what(What::Settings, window, cx);
            form.set_path(&settings.to_string_lossy(), window, cx);
            form.run(cx);
            assert!(settings.is_file(), "{:?}", form.message());
        });
        back.update(cx, |form, cx| {
            form.set_path(&archive.to_string_lossy(), window, cx);
            form.read(window, cx);
            form.run(cx);
        });
    })
    .unwrap();
    cx.run_until_parked();
    // the project is there, so the import proposes another name
    let copy = root.join("workspace/projects/General 2/Scripts/one.sql");
    assert_eq!(fs::read(copy).unwrap(), b"SELECT 1;");
    assert!(!fs::read_dir(&root).unwrap().any(|entry| {
        entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with("import-")
    }));
    cx.update_window(window, |_, window, cx| {
        back.update(cx, |form, cx| {
            form.set_what(What::Settings, window, cx);
            form.set_path(&settings.to_string_lossy(), window, cx);
            form.run(cx);
        });
    })
    .unwrap();
    let said = cx.update(|cx| back.read(cx).message().map(str::to_owned));
    assert!(said.is_some_and(|said| said.contains("Restart")));
    fs::remove_dir_all(root).unwrap();
}
