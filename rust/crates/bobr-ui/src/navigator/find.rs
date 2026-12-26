//! The two searches of `ui.search` on the server: objects of the database by name, also in
//! schemas which the tree has not read, and a value in the rows of tables.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use bobr_catalog::{ObjectKind, Segment};
use bobr_providers::pg;
use bobr_providers::pg::search::{self, DataOutcome, DataQuery, Found, Match, ObjectQuery};
use futures_channel::mpsc;
use futures_util::StreamExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Selectable as _, WindowExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::*;
use gpui_kit::{App, Context, Entity, Focusable as _, SharedString, Subscription, Window, div, px};

use super::model::{Node, View};
use super::view::TreePanel;
use crate::connection::{self, Active};
use crate::i18n::tr;
use crate::layout::panels::{self, Request};

const TIMEOUT: Duration = Duration::from_secs(600);
/// Rows of one table which a search of data counts.
const DATA_ROWS: &str = "10";
const OBJECTS: &str = "100";

/// What the cursor of the navigator says the search is about.
#[derive(Clone, Debug, Default)]
pub struct Scope {
    /// The project and the id of the connection; the active one without.
    pub connection: Option<(String, String)>,
    /// The database, when it is not that of the connection.
    pub database: Option<String>,
    pub schema: Option<String>,
    /// Only these tables of the schema are searched for data.
    pub tables: Vec<String>,
}

enum Row {
    Object(Found),
    Table {
        schema: String,
        table: String,
        rows: u64,
        sql: String,
    },
}

enum Said {
    Row(Row),
    Ended(Result<DataOutcome, String>),
}

/// The dialog of the two searches.
pub struct Find {
    data: bool,
    scope: Scope,
    text: Entity<InputState>,
    schema: Entity<InputState>,
    max: Entity<InputState>,
    matching: Match,
    case_sensitive: bool,
    comments: bool,
    definitions: bool,
    kinds: Vec<ObjectKind>,
    indexed_only: bool,
    numbers: bool,
    lobs: bool,
    foreign: bool,
    rows: Vec<Row>,
    message: String,
    /// Set while a search runs; setting the flag cancels it.
    running: Option<Arc<AtomicBool>>,
    /// The connection of the rows, so that a click goes to it.
    target: Option<Arc<Active>>,
    _subscription: Subscription,
}

impl Drop for Find {
    fn drop(&mut self) {
        if let Some(cancel) = &self.running {
            cancel.store(true, Ordering::Relaxed);
        }
    }
}

fn input(value: &str, window: &mut Window, cx: &mut Context<Find>) -> Entity<InputState> {
    let value = value.to_owned();
    cx.new(|cx| InputState::new(window, cx).default_value(value))
}

fn kind_label(kind: ObjectKind) -> SharedString {
    tr(match kind {
        ObjectKind::Table => "find.tables",
        ObjectKind::Column => "find.columns",
        ObjectKind::Key => "find.constraints",
        ObjectKind::Procedure => "find.procedures",
        ObjectKind::Schema => "find.schemas",
        _ => "find.data_types",
    })
    .into()
}

impl Find {
    fn new(scope: Scope, data: bool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let text = cx.new(|cx| InputState::new(window, cx).placeholder(tr("find.text")));
        let subscription = cx.subscribe_in(&text, window, |this, _, event, window, cx| {
            if let InputEvent::PressEnter { .. } = event {
                this.start(window, cx);
            }
        });
        let schema = scope.schema.clone().unwrap_or_default();
        Self {
            data,
            schema: input(&schema, window, cx),
            max: input(if data { DATA_ROWS } else { OBJECTS }, window, cx),
            scope,
            text,
            matching: Match::default(),
            case_sensitive: false,
            comments: false,
            definitions: false,
            kinds: search::KINDS.to_vec(),
            indexed_only: false,
            numbers: false,
            lobs: false,
            foreign: false,
            rows: Vec::new(),
            message: String::new(),
            running: None,
            target: None,
            _subscription: subscription,
        }
    }

    pub fn set_text(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let text = text.to_owned();
        self.text
            .update(cx, |input, cx| input.set_value(text, window, cx));
    }

