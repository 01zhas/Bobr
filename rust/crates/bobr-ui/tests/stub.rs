//! The stub of a function which is not ready, headless: a click says so and does nothing else.

use bobr_ui::components::stub::NotReady;
use bobr_ui::i18n;
use gpui_kit::component::{WindowExt as _, button::Button};
use gpui_kit::prelude::*;
use gpui_kit::{Action as _, Context, TestAppContext, Window, div, px, size};

struct Stubs;

impl Render for Stubs {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(
            Button::new("stub")
                .label("Print")
                .debug_selector(|| "stub".to_owned())
                .on_click(|_, window, cx| {
                    window.dispatch_action(NotReady::new("menu.copy", 280).boxed_clone(), cx)
                }),
        )
    }
}

#[gpui_kit::test]
fn a_stub_says_that_it_is_not_ready(cx: &mut TestAppContext) {
    cx.update(|cx| {
        bobr_ui::init(cx);
        i18n::set_locale("en");
        cx.set_reduce_motion(true);
    });
    let window = cx.open_window(size(px(600.), px(400.)), |window, cx| {
        let view = cx.new(|_| Stubs);
        gpui_kit::base::Root::new(view, window, cx)
    });
    let mut cx = gpui_kit::VisualTestContext::from_window(window.into(), cx);
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    let button = cx.debug_bounds("stub").expect("the button is drawn");
    for _ in 0..2 {
        cx.simulate_click(button.center(), Default::default());
        cx.run_until_parked();
    }
    // The second click replaced the message
    cx.update(|window, cx| assert_eq!(window.notifications(cx).len(), 1));
    assert_eq!(
        NotReady::new("menu.copy", 280).message(),
        "“Copy name” is not ready yet, nothing was changed. It is planned as BOBR-280."
    );
}
