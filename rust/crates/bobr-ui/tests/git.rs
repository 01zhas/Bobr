//! The Git dialog on a repository on disk. Needs `git`.

use std::fs;
use std::process::Command;

use bobr_ui::git::GitView;
use bobr_ui::layout::{self, MainWindow, commands, data::Data};
use gpui_kit::component::WindowExt as _;
use gpui_kit::prelude::*;
use gpui_kit::{AnyWindowHandle, Entity, TestAppContext, px, size};

fn wait(cx: &mut TestAppContext, view: &Entity<GitView>) {
    for _ in 0..200 {
        cx.run_until_parked();
        if !cx.update(|cx| view.read(cx).is_running()) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    panic!("git did not end");
}

#[gpui_kit::test]
fn a_project_is_put_under_git_and_committed(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    cx.update(|cx| {
        bobr_ui::init(cx);
        layout::init(cx);
    });
    let root = std::env::temp_dir().join(format!("bobr-git-{}", Data::buffer_id()));
    let project = root.join("workspace/projects/General");
    fs::create_dir_all(&project).unwrap();
    fs::write(project.join("a.sql"), "SELECT 1;\n").unwrap();
    let data = Data::open(&root).unwrap();

    let mut main = None;
    let window = cx.open_window(size(px(1200.), px(800.)), |window, cx| {
        let view = cx.new(|cx| MainWindow::new(data, window, cx));
        main = Some(view.clone());
        gpui_kit::base::Root::new(view, window, cx)
    });
    let window: AnyWindowHandle = window.into();
    assert!(main.is_some());
    cx.run_until_parked();
    // the command of the menu opens the dialog
    cx.update_window(window, |_, window, cx| {
        window.dispatch_action(Box::new(commands::Git), cx)
    })
    .unwrap();
    cx.run_until_parked();
    let opened = cx.update_window(window, |_, window, cx| window.has_active_dialog(cx));
    assert!(opened.unwrap());

    let view = cx
        .update_window(window, |_, window, cx| {
            let projects = root.join("workspace/projects");
            let names = vec!["General".to_owned()];
            cx.new(|cx| GitView::new(projects, names, "General".into(), window, cx))
        })
        .unwrap();
    wait(cx, &view);
    let act = |cx: &mut TestAppContext,
               act: &dyn Fn(
        &mut GitView,
        &mut gpui_kit::Window,
        &mut gpui_kit::Context<GitView>,
    )| {
        cx.update_window(window, |_, window, cx| {
            view.update(cx, |view, cx| act(view, window, cx));
        })
        .unwrap();
        wait(cx, &view);
    };
    act(cx, &GitView::init);
    for (key, value) in [
        ("user.name", "Tester"),
        ("user.email", "tester@example.invalid"),
        ("commit.gpgsign", "false"),
    ] {
        let status = Command::new("git")
            .arg("-C")
            .arg(&project)
            .args(["config", key, value])
            .status()
            .unwrap();
        assert!(status.success());
    }
    act(cx, &GitView::stage_all);
    let staged = cx.update(|cx| view.read(cx).status().files.clone());
    assert!(staged.iter().any(|c| c.path == "a.sql" && c.staged == 'A'));
    act(cx, &|view, window, cx| view.commit("first", window, cx));
    cx.update(|cx| {
        let view = view.read(cx);
        assert_eq!(view.message(), None);
        assert!(view.status().files.is_empty());
    });
    // a command which fails says why
    act(cx, &|view, window, cx| view.commit("nothing", window, cx));
    assert!(cx.update(|cx| view.read(cx).message().is_some()));
    fs::remove_dir_all(root).unwrap();
}
