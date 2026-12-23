//! What happens to connections by itself: keep-alive and idle disconnect, as
//! `DataSourceMonitorJob` of DBeaver does them.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use bobr_jdbc::execution::ping;
use gpui_kit::component::WindowExt as _;
use gpui_kit::prelude::*;
use gpui_kit::{Context, Task, Window};

use super::MainWindow;
use crate::connection::{self, Active};
use crate::i18n::tr;

/// How often the connections are looked at.
const EVERY: Duration = Duration::from_secs(3);
const ANSWER_WAIT: Duration = Duration::from_secs(20);

#[derive(Default)]
pub(super) struct Monitor {
    /// The last input of the user, or the last moment something ran.
    activity: Option<Instant>,
    /// When each connection was last asked whether it lives, by its generation.
    pinged: HashMap<u64, Instant>,
    /// Those whose answer is awaited.
    asking: HashSet<u64>,
}

/// Whether `seconds` have passed since `then`.
fn passed(now: Instant, then: Instant, seconds: Option<i32>) -> bool {
    seconds
        .and_then(|seconds| u64::try_from(seconds).ok())
        .is_some_and(|seconds| now.duration_since(then) > Duration::from_secs(seconds))
}

impl MainWindow {
    pub(super) fn watch(window: &mut Window, cx: &mut Context<Self>) -> Task<()> {
        cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(EVERY).await;
                let looked = this.update_in(cx, |this, window, cx| this.look(window, cx));
                if looked.is_err() {
                    break;
                }
            }
        })
    }

    /// The user did something.
    pub(super) fn touched(&mut self, cx: &mut Context<Self>) {
        self.monitor.activity = Some(cx.background_executor().now());
    }

    fn look(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let now = cx.background_executor().now();
        let open: Vec<Arc<Active>> = connection::global(cx).read(cx).all().to_vec();
        if open.iter().any(|a| self.console.running(a.generation)) {
            self.monitor.activity = Some(now);
        }
        let activity = *self.monitor.activity.get_or_insert(now);
        for active in open {
            let generation = active.generation;
            if self.console.running(generation) {
                continue;
            }
            // Changes which are not committed are never thrown away by itself
            if passed(now, activity, active.behavior.idle_disconnect)
                && self.console.pending_of(generation) == 0
                && !window.has_active_dialog(cx)
            {
                self.log(
                    format!("{} {}", tr("console.idle_disconnected"), active.name),
                    cx,
                );
                self.close_connection(active, window, cx);
                continue;
            }
            let last = *self.monitor.pinged.entry(generation).or_insert(now);
            if passed(now, last, active.behavior.keep_alive)
                && self.monitor.asking.insert(generation)
            {
                self.keep_alive(active, window, cx);
            }
        }
    }

    fn keep_alive(&mut self, active: Arc<Active>, window: &mut Window, cx: &mut Context<Self>) {
        let generation = active.generation;
        let task = cx.background_spawn(async move {
            let mut failed = None;
            for session in active.sessions() {
                if let Err(error) = ping(&active.worker, session, ANSWER_WAIT) {
                    failed = Some(format!("{}: {error}", active.name));
                }
            }
            failed
        });
        cx.spawn_in(window, async move |this, cx| {
            let failed = task.await;
            _ = this.update(cx, |this, cx| {
                this.monitor.asking.remove(&generation);
                let now = cx.background_executor().now();
                this.monitor.pinged.insert(generation, now);
                if let Some(error) = failed {
                    this.log(format!("{} {error}", tr("console.keep_alive_failed")), cx);
                }
            });
        })
        .detach();
    }
}
