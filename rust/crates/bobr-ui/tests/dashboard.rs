//! The dashboard tab over a server which only counts the questions.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use bobr_ui::dashboard::view::{DashboardPanel, Place, read_file};
use bobr_ui::dashboard::{Item, KINDS, PERIOD, Sets};
use gpui_kit::prelude::*;
use gpui_kit::{TestAppContext, px, size};

#[gpui_kit::test]
fn reads_while_it_is_open(cx: &mut TestAppContext) {
    cx.update(bobr_ui::init);
    let asked = Arc::new(AtomicUsize::new(0));
    let seen = asked.clone();
    let mut panel = None;
    let window = cx.open_window(size(px(1000.), px(700.)), |window, cx| {
        let load: bobr_ui::erd::view::Load = Arc::new(move |_| {
            let n = seen.fetch_add(1, Ordering::SeqCst).to_string();
            Ok(vec![
                vec!["a".to_owned(), n.clone()],
                vec!["b".to_owned(), n],
            ])
        });
        let made =
            cx.new(|cx| DashboardPanel::new(load, 1, Place::Connection("p/c".to_owned()), cx));
        panel = Some(made.clone());
        gpui_kit::base::Root::new(made, window, cx)
    });
    let panel = panel.unwrap();
    cx.run_until_parked();
    assert_eq!(asked.load(Ordering::SeqCst), 3, "the three standard ones");
    let item = Item {
        id: "Mine".to_owned(),
        sql: "select 1 as a".to_owned(),
        delta: false,
        rows: false,
        unit: "integer".to_owned(),
    };
    cx.update(|cx| panel.update(cx, |panel, cx| panel.add(item, cx)));
    for kind in KINDS {
        cx.update(|cx| cx.global_mut::<Sets>().of_mut("p/c").set_kind("Mine", kind));
        cx.executor().advance_clock(PERIOD);
        cx.run_until_parked();
        cx.update_window(window.into(), |_, window, cx| window.draw(cx).clear(cx))
            .unwrap();
    }
    cx.update(|cx| {
        let points = panel.read(cx).series("Mine").map(|s| s.points.len());
        assert_eq!(points, Some(4));
    });

    // the set of the connection is saved as a file of the project, which then keeps the changes
    let folder = std::env::temp_dir().join(format!("bobr-dashboards-{}", std::process::id()));
    _ = std::fs::remove_dir_all(&folder);
    cx.update(|cx| {
        panel.update(cx, |panel, cx| {
            panel.saves_to(folder.clone(), "c".to_owned());
            panel.save_as("Mine", cx);
            panel.change(cx, |choice| choice.period = 10);
        })
    });
    let file = folder.join("Mine.bobr-dashboard");
    let (connection, saved) = read_file(&file).unwrap();
    assert_eq!(
        (connection.as_str(), saved.period, saved.custom.len()),
        ("c", 10, 1)
    );
    cx.update(|cx| {
        assert_eq!(*panel.read(cx).place(), Place::File(file.clone()));
        assert_eq!(Sets::get(cx).of("p/c").period, 0);
    });
    _ = std::fs::remove_dir_all(&folder);

    // the tab is gone, so are the questions
    drop(panel);
    cx.update_window(window.into(), |_, window, _| window.remove_window())
        .unwrap();
    cx.run_until_parked();
    let before = asked.load(Ordering::SeqCst);
    cx.executor().advance_clock(PERIOD * 5);
    cx.run_until_parked();
    assert_eq!(asked.load(Ordering::SeqCst), before);
}
