//! The main window, headless: a real element tree, real key events and real files.

// No glob import of `gpui_kit`: `gpui_kit::test` would replace the `#[test]` of its own macro
use std::fs;
use std::path::PathBuf;

use bobr_ui::layout::{self, EditorPanel, MainWindow, Source, data::Data};
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::dock::{DockPlacement, PanelId};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyWindowHandle, Entity, Modifiers, MouseButton, TestAppContext, VisualTestContext, px, size,
};

fn directory(name: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!("bobr-window-{name}-{}", Data::buffer_id()));
    fs::create_dir_all(&path).unwrap();
    path
}

fn script(path: &str) -> Source {
    Source::Script {
        project: "General".into(),
        path: path.into(),
    }
}

fn start(cx: &mut TestAppContext, root: &PathBuf) -> (AnyWindowHandle, Entity<MainWindow>) {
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

fn setup(cx: &mut TestAppContext) {
    cx.update(|cx| {
        bobr_ui::init(cx);
        layout::init(cx);
    });
}

fn press(cx: &mut TestAppContext, window: AnyWindowHandle, keys: &str) {
    cx.simulate_keystrokes(window, keys);
    cx.run_until_parked();
}

fn typed(cx: &mut TestAppContext, window: AnyWindowHandle, text: &str) {
    cx.simulate_input(window, text);
    cx.run_until_parked();
}

fn open(
    cx: &mut TestAppContext,
    window: AnyWindowHandle,
    main: &Entity<MainWindow>,
    source: Source,
) {
    cx.update_window(window, |_, window, cx| {
        main.update(cx, |main, cx| main.open(source, window, cx));
    })
    .unwrap();
    cx.run_until_parked();
}

fn editor(cx: &mut TestAppContext, source: &Source) -> Entity<EditorPanel> {
    cx.update(|cx| {
        MainWindow::editors(cx)
            .into_iter()
            .find(|editor| editor.read(cx).source() == source)
            .expect("an editor of the source")
    })
}

fn text(cx: &mut TestAppContext, source: &Source) -> (String, bool) {
    let editor = editor(cx, source);
    cx.update(|cx| (editor.read(cx).text(cx), editor.read(cx).is_dirty()))
}

fn dialog(cx: &mut TestAppContext, window: AnyWindowHandle) -> bool {
    cx.update_window(window, |_, window, cx| window.has_active_dialog(cx))
        .unwrap()
}

#[gpui_kit::test]
fn two_scripts_of_one_name_keep_their_text_and_a_cancelled_close_keeps_it(cx: &mut TestAppContext) {
    setup(cx);
    let root = directory("tabs");
    let data = Data::open(&root).unwrap();
    let (first, second) = (script("Scripts/a/query.sql"), script("Scripts/b/query.sql"));
    for (path, content) in [
        ("Scripts/a/query.sql", "select 'a';\r\n"),
        ("Scripts/b/query.sql", "select 'b';\n"),
    ] {
        data.store
            .save_script("General", path, content.as_bytes(), None)
            .unwrap();
    }
    let (window, main) = start(cx, &root);
    open(cx, window, &main, first.clone());
    open(cx, window, &main, second.clone());
    typed(cx, window, "--x ");
    assert_eq!(text(cx, &first), ("select 'a';\r\n".into(), false));
    assert_eq!(text(cx, &second), ("--x select 'b';\n".into(), true));
    let status = cx.update(|cx| main.read(cx).status(cx));
    assert!(
        status.starts_with("General/Scripts/b/query.sql"),
        "{status}"
    );

    // Opening again shows the tab which is there
    open(cx, window, &main, first.clone());
    assert_eq!(cx.update(|cx| MainWindow::editors(cx).len()), 2);
    open(cx, window, &main, second.clone());

    press(cx, window, "secondary-w");
    assert!(dialog(cx, window));
    press(cx, window, "escape");
    assert!(!dialog(cx, window));
    assert_eq!(text(cx, &second), ("--x select 'b';\n".into(), true));

    // A clean tab closes at once
    open(cx, window, &main, first.clone());
    press(cx, window, "secondary-w");
    assert!(!dialog(cx, window));
    assert_eq!(cx.update(|cx| MainWindow::editors(cx).len()), 1);
    // The commands go on with the tab which is left
    let status = cx.update(|cx| main.read(cx).status(cx));
    assert!(
        status.starts_with("General/Scripts/b/query.sql"),
        "{status}"
    );
    fs::remove_dir_all(root).unwrap();
}

#[gpui_kit::test]
fn a_tab_keeps_its_connection_and_the_side_of_its_results_after_a_restart(cx: &mut TestAppContext) {
    setup(cx);
    let root = directory("kept");
    let (window, main) = start(cx, &root);
    open(cx, window, &main, Source::New(1));
    cx.update_window(window, |_, window, cx| {
        main.update(cx, |main, cx| main.persist(window, cx));
        window.remove_window();
    })
    .unwrap();
    cx.run_until_parked();
    // as a tab is written after a connection was chosen for it in the toolbar
    let file = root.join("layout.json");
    let layout = fs::read_to_string(&file).unwrap();
    assert!(layout.contains("\"connection\""), "{layout}");
    let layout = layout
        .replace("\"connection\": null", "\"connection\": \"local\"")
        .replace("\"connection\":null", "\"connection\":\"local\"")
        .replace("\"resultsSide\": false", "\"resultsSide\": true")
        .replace("\"resultsSide\":false", "\"resultsSide\":true");
    fs::write(&file, layout).unwrap();

    let (window, main) = start(cx, &root);
    cx.update_window(window, |_, window, cx| {
        let shown = main.read(cx).session_shown(cx).connection;
        assert_eq!(shown.as_deref(), Some("local"));
        main.update(cx, |main, cx| main.persist(window, cx));
    })
    .unwrap();
    let layout = fs::read_to_string(&file).unwrap();
    assert!(
        layout.contains("local") && layout.contains("\"resultsSide\""),
        "{layout}"
    );
    assert!(
        !layout.contains("\"resultsSide\":false") && !layout.contains("\"resultsSide\": false")
    );
    fs::remove_dir_all(root).unwrap();
}

#[gpui_kit::test]
fn restart_and_a_broken_layout_bring_back_tabs_and_unsaved_text(cx: &mut TestAppContext) {
    setup(cx);
    let root = directory("restart");
    let data = Data::open(&root).unwrap();
    data.store
        .save_script("General", "Scripts/a.sql", b"select 1", None)
        .unwrap();
    let saved = script("Scripts/a.sql");
    let (window, main) = start(cx, &root);
    open(cx, window, &main, saved.clone());
    press(cx, window, "secondary-]");
    let new = Source::New(1);
    typed(cx, window, "select 2");
    cx.update_window(window, |_, window, cx| {
        window.dispatch_action(Box::new(layout::commands::ToggleNavigator), cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(window, |_, window, cx| {
        main.update(cx, |main, cx| main.persist(window, cx));
        window.remove_window();
    })
    .unwrap();
    cx.run_until_parked();

    let (window, main) = start(cx, &root);
    assert_eq!(cx.update(|cx| MainWindow::editors(cx).len()), 2);
    assert_eq!(text(cx, &saved), ("select 1".into(), false));
    assert_eq!(text(cx, &new), ("select 2".into(), true));
    cx.update_window(window, |_, window, cx| {
        // The hidden navigator stays hidden
        assert!(
            !main
                .read(cx)
                .dock()
                .read(cx)
                .is_dock_open(DockPlacement::Left)
        );
        window.dispatch_action(Box::new(layout::commands::ResetLayout), cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(window, |_, window, cx| {
        assert!(
            main.read(cx)
                .dock()
                .read(cx)
                .is_dock_open(DockPlacement::Left)
        );
        assert_eq!(MainWindow::editors(cx).len(), 2);
        window.remove_window();
    })
    .unwrap();
    cx.run_until_parked();

    fs::write(root.join("layout.json"), "{\"dock\": 1").unwrap();
    let (_, main) = start(cx, &root);
    assert_eq!(text(cx, &new), ("select 2".into(), true));
    cx.update(|cx| {
        assert_eq!(MainWindow::editors(cx).len(), 1);
        assert!(
            main.read(cx)
                .dock()
                .read(cx)
                .is_dock_open(DockPlacement::Left)
        );
    });
    assert_eq!(data.scripts("General"), ["Scripts/a.sql"]);
    fs::remove_dir_all(root).unwrap();
}

#[gpui_kit::test]
fn commands_save_and_ask_before_replacing_a_changed_file(cx: &mut TestAppContext) {
    setup(cx);
    let root = directory("save");
    let (window, main) = start(cx, &root);
    let data = Data::open(&root).unwrap();

    press(cx, window, "f3");
    typed(cx, window, "select 3");
    press(cx, window, "secondary-s");
    let source = script("Scripts/Script.sql");
    assert_eq!(text(cx, &source), ("select 3".into(), false));
    let (content, stamp) = data
        .store
        .read_script("General", "Scripts/Script.sql")
        .unwrap();
    assert_eq!(content, b"select 3");
    assert!(data.store.recovered().unwrap().0.is_empty());

    data.store
        .save_script("General", "Scripts/Script.sql", b"outside", Some(stamp))
        .unwrap();
    typed(cx, window, "4");
    press(cx, window, "secondary-s");
    assert!(dialog(cx, window));
    press(cx, window, "escape");
    let content = data
        .store
        .read_script("General", "Scripts/Script.sql")
        .unwrap()
        .0;
    assert_eq!(content, b"outside");

    // A file outside the workspace is written where it is
    let file = root.join("notes.sql");
    fs::write(&file, "select 5").unwrap();
    cx.update_window(window, |_, window, cx| {
        main.update(cx, |main, cx| main.open_file(file.clone(), window, cx));
    })
    .unwrap();
    cx.run_until_parked();
    typed(cx, window, "-- ");
    press(cx, window, "secondary-s");
    assert_eq!(fs::read_to_string(&file).unwrap(), "-- select 5");
    fs::remove_dir_all(root).unwrap();
}

#[gpui_kit::test]
fn palette_runs_a_command_and_pinned_tabs_stay(cx: &mut TestAppContext) {
    setup(cx);
    let root = directory("palette");
    let (window, main) = start(cx, &root);
    press(cx, window, "f3");
    press(cx, window, "secondary-3");
    assert!(dialog(cx, window));
    // The first command of the palette is a new script
    press(cx, window, "enter");
    assert!(!dialog(cx, window));
    assert_eq!(cx.update(|cx| MainWindow::editors(cx).len()), 2);

    cx.update_window(window, |_, window, cx| {
        window.dispatch_action(Box::new(layout::commands::PinTab), cx);
    })
    .unwrap();
    cx.run_until_parked();
    press(cx, window, "secondary-shift-w");
    cx.update(|cx| {
        let editors = MainWindow::editors(cx);
        assert_eq!(editors.len(), 1);
        assert_eq!(editors[0].read(cx).source(), &Source::New(2));
    });
    drop(main);
    fs::remove_dir_all(root).unwrap();
}

#[gpui_kit::test]
fn a_window_from_a_disconnected_screen_opens_on_the_first_one(cx: &mut TestAppContext) {
    setup(cx);
    let root = directory("monitor");
    let data = Data::open(&root).unwrap();
    fs::write(
        root.join("layout.json"),
        r#"{"window": [90000, 0, 900, 600]}"#,
    )
    .unwrap();
    cx.update(|cx| {
        let bounds = MainWindow::saved_bounds(&data, cx);
        assert_eq!(bounds.size, size(px(900.), px(600.)));
        assert!(cx.displays()[0].bounds().intersects(&bounds));
    });
    fs::remove_dir_all(root).unwrap();
}

#[gpui_kit::test]
fn the_value_panel_shows_the_selected_value(cx: &mut TestAppContext) {
    use bobr_ui::viewers::{Draft, Format};

    setup(cx);
    let root = directory("value");
    let (window, main) = start(cx, &root);
    let right = |cx: &mut TestAppContext| {
        cx.update(|cx| main.read(cx).dock().read(cx).has_dock(DockPlacement::Right))
    };
    assert!(!right(cx));
    let value = Draft::new(Some(b"{}".to_vec()), Format::Json, false);
    cx.update(|cx| layout::value::select(Some(value), cx));
    press(cx, window, "f7");
    assert!(right(cx));
    // another cell and none while the panel is open
    cx.update(|cx| layout::value::select(Some(Draft::new(None, Format::Plain, false)), cx));
    cx.run_until_parked();
    cx.update(|cx| layout::value::select(None, cx));
    cx.run_until_parked();
    press(cx, window, "f7");
    assert!(!right(cx));
    let _ = fs::remove_dir_all(root);
}

#[gpui_kit::test]
fn a_tab_is_chosen_with_a_click_and_closed_with_the_middle_button(cx: &mut TestAppContext) {
    setup(cx);
    let root = directory("cards");
    let data = Data::open(&root).unwrap();
    let sources = [script("Scripts/one.sql"), script("Scripts/two.sql")];
    for path in ["Scripts/one.sql", "Scripts/two.sql"] {
        data.store
            .save_script("General", path, b"select 1", None)
            .unwrap();
    }
    let (window, main) = start(cx, &root);
    for source in &sources {
        open(cx, window, &main, source.clone());
    }
    let tab = |cx: &mut TestAppContext, source: &Source| {
        let id = PanelId::from(editor(cx, source).entity_id());
        let mut cx = VisualTestContext::from_window(window, cx);
        // The selector of a test must be static
        cx.debug_bounds(format!("tab-{id:?}").leak())
            .expect("the tab is drawn")
    };
    let active = |cx: &mut TestAppContext| {
        cx.update(|cx| MainWindow::active_editor(cx).map(|editor| editor.read(cx).source().clone()))
    };
    assert_eq!(active(cx), Some(sources[1].clone()));
    let (first, second) = (tab(cx, &sources[0]), tab(cx, &sources[1]));
    assert!(first.right() <= second.left(), "{first:?} {second:?}");

    VisualTestContext::from_window(window, cx).simulate_click(first.center(), Modifiers::default());
    cx.run_until_parked();
    assert_eq!(active(cx), Some(sources[0].clone()));

    let mut visual = VisualTestContext::from_window(window, cx);
    let button = MouseButton::Middle;
    visual.simulate_mouse_down(second.center(), button, Modifiers::default());
    visual.simulate_mouse_up(second.center(), button, Modifiers::default());
    cx.run_until_parked();
    assert_eq!(cx.update(|cx| MainWindow::editors(cx).len()), 1);
    assert_eq!(active(cx), Some(sources[0].clone()));
    fs::remove_dir_all(root).unwrap();
}