    pub fn set_schema(&mut self, schema: &str, window: &mut Window, cx: &mut Context<Self>) {
        let schema = schema.to_owned();
        self.schema
            .update(cx, |input, cx| input.set_value(schema, window, cx));
    }

    /// The found rows as they are shown.
    pub fn found(&self) -> Vec<String> {
        self.rows.iter().map(label).collect()
    }

    pub fn running(&self) -> bool {
        self.running.is_some()
    }

    pub fn message(&self) -> &str {
        &self.message
    }

    pub fn cancel(&mut self) {
        if let Some(cancel) = &self.running {
            cancel.store(true, Ordering::Relaxed);
        }
    }

    fn connection(&self, cx: &mut App) -> Option<Arc<Active>> {
        match &self.scope.connection {
            Some((project, id)) => connection::global(cx)
                .read(cx)
                .all()
                .iter()
                .find(|a| a.project == *project && a.id == *id)
                .cloned(),
            None => connection::active(cx),
        }
    }

    /// Runs the search of the shown page; a running one is canceled first.
    pub fn start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.cancel();
        let text = self.text.read(cx).value().to_string();
        if text.is_empty() {
            return;
        }
        let Some(active) = self.connection(cx) else {
            self.message = tr("find.not_connected");
            return cx.notify();
        };
        if active.driver.provider != pg::ID {
            self.message = tr("find.only_postgresql");
            return cx.notify();
        }
        let schema = self.schema.read(cx).value().trim().to_owned();
        let max = self.max.read(cx).value().trim().parse::<u64>().ok();
        let Some(max) = max.filter(|&max| max > 0) else {
            self.message = tr("find.wrong_max");
            return cx.notify();
        };
        self.rows.clear();
        self.message.clear();
        self.target = Some(active.clone());
        let cancel = Arc::new(AtomicBool::new(false));
        self.running = Some(cancel.clone());
        let database = self.scope.database.clone();
        let objects = ObjectQuery {
            mask: text.clone(),
            matching: self.matching,
            case_sensitive: self.case_sensitive,
            comments: self.comments,
            definitions: self.definitions,
            kinds: self.kinds.clone(),
            schema: Some(schema.clone()).filter(|s| !s.is_empty()),
            max: usize::try_from(max).unwrap_or(usize::MAX),
        };
        let values = self.data.then(|| DataQuery {
            text,
            // the tables of the cursor belong to its schema and to no other
            tables: match self.scope.schema.as_deref() == Some(schema.as_str()) {
                true => self.scope.tables.clone(),
                false => Vec::new(),
            },
            schema,
            case_sensitive: self.case_sensitive,
            indexed_only: self.indexed_only,
            numbers: self.numbers,
            lobs: self.lobs,
            foreign: self.foreign,
            max_rows: max,
        });
        let (sender, mut receiver) = mpsc::unbounded();
        // a search of data may take minutes, which is no work for the pool of short ones
        thread::spawn(move || {
            let result = active.session_of(database.as_deref()).and_then(|session| {
                let worker = &active.worker;
                match values {
                    Some(query) => {
                        let mut hit = |hit: search::TableHits| {
                            _ = sender.unbounded_send(Said::Row(Row::Table {
                                schema: hit.schema,
                                table: hit.table,
                                rows: hit.rows,
                                sql: hit.sql,
                            }));
                        };
                        search::data(worker, session, &query, &cancel, TIMEOUT, &mut hit)
                    }
                    None => {
                        search::objects(worker, session, &objects, &cancel, TIMEOUT).map(|found| {
                            for found in found {
                                _ = sender.unbounded_send(Said::Row(Row::Object(found)));
                            }
                            DataOutcome::default()
                        })
                    }
                }
                .map_err(|error| error.report())
            });
            let canceled = cancel.load(Ordering::Relaxed);
            let result = match canceled {
                true => Err(tr("find.canceled")),
                false => result,
            };
            _ = sender.unbounded_send(Said::Ended(result));
        });
        cx.spawn_in(window, async move |this, cx| {
            while let Some(said) = receiver.next().await {
                let kept = this.update(cx, |this, cx| {
                    this.take(said);
                    cx.notify();
                });
                if kept.is_err() {
                    return;
                }
            }
        })
        .detach();
        cx.notify();
    }

    fn take(&mut self, said: Said) {
        match said {
            Said::Row(row) => self.rows.push(row),
            Said::Ended(result) => {
                self.running = None;
                let found = format!("{}: {}", tr("navigator.found"), self.rows.len());
                self.message = match result {
                    Ok(outcome) => {
                        let failed = outcome.failed.first().map(|(table, error)| {
                            let count = outcome.failed.len();
                            format!("   {} {count}: {table}: {error}", tr("find.failed"))
                        });
                        found + &failed.unwrap_or_default()
                    }
                    Err(message) => message,
                };
            }
        }
    }

    /// Shows the object of a row in the navigator, or the rows of a table in a new editor.
    pub fn open_row(&mut self, at: usize, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(row), Some(active)) = (self.rows.get(at), self.target.clone()) else {
            return;
        };
        let database = self.scope.database.clone();
        let mut path: Vec<Segment> = database
            .iter()
            .map(|name| Segment::new(ObjectKind::Database, name.as_str()))
            .collect();
        match row {
            Row::Object(found) => {
                if !found.schema.is_empty() {
                    path.push(Segment::new(ObjectKind::Schema, found.schema.as_str()));
                }
                if let Some((kind, parent)) = &found.parent {
                    path.push(Segment::new(*kind, parent.as_str()));
                }
                path.push(Segment::new(found.kind, found.name.as_str()));
            }
            // an editor runs in the database of the connection only
            Row::Table { sql, .. } if database.is_none() => {
                let sql = sql.clone();
                window.close_dialog(cx);
                connection::global(cx).update(cx, |all, cx| all.select(active.generation, cx));
                return panels::request(Request::Sql(sql), window, cx);
            }
            Row::Table { schema, table, .. } => {
                path.push(Segment::new(ObjectKind::Schema, schema.as_str()));
                path.push(Segment::new(ObjectKind::Table, table.as_str()));
            }
        }
        let node = Node::Object {
            project: active.project.clone(),
            id: active.id.clone(),
            path,
        };
        if let Some(panel) = TreePanel::of(View::Connections, cx) {
            window.close_dialog(cx);
            panel.update(cx, |panel, cx| panel.reveal_later(node, cx));
        }
    }

    fn check(
        &self,
        key: &'static str,
        checked: bool,
        set: fn(&mut Self, bool),
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        Checkbox::new(key)
            .label(tr(key))
            .checked(checked)
            .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                set(this, *checked);
                cx.notify();
            }))
    }

    fn page(&self, data: bool, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let key = if data { "find.data" } else { "find.objects" };
        Button::new(key)
            .label(tr(key))
            .ghost()
            .selected(self.data == data)
            .on_click(cx.listener(move |this, _, window, cx| {
                this.cancel();
                this.data = data;
                this.rows.clear();
                this.message.clear();
                let max = if data { DATA_ROWS } else { OBJECTS };
                this.max
                    .update(cx, |input, cx| input.set_value(max, window, cx));
                cx.notify();
            }))
    }

    fn options(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let case = self.check(
            "find.case_sensitive",
            self.case_sensitive,
            |this, on| this.case_sensitive = on,
            cx,
        );
        let row = h_flex().flex_wrap().gap_3().child(case);
        if self.data {
            return v_flex().child(
                row.child(self.check(
                    "find.indexed_only",
                    self.indexed_only,
                    |this, on| this.indexed_only = on,
                    cx,
                ))
                .child(self.check(
                    "find.numbers",
                    self.numbers,
                    |this, on| this.numbers = on,
                    cx,
                ))
                .child(self.check("find.lobs", self.lobs, |this, on| this.lobs = on, cx))
                .child(self.check(
                    "find.foreign",
                    self.foreign,
                    |this, on| this.foreign = on,
                    cx,
                )),
            );
        }
        let matching = [
            (Match::StartsWith, "find.starts_with"),
            (Match::Contains, "find.contains"),
            (Match::Like, "find.like"),
        ]
        .map(|(matching, key)| {
            Button::new(key)
                .label(tr(key))
                .ghost()
                .selected(self.matching == matching)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.matching = matching;
                    cx.notify();
                }))
        });
        let kinds = search::KINDS.map(|kind| {
            Checkbox::new(kind_label(kind))
                .label(kind_label(kind))
                .checked(self.kinds.contains(&kind))
                .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                    this.kinds.retain(|&k| k != kind);
                    if *checked {
                        this.kinds.push(kind);
                        // in the order of the list of kinds
                        let order = |k| search::KINDS.iter().position(|&known| known == k);
                        this.kinds.sort_by_key(|&k| order(k));
                    }
                    cx.notify();
                }))
        });
        v_flex()
            .gap_2()
            .child(h_flex().gap_1().children(matching))
            .child(
                row.child(self.check(
                    "find.comments",
                    self.comments,
                    |this, on| this.comments = on,
                    cx,
                ))
                .child(self.check(
                    "find.definitions",
                    self.definitions,
                    |this, on| this.definitions = on,
                    cx,
                )),
            )
            .child(h_flex().flex_wrap().gap_3().children(kinds))
    }
}

