//! The dashboard tab over a server which only counts the questions.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use bobr_ui::dashboard::view::DashboardPanel;
use bobr_ui::dashboard::{Choice, Item, KINDS, PERIOD};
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
        let made = cx.new(|cx| DashboardPanel::new(load, 1, cx));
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
    };
    cx.update(|cx| panel.update(cx, |panel, cx| panel.add(item, cx)));
    for kind in KINDS {
        cx.update(|cx| cx.global_mut::<Choice>().set_kind("Mine", kind));
        cx.executor().advance_clock(PERIOD);
        cx.run_until_parked();
        cx.update_window(window.into(), |_, window, cx| window.draw(cx).clear(cx))
            .unwrap();
    }
    cx.update(|cx| {
        let points = panel.read(cx).series("Mine").map(|s| s.points.len());
        assert_eq!(points, Some(4));
    });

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
