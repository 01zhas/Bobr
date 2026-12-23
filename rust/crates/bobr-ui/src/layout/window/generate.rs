//! Writes the script "Generate SQL" asked for into a new editor. Nothing is run.

use gpui_kit::{AppContext as _, Context, Window};

use super::MainWindow;
use crate::generate::{self, Generate};
use crate::objects::ObjectRef;

impl MainWindow {
    /// Reads on the main session of the database of the objects, as the properties do.
    pub(super) fn generate_sql(
        &mut self,
        what: Generate,
        objects: Vec<ObjectRef>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(active) = crate::connection::active(cx) else {
            return;
        };
        let Some(first) = objects.first() else {
            return;
        };
        if self.busy(window, cx) {
            return;
        }
        let database = first.database.clone();
        let script = cx.background_spawn(async move {
            let session = active.session_of(database.as_deref())?;
            generate::script(what, &objects, &active.worker, session)
        });
        cx.spawn_in(window, async move |this, cx| {
            let script = script.await;
            _ = this.update_in(cx, |this, window, cx| match script {
                Ok(script) if !script.is_empty() => this.open_sql(script, window, cx),
                Ok(_) => {}
                Err(message) => this.report(message, window, cx),
            });
        })
        .detach();
    }
}
