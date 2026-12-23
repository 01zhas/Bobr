//! A new schema, database, role, table, view, sequence or extension: its fields, the statement
//! they make, and the dialog which runs it after the user has seen it.

use std::sync::Arc;

use bobr_catalog::ObjectKind;
use bobr_providers::pg::{literal, quote_identifier as quote};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Sizable as _, WindowExt as _, v_flex,
};
use gpui_kit::prelude::*;
use gpui_kit::{App, Context, Entity, SharedString, Subscription, Window, div};

use super::Source;
use super::changes::{Refusal, attributes};
use crate::i18n::tr;

/// The kinds which can be made here.
pub fn creatable(kind: ObjectKind) -> bool {
    !fields(kind).is_empty()
}

/// The catalog keys of the fields of a new object of `kind`; the first one is its name.
pub fn fields(kind: ObjectKind) -> &'static [&'static str] {
    use ObjectKind::*;
    match kind {
        Schema | Database => &["objects.field.name", "objects.field.owner"],
        Role => &[
            "objects.field.name",
            "objects.field.password",
            "objects.field.attributes",
            "objects.field.member_of",
        ],
        Table => &["objects.field.name", "objects.field.columns"],
        View => &["objects.field.name", "objects.field.query"],
        Sequence | Extension => &["objects.field.name"],
        _ => &[],
    }
}

/// SQL of the user's own must not end the statement it is put into.
fn inside(text: &str) -> Result<&str, Refusal> {
    let text = text.trim();
    if text.is_empty() {
        Err("objects.refused.empty")
    } else if text.contains(';') || text.contains("--") || text.contains("/*") {
        Err("objects.refused.sql")
    } else {
        Ok(text)
    }
}

/// The statement which makes the object. `schema` is where it goes, for what belongs to one.
pub fn statement(kind: ObjectKind, schema: &str, values: &[String]) -> Result<String, Refusal> {
    let value = |at: usize| values.get(at).map_or("", |text| text.as_str());
    let name = value(0);
    if name.trim().is_empty() {
        return Err("objects.refused.empty");
    }
    let target = if schema.is_empty() {
        quote(name)
    } else {
        format!("{}.{}", quote(schema), quote(name))
    };
    let owned = |word: &str| match value(1) {
        "" => String::new(),
        owner => format!(" {word} {}", quote(owner)),
    };
    Ok(match kind {
        ObjectKind::Schema => format!("CREATE SCHEMA {}{}", quote(name), owned("AUTHORIZATION")),
        ObjectKind::Database => format!("CREATE DATABASE {}{}", quote(name), owned("OWNER")),
        ObjectKind::Role => {
            let mut sql = format!("CREATE ROLE {}", quote(name));
            if !value(1).is_empty() {
                sql.push_str(&format!(" PASSWORD {}", literal(value(1))));
            }
            if !value(2).trim().is_empty() {
                sql.push_str(&format!(" {}", attributes(value(2))?));
            }
            let groups: Vec<String> = value(3)
                .split(',')
                .map(str::trim)
                .filter(|group| !group.is_empty())
                .map(quote)
                .collect();
            if !groups.is_empty() {
                sql.push_str(&format!(" IN ROLE {}", groups.join(", ")));
            }
            sql
        }
        ObjectKind::Table => format!("CREATE TABLE {target} ({})", inside(value(1))?),
        ObjectKind::View => {
            let query = inside(value(1))?;
            let first = query.split_whitespace().next().unwrap_or_default();
            if !first.eq_ignore_ascii_case("select") && !first.eq_ignore_ascii_case("with") {
                return Err("objects.refused.query");
            }
            format!("CREATE VIEW {target} AS {query}")
        }
        ObjectKind::Sequence => format!("CREATE SEQUENCE {target}"),
        ObjectKind::Extension => format!("CREATE EXTENSION {}", quote(name)),
        _ => return Err("objects.refused.unread"),
    })
}

/// Called after the statement ran.
pub type Done = Box<dyn Fn(&mut Window, &mut App)>;

/// The form of a new object.
pub struct CreateView {
    kind: ObjectKind,
    schema: String,
    source: Arc<dyn Source>,
    fields: Vec<Entity<InputState>>,
    running: bool,
    error: Option<SharedString>,
    done: Done,
    _subscriptions: Vec<Subscription>,
}

impl CreateView {
    pub fn new(
        kind: ObjectKind,
        schema: String,
        source: Arc<dyn Source>,
        done: Done,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut subscriptions = Vec::new();
        let fields = fields(kind)
            .iter()
            .map(|label| {
                let input = cx.new(|cx| InputState::new(window, cx).placeholder(tr(label)));
                if *label == "objects.field.password" {
                    input.update(cx, |input, cx| input.set_masked(true, window, cx));
                }
                subscriptions.push(cx.subscribe(&input, |_, _, event: &InputEvent, cx| {
                    if matches!(event, InputEvent::Change) {
                        cx.notify();
                    }
                }));
                input
            })
            .collect();
        Self {
            kind,
            schema,
            source,
            fields,
            running: false,
            error: None,
            done,
            _subscriptions: subscriptions,
        }
    }

    pub fn fill(&mut self, field: usize, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(input) = self.fields.get(field) {
            input.update(cx, |input, cx| input.set_value(text.to_owned(), window, cx));
            cx.notify();
        }
    }

    fn texts(&self, cx: &App) -> Vec<String> {
        self.fields
            .iter()
            .map(|field| field.read(cx).value().to_string())
            .collect()
    }

    /// The statement the form would run, or why there is none. A password is not shown.
    pub fn preview(&self, cx: &App) -> Result<String, String> {
        let mut texts = self.texts(cx);
        if self.kind == ObjectKind::Role
            && let Some(password) = texts.get_mut(1).filter(|text| !text.is_empty())
        {
            *password = "***".to_owned();
        }
        statement(self.kind, &self.schema, &texts).map_err(tr)
    }

    /// What the database said about the last try.
    pub fn problem(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// Runs the statement of the preview.
    pub fn confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Ok(sql) = statement(self.kind, &self.schema, &self.texts(cx)) else {
            return;
        };
        if self.running {
            return;
        }
        self.running = true;
        self.error = None;
        cx.notify();
        let source = self.source.clone();
        let run = cx.background_spawn(async move { source.apply(&sql) });
        cx.spawn_in(window, async move |this, cx| {
            let result = run.await;
            _ = this.update_in(cx, |this, window, cx| {
                this.running = false;
                match result {
                    Ok(()) => {
                        window.close_dialog(cx);
                        (this.done)(window, cx);
                    }
                    Err(error) => this.error = Some(error.to_string().into()),
                }
                cx.notify();
            });
        })
        .detach();
    }
}

impl Render for CreateView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let preview = self.preview(cx);
        let ready = preview.is_ok() && !self.running;
        v_flex()
            .gap_2()
            .children(self.fields.iter().map(|field| Input::new(field).small()))
            .child(
                div()
                    .font_family(cx.theme().mono_font_family.clone())
                    .child(preview.unwrap_or_else(|why| why)),
            )
            .when_some(self.error.clone(), |view, error| {
                view.child(div().text_color(cx.theme().danger).child(error))
            })
            .child(
                Button::new("execute")
                    .small()
                    .primary()
                    .disabled(!ready)
                    .label(tr("objects.execute"))
                    .on_click(cx.listener(|this, _, window, cx| this.confirm(window, cx))),
            )
    }
}
