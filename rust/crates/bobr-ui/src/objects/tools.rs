//! A maintenance tool of PostgreSQL run on a whole database or on several selected objects, one
//! statement for each, with its time.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use bobr_catalog::ObjectKind;
use bobr_jdbc::protocol::Message;
use bobr_jdbc::supervisor::Session;
use futures_channel::mpsc;
use futures_util::StreamExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{App, Context, Entity, Window, div, px};

use super::pg::PgSource;
use super::{Action, KeepTask, ObjectRef, Source, statement};
use crate::connection::Active;
use crate::i18n::tr;

/// A statement of maintenance may take long on a large database.
const WAIT: Duration = Duration::from_secs(24 * 60 * 60);

fn of_kind(object: &ObjectRef) -> &'static [Action] {
    use Action::*;
    match object.kind {
        ObjectKind::Database => &[Vacuum, Analyze],
        ObjectKind::Table if object.under.is_none() => &[Vacuum, Analyze, Truncate],
        ObjectKind::ForeignTable => &[Analyze, Truncate],
        // only a materialized view can be refreshed; the server says so of another one
        ObjectKind::View => &[Refresh, Vacuum, Analyze],
        ObjectKind::Trigger => &[Enable, Disable],
        _ => &[],
    }
}

/// The tools which every one of the objects takes.
pub fn actions(objects: &[ObjectRef]) -> Vec<Action> {
    let Some((first, rest)) = objects.split_first() else {
        return Vec::new();
    };
    of_kind(first)
        .iter()
        .copied()
        .filter(|action| rest.iter().all(|other| of_kind(other).contains(action)))
        .collect()
}

/// The database whose session runs the statement; `None` for that of the connection.
fn database_of(object: &ObjectRef) -> Option<&str> {
    match object.kind {
        ObjectKind::Database => Some(&object.name),
        _ => object.database.as_deref(),
    }
}

fn label(object: &ObjectRef) -> String {
    let database = database_of(object).map(|database| format!("{database}: "));
    let schema = match object.schema.as_str() {
        "" => String::new(),
        schema => format!("{schema}."),
    };
    let under = object.under.as_ref();
    let under = under.map_or_else(String::new, |table| format!("{}.", table.name));
    // the database itself is not said twice
    let database = database.filter(|_| object.kind != ObjectKind::Database);
    format!(
        "{}{schema}{under}{}",
        database.unwrap_or_default(),
        object.name
    )
}

/// The statement of the tool for each object, with the options typed by the user.
pub fn statements(
    objects: &[ObjectRef],
    action: Action,
    options: &str,
) -> Result<Vec<String>, &'static str> {
    let fields = [options.to_owned()];
    objects
        .iter()
        .map(|object| {
            let type_name = match object.kind {
                ObjectKind::View => "MATERIALIZED VIEW",
                _ => "",
            };
            statement(object, type_name, action, &fields)
        })
        .collect()
}

/// Runs the statements, each on a session of the database of its object which commits by
/// itself. One which fails does not stop the others. `line` hears how each ended.
pub fn run(
    active: &Active,
    objects: &[ObjectRef],
    statements: &[String],
    cancel: &AtomicBool,
    line: &mut dyn FnMut(String),
) {
    let mut open: Vec<(Option<&str>, Session)> = Vec::new();
    for (object, sql) in objects.iter().zip(statements) {
        if cancel.load(Ordering::Relaxed) {
            line(tr("console.canceled"));
            break;
        }
        let database = database_of(object);
        let session = match open.iter().find(|(known, _)| *known == database) {
            Some(&(_, session)) => Ok(session),
            None => active.own_session(database).inspect(|&session| {
                open.push((database, session));
            }),
        };
        let started = Instant::now();
        let ended = session.and_then(|session| {
            let source = PgSource::new(active.worker.clone(), session, WAIT);
            source.apply(sql).map_err(|error| error.to_string())
        });
        let name = label(object);
        line(match ended {
            Ok(()) => format!("{name}: {} ms", started.elapsed().as_millis()),
            Err(error) => format!("{name}: {error}"),
        });
    }
    for (_, session) in open {
        let close = |request, session| Message::Disconnect { request, session };
        if let Ok(mut request) = active.worker.on(session, close) {
            _ = request.next_timeout(Duration::from_secs(60));
        }
    }
}

struct ToolsView {
    active: Arc<Active>,
    objects: Vec<ObjectRef>,
    action: Action,
    options: Entity<InputState>,
    keep: Option<KeepTask>,
    lines: Vec<String>,
    running: Option<Arc<AtomicBool>>,
}

/// Closing the dialog runs no further statement.
impl Drop for ToolsView {
    fn drop(&mut self) {
        if let Some(cancel) = &self.running {
            cancel.store(true, Ordering::Relaxed);
        }
    }
}

