//! The Extensions dialog with the sample extension of `bobr-extensions`. Needs `sh`.

#![cfg(unix)]

use std::fs;
use std::path::Path;

use bobr_ui::extensions::{ExtensionsView, Snapshot, commands};
use gpui_kit::TestAppContext;
use gpui_kit::prelude::*;

const ID: &str = "sample.count-lines";

#[gpui_kit::test]
fn an_extension_is_installed_enabled_run_and_removed(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    cx.update(bobr_ui::init);
    let root = std::env::temp_dir().join(format!("bobr-ui-ext-{}", std::process::id()));
    _ = fs::remove_dir_all(&root);
    let sample = Path::new(env!("CARGO_MANIFEST_DIR")).join("../bobr-extensions/sample");

    let view = cx.new(|_| {
        ExtensionsView::new(root.clone(), |_| Snapshot {
            connection: None,
            script: Some("select 42".into()),
        })
    });
    view.update(cx, |view, cx| view.install(&sample, cx));
    cx.update(|cx| assert!(!view.read(cx).installed()[0].enabled));
    assert!(commands(&root).is_empty());

    view.update(cx, |view, cx| {
        view.ask_enable(ID, cx);
        view.confirm(cx);
    });
    let (id, command, title) = commands(&root).remove(0);
    assert_eq!(title, "Count lines of the script");

    view.update(cx, |view, cx| view.run(&id, &command, cx));
    for _ in 0..200 {
        cx.run_until_parked();
        if cx.update(|cx| view.read(cx).message().is_some()) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let message = cx.update(|cx| view.read(cx).message().map(str::to_owned));
    assert!(message.unwrap().contains("select 42"));

    view.update(cx, |view, cx| view.remove(ID, cx));
    cx.update(|cx| assert!(view.read(cx).installed().is_empty()));
    fs::remove_dir_all(root).unwrap();
}
