//! An element of DBeaver whose function is not ready yet. It stands in its place and looks like the
//! real one, but only says that it does nothing yet. The rules are in `docs/bobr/ui-style.md`.
//!
//! A stub is the action [`NotReady`], so it fits a button, a menu entry and a key alike:
//!
//! ```ignore
//! menu.menu(tr("command.print"), NotReady::new("command.print", 280).boxed_clone())
//! command("print", ce("print"), "command.print", NotReady::new("command.print", 280), true)
//! ```
//!
//! `tools/bobr/ui/elements.py` finds every `NotReady::new` and checks its issue against
//! `docs/bobr/ui-elements.tsv`, so write both arguments as literals.

use gpui_kit::component::{WindowExt as _, notification::Notification};
use gpui_kit::{Action, App};

use crate::i18n::tr;

/// Says that the function `name`, a key of `locales/`, waits for the Linear issue `BOBR-<issue>`.
#[derive(Debug, Clone, PartialEq, Eq, Action)]
#[action(namespace = bobr, no_json)]
pub struct NotReady {
    name: &'static str,
    issue: u16,
}

impl NotReady {
    pub const fn new(name: &'static str, issue: u16) -> Self {
        Self { name, issue }
    }

    pub fn message(&self) -> String {
        rust_i18n::t!(
            "stub.not_ready",
            name = tr(self.name),
            issue = format!("BOBR-{}", self.issue)
        )
        .into_owned()
    }
}

/// Answers the stubs of every window.
pub(crate) fn init(cx: &mut App) {
    cx.on_action(|stub: &NotReady, cx| {
        let message = stub.message();
        // Later, because the window is busy with the action now
        cx.defer(move |cx| {
            let Some(window) = cx.active_window() else {
                return;
            };
            _ = window.update(cx, |_, window, cx| {
                // One place for all stubs: a second click replaces the message
                window.push_notification(Notification::info(message).id::<NotReady>(), cx);
            });
        });
    });
}