fn label(row: &Row) -> String {
    match row {
        Row::Object(found) => {
            let parent = found.parent.as_ref().map(|(_, name)| name.as_str());
            let parts = [Some(found.schema.as_str()), parent, Some(&found.name)];
            let parts: Vec<&str> = parts
                .into_iter()
                .flatten()
                .filter(|p| !p.is_empty())
                .collect();
            parts.join(".")
        }
        Row::Table {
            schema,
            table,
            rows,
            ..
        } => format!("{schema}.{table}: {rows}"),
    }
}

impl Render for Find {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let hover = cx.theme().list_hover;
        let muted = cx.theme().muted_foreground;
        let rows: Vec<_> = self.rows.iter().map(label).enumerate().collect();
        let rows = rows.into_iter().map(|(at, text)| {
            h_flex()
                .id(at)
                .px_1()
                .hover(move |row| row.bg(hover))
                .child(text)
                .on_click(cx.listener(move |this, _, window, cx| this.open_row(at, window, cx)))
        });
        let rows: Vec<_> = rows.collect();
        let labelled = |key: &'static str, input: &Entity<InputState>| {
            h_flex()
                .gap_2()
                .child(div().w(px(120.)).child(tr(key)))
                .child(Input::new(input))
        };
        let max_label = if self.data {
            "find.max_rows"
        } else {
            "find.max_results"
        };
        v_flex()
            .gap_2()
            .child(
                h_flex()
                    .gap_1()
                    .child(self.page(false, cx))
                    .child(self.page(true, cx)),
            )
            .child(Input::new(&self.text))
            .child(labelled("find.schema", &self.schema))
            .child(labelled(max_label, &self.max))
            .child(self.options(cx))
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("find-start")
                            .primary()
                            .label(tr("find.start"))
                            .disabled(self.running.is_some())
                            .on_click(cx.listener(|this, _, window, cx| this.start(window, cx))),
                    )
                    .child(
                        Button::new("find-cancel")
                            .label(tr("find.stop"))
                            .disabled(self.running.is_none())
                            .on_click(cx.listener(|this, _, _, _| this.cancel())),
                    )
                    .child(div().text_color(muted).child(self.message.clone())),
            )
            .child(
                v_flex()
                    .id("find-rows")
                    .h(px(220.))
                    .overflow_y_scroll()
                    .children(rows),
            )
    }
}

/// Shows the dialog and returns it.
pub fn show(scope: Scope, data: bool, window: &mut Window, cx: &mut App) -> Entity<Find> {
    let find = cx.new(|cx| Find::new(scope, data, window, cx));
    let shown = find.clone();
    window.open_dialog(cx, move |dialog, _, _| {
        dialog
            .title(tr("find.title"))
            .w(px(640.))
            .child(shown.clone())
    });
    find.read(cx).text.focus_handle(cx).focus(window, cx);
    find
}