impl ToolsView {
    fn typed(&self, cx: &App) -> Result<Vec<String>, &'static str> {
        let options = self.options.read(cx).value();
        statements(&self.objects, self.action, &options)
    }

    fn start(&mut self, cx: &mut Context<Self>) {
        let Ok(statements) = self.typed(cx) else {
            return;
        };
        if self.running.is_some() {
            return;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        self.running = Some(cancel.clone());
        self.lines.clear();
        let (active, objects) = (self.active.clone(), self.objects.clone());
        let (sender, mut receiver) = mpsc::unbounded();
        // it may take hours, which is no work for the pool of short tasks
        std::thread::spawn(move || {
            run(&active, &objects, &statements, &cancel, &mut |line| {
                _ = sender.unbounded_send(line);
            });
        });
        cx.spawn(async move |this, cx| {
            while let Some(line) = receiver.next().await {
                let kept = this.update(cx, |this, cx| {
                    this.lines.push(line);
                    cx.notify();
                });
                if kept.is_err() {
                    return;
                }
            }
            _ = this.update(cx, |this, cx| {
                this.running = None;
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Keeps the statements as a task, when they all belong to one database.
    fn save(&mut self, cx: &mut Context<Self>) {
        let (Some(keep), Ok(statements)) = (&self.keep, self.typed(cx)) else {
            return;
        };
        let names: Vec<String> = self.objects.iter().map(label).collect();
        let name = format!("{} {}", tr(self.action.title()), names.join(", "));
        let saved = keep(&name, &statements.join(";\n"));
        self.lines = vec![saved.err().unwrap_or_else(|| tr("tasks.saved"))];
        cx.notify();
    }
}

impl Render for ToolsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let chosen = self.action;
        let buttons = actions(&self.objects).into_iter().map(|action| {
            Button::new(action.title())
                .label(tr(action.title()))
                .when(action == chosen, |button| button.primary())
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.action = action;
                    cx.notify();
                }))
        });
        let typed = self.typed(cx);
        let preview = match &typed {
            Ok(statements) => statements.join(";\n"),
            Err(why) => tr(why),
        };
        let idle = self.running.is_none() && typed.is_ok();
        let options = !matches!(chosen, Action::Refresh | Action::Enable | Action::Disable);
        let lines = self.lines.iter().map(|line| div().child(line.clone()));
        v_flex()
            .gap_2()
            .child(h_flex().gap_1().children(buttons))
            .children(options.then(|| Input::new(&self.options)))
            .child(
                div()
                    .id("statements")
                    .max_h(px(160.))
                    .overflow_y_scroll()
                    .font_family(cx.theme().mono_font_family.clone())
                    .text_xs()
                    .child(preview),
            )
            .when(chosen.irreversible(), |view| {
                view.child(
                    div()
                        .text_color(cx.theme().danger)
                        .child(tr("objects.irreversible")),
                )
            })
            .child(
                div()
                    .id("lines")
                    .max_h(px(200.))
                    .overflow_y_scroll()
                    .text_xs()
                    .children(lines),
            )
            .child(
                h_flex()
                    .gap_2()
                    .justify_end()
                    .child(
                        Button::new("run")
                            .primary()
                            .label(tr("objects.execute"))
                            .disabled(!idle)
                            .on_click(cx.listener(|this, _, _, cx| this.start(cx))),
                    )
                    .children(self.keep.is_some().then(|| {
                        Button::new("save-task")
                            .label(tr("tasks.save"))
                            .disabled(!idle)
                            .on_click(cx.listener(|this, _, _, cx| this.save(cx)))
                    }))
                    .children(self.running.clone().map(|cancel| {
                        Button::new("stop")
                            .label(tr("button.cancel"))
                            .on_click(move |_, _, _| cancel.store(true, Ordering::Relaxed))
                    }))
                    .child(
                        Button::new("close")
                            .label(tr("transfer.close"))
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    ),
            )
    }
}

/// The dialog of the tools for the objects. `keep` saves the statements as a task and is given
/// only when they can run on one session.
pub fn show(
    active: Arc<Active>,
    objects: Vec<ObjectRef>,
    keep: Option<KeepTask>,
    window: &mut Window,
    cx: &mut App,
) {
    let Some(&action) = actions(&objects).first() else {
        return;
    };
    let view = cx.new(|cx| ToolsView {
        options: cx.new(|cx| InputState::new(window, cx).placeholder(tr("objects.tools.options"))),
        active,
        objects,
        action,
        keep,
        lines: Vec::new(),
        running: None,
    });
    window.open_dialog(cx, move |dialog, _, _| {
        dialog
            .title(tr("navigator.tools"))
            .w(px(620.))
            .child(view.clone())
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tool_is_offered_when_every_object_takes_it() {
        let table = ObjectRef::new(ObjectKind::Table, "public", "a");
        let view = ObjectRef::new(ObjectKind::View, "public", "v");
        assert_eq!(
            actions(&[table.clone(), view.clone()]),
            [Action::Vacuum, Action::Analyze]
        );
        let database = ObjectRef::new(ObjectKind::Database, "", "shop");
        assert_eq!(
            statements(
                std::slice::from_ref(&database),
                Action::Vacuum,
                "full, analyze"
            )
            .unwrap(),
            ["VACUUM (FULL, ANALYZE)"]
        );
        assert_eq!(
            statements(&[database], Action::Analyze, "").unwrap(),
            ["ANALYZE"]
        );
        assert_eq!(
            statements(&[table, view], Action::Analyze, "").unwrap(),
            [r#"ANALYZE "public"."a""#, r#"ANALYZE "public"."v""#]
        );
        assert!(actions(&[]).is_empty());
    }
}
