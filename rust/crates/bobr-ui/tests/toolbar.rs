//! The toolbar and the status line, headless.

use std::fs;

use bobr_ui::layout::status::caret;
use bobr_ui::layout::toolbar::Session;
use bobr_ui::layout::{self, MainWindow, Source, data::Data};
use gpui_kit::prelude::*;
use gpui_kit::{TestAppContext, px, size};

#[gpui_kit::test]
fn the_status_line_follows_the_caret_and_the_selection(cx: &mut TestAppContext) {
    cx.update(|cx| {
        bobr_ui::init(cx);
        layout::init(cx);
    });
    let root = std::env::temp_dir().join(format!("bobr-toolbar-{}", Data::buffer_id()));
    fs::create_dir_all(&root).unwrap();
    let data = Data::open(&root).unwrap();
    let mut main = None;
    let window = cx.open_window(size(px(1200.), px(800.)), |window, cx| {
        let view = cx.new(|cx| MainWindow::new(data, window, cx));
        main = Some(view.clone());
        gpui_kit::base::Root::new(view, window, cx)
    });
    let (window, main) = (window.into(), main.unwrap());
    cx.update_window(window, |_, window, cx| {
        main.update(cx, |main, cx| main.open(Source::New(1), window, cx));
    })
    .unwrap();
    cx.run_until_parked();
    cx.simulate_input(window, "один");
    cx.simulate_keystrokes(window, "enter");
    cx.simulate_input(window, "two");
    cx.run_until_parked();
    let read = |cx: &mut TestAppContext| {
        cx.update(|cx| caret(&MainWindow::active_editor(cx).expect("an editor"), cx))
    };
    // Characters, not bytes
    assert_eq!(read(cx).position, "2 : 4 : 8");
    assert_eq!(read(cx).selection, None);
    cx.simulate_keystrokes(window, "shift-up");
    cx.run_until_parked();
    assert_eq!(read(cx).position, "1 : 4 : 3");
    assert_eq!(read(cx).selection.as_deref(), Some("Sel: 5 | 2"));

    let session = Session {
        connection: Some("local".to_owned()),
        connected: true,
        ..Session::default()
    };
    cx.update(|cx| main.update(cx, |main, cx| main.set_session(session.clone(), cx)));
    cx.run_until_parked();
    assert_eq!(cx.update(|cx| main.read(cx).session().clone()), session);
    fs::remove_dir_all(root).unwrap();
}
