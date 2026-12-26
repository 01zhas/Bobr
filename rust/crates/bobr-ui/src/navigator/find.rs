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
    ActiveTheme as _, Disableable as _, Selectable as _, Sizable as _, WindowExt as _, h_flex,
    v_flex,
};
use gpui_kit::prelude::*;
use gpui_kit::{App, Context, Entity, Focusable as _, SharedString, Subscription, Window, div, px};

use super::model::{Node, View};
use super::view::TreePanel;
use crate::connection::{self, Active};
use crate::i18n::tr;
use crate::layout::panels::{self, Request, Shared};
use serde_json::Value;

const TIMEOUT: Duration = Duration::from_secs(600);
const HISTORY: &str = "search-history.json";
const HISTORY_LENGTH: usize = 20;
const HISTORY_SHOWN: usize = 8;
/// Rows of one table which a search of data counts.
const DATA_ROWS: &str = "10";
const OBJECTS: &str = "100";

/// One thing which is searched: a database of an open connection, one of its schemas, or some
/// of the tables of a schema.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Source {
    /// The project and the id of the connection.
    pub connection: (String, String),
    /// The database, when it is not that of the connection.
    pub database: Option<String>,
    pub schema: Option<String>,
    /// Only these tables of the schema are searched for data.
    pub tables: Vec<String>,
}

impl Source {
    /// Whether a search of `self` also covers `other`.
    fn covers(&self, other: &Source) -> bool {
        self != other
            && self.connection == other.connection
            && self.database == other.database
            && self.schema.is_none()
            && self.tables.is_empty()
    }
}

/// What the selection of the navigator says the search is about.
#[derive(Clone, Debug, Default)]
pub struct Scope {
    pub sources: Vec<Source>,
}

/// A source which a row was found in, with its connection.
struct Origin {
    source: Source,
    active: Arc<Active>,
}

enum Row {
    Object(Arc<Origin>, Found),
    Table {
        origin: Arc<Origin>,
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
    text: Entity<InputState>,
    max: Entity<InputState>,
    /// What can be searched and whether it is checked.
    sources: Vec<(Source, bool)>,
    /// The texts searched for before, the last first.
    history: Vec<String>,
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
    _subscription: Subscription,
}

impl Drop for Find {
    fn drop(&mut self) {
        if let Some(cancel) = &self.running {
            cancel.store(true, Ordering::Relaxed);
        }
    }
}

fn open_of(connection: &(String, String), cx: &mut App) -> Option<Arc<Active>> {
    connection::global(cx)
        .read(cx)
        .all()
        .iter()
        .find(|a| (&a.project, &a.id) == (&connection.0, &connection.1))
        .cloned()
}

fn history_of(data: bool, cx: &App) -> Vec<String> {
    let Some(shared) = cx.try_global::<Shared>() else {
        return Vec::new();
    };
    let stored = shared.data.read_json(HISTORY).unwrap_or_default();
    let texts = stored[if data { "data" } else { "objects" }].as_array();
    let texts = texts.into_iter().flatten().filter_map(Value::as_str);
    texts.map(str::to_owned).collect()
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
        let mut sources: Vec<(Source, bool)> =
            scope.sources.into_iter().map(|s| (s, true)).collect();
        if sources.is_empty()
            && let Some(active) = connection::active(cx)
        {
            let source = Source {
                connection: (active.project.clone(), active.id.clone()),
                ..Source::default()
            };
            sources.push((source, true));
        }
        let mut this = Self {
            data,
            max: input(if data { DATA_ROWS } else { OBJECTS }, window, cx),
            sources,
            history: history_of(data, cx),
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
            _subscription: subscription,
        };
        this.list_sources(cx);
        this
    }

    /// Asks every open connection what it has, to check more sources.
    fn list_sources(&mut self, cx: &mut Context<Self>) {
        let open: Vec<Arc<Active>> = connection::global(cx).read(cx).all().to_vec();
        for active in open {
            if active.driver.provider != pg::ID {
                continue;
            }
            let connection = (active.project.clone(), active.id.clone());
            let listed = cx.background_spawn(async move {
                search::sources(&active.worker, active.session, TIMEOUT)
            });
            cx.spawn(async move |this, cx| {
                let Ok(found) = listed.await else {
                    return;
                };
                _ = this.update(cx, |this, cx| {
                    this.offer(connection, found);
                    cx.notify();
                });
            })
            .detach();
        }
    }

    fn offer(&mut self, connection: (String, String), found: search::Sources) {
        let whole = Source {
            connection,
            ..Source::default()
        };
        let schemas = found.schemas.into_iter().map(|schema| Source {
            schema: Some(schema),
            ..whole.clone()
        });
        let databases = found.databases.into_iter().map(|database| Source {
            database: Some(database),
            ..whole.clone()
        });
        let offered: Vec<Source> = [whole.clone()]
            .into_iter()
            .chain(schemas)
            .chain(databases)
            .collect();
        for source in offered {
            if !self.sources.iter().any(|(known, _)| *known == source) {
                self.sources.push((source, false));
            }
        }
        // by connection; its own database first
        self.sources.sort_by(|(a, _), (b, _)| {
            (&a.connection, &a.database, &a.schema, &a.tables).cmp(&(
                &b.connection,
                &b.database,
                &b.schema,
                &b.tables,
            ))
        });
    }

    /// The sources which can be checked, as they are shown.
    pub fn offered(&self, cx: &mut App) -> Vec<String> {
        let sources: Vec<Source> = self.sources.iter().map(|(s, _)| s.clone()).collect();
        sources.iter().map(|s| source_label(s, cx)).collect()
    }

    /// Checks or unchecks the source which is shown as `label`.
    pub fn check_source(&mut self, label: &str, checked: bool, cx: &mut Context<Self>) {
        let labels = self.offered(cx);
        if let Some(at) = labels.iter().position(|known| known == label) {
            self.sources[at].1 = checked;
            cx.notify();
        }
    }

    pub fn history(&self) -> &[String] {
        &self.history
    }

    fn remember(&mut self, text: &str, cx: &mut Context<Self>) {
        self.history.retain(|known| known != text);
        self.history.insert(0, text.to_owned());
        self.history.truncate(HISTORY_LENGTH);
        let Some(shared) = cx.try_global::<Shared>() else {
            return;
        };
        let data = shared.data.clone();
        let mut stored = data.read_json(HISTORY).unwrap_or_default();
        if !stored.is_object() {
            stored = Value::Object(Default::default());
        }
        stored[if self.data { "data" } else { "objects" }] = self.history.clone().into();
        if let Err(error) = data.write_json(HISTORY, &stored) {
            cx.global_mut::<Shared>().log.push(error.to_string());
        }
    }

    pub fn set_text(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let text = text.to_owned();
        self.text
            .update(cx, |input, cx| input.set_value(text, window, cx));
    }

    /// The found rows as they are shown.
    pub fn found(&self) -> Vec<String> {
        let several = self.several();
        self.rows.iter().map(|row| label(row, several)).collect()
    }

    /// Whether the rows come from more than one source, so that they name theirs.
    fn several(&self) -> bool {
        let mut origins: Vec<&Source> = self.rows.iter().map(|row| &origin(row).source).collect();
        origins.dedup();
        origins.len() > 1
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

    /// The checked sources with their connections, without those which another one covers.
    fn checked(&self, cx: &mut App) -> Vec<Arc<Origin>> {
        let checked: Vec<&Source> = self
            .sources
            .iter()
            .filter_map(|(source, on)| on.then_some(source))
            .collect();
        checked
            .iter()
            .filter(|source| !checked.iter().any(|other| other.covers(source)))
            .filter_map(|&source| {
                let active = open_of(&source.connection, cx)?;
                Some(Arc::new(Origin {
                    source: source.clone(),
                    active,
                }))
            })
            .collect()
    }

    /// Runs the search of the shown page; a running one is canceled first.
    pub fn start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.cancel();
        let text = self.text.read(cx).value().to_string();
        if text.is_empty() {
            return;
        }
        let origins = self.checked(cx);
        if origins.is_empty() {
            self.message = tr("find.no_source");
            return cx.notify();
        }
        if origins.iter().any(|o| o.active.driver.provider != pg::ID) {
            self.message = tr("find.only_postgresql");
            return cx.notify();
        }
        let max = self.max.read(cx).value().trim().parse::<u64>().ok();
        let Some(max) = max.filter(|&max| max > 0) else {
            self.message = tr("find.wrong_max");
            return cx.notify();
        };
        self.remember(&text, cx);
        self.rows.clear();
        self.message.clear();
        let cancel = Arc::new(AtomicBool::new(false));
        self.running = Some(cancel.clone());
        let mut objects = ObjectQuery {
            mask: text.clone(),
            matching: self.matching,
            case_sensitive: self.case_sensitive,
            comments: self.comments,
            definitions: self.definitions,
            kinds: self.kinds.clone(),
            schema: None,
            max: usize::try_from(max).unwrap_or(usize::MAX),
        };
        let values = self.data.then(|| DataQuery {
            text,
            schema: String::new(),
            tables: Vec::new(),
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
            let mut all = DataOutcome::default();
            let mut found = 0;
            let mut result = Ok(());
            for origin in origins {
                if cancel.load(Ordering::Relaxed) {
                    break;
                }
                let source = &origin.source;
                let session = origin.active.session_of(source.database.as_deref());
                let done = session.and_then(|session| {
                    let worker = &origin.active.worker;
                    match values.clone() {
                        Some(mut query) => {
                            query.schema = source.schema.clone().unwrap_or_default();
                            query.tables.clone_from(&source.tables);
                            let mut hit = |hit: search::TableHits| {
                                _ = sender.unbounded_send(Said::Row(Row::Table {
                                    origin: origin.clone(),
                                    schema: hit.schema,
                                    table: hit.table,
                                    rows: hit.rows,
                                    sql: hit.sql,
                                }));
                            };
                            search::data(worker, session, &query, &cancel, TIMEOUT, &mut hit)
                        }
                        None => {
                            objects.schema.clone_from(&source.schema);
                            let left = ObjectQuery {
                                max: objects.max - found,
                                ..objects.clone()
                            };
                            search::objects(worker, session, &left, &cancel, TIMEOUT).map(|rows| {
                                found += rows.len();
                                for row in rows {
                                    let row = Row::Object(origin.clone(), row);
                                    _ = sender.unbounded_send(Said::Row(row));
                                }
                                DataOutcome::default()
                            })
                        }
                    }
                    .map_err(|error| error.report())
                });
                match done {
                    Ok(outcome) => {
                        all.searched += outcome.searched;
                        all.failed.extend(outcome.failed);
                    }
                    // the others are still searched
                    Err(error) => result = Err(error),
                }
            }
            let result = match cancel.load(Ordering::Relaxed) {
                true => Err(tr("find.canceled")),
                false => result.map(|()| all),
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

    /// Shows the object of a row in the navigator, or runs the statement which shows the rows
    /// of a table in a new editor.
    pub fn open_row(&mut self, at: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(row) = self.rows.get(at) else {
            return;
        };
        let origin = origin(row).clone();
        let database = origin.source.database.clone();
        let mut path: Vec<Segment> = database
            .iter()
            .map(|name| Segment::new(ObjectKind::Database, name.as_str()))
            .collect();
        match row {
            Row::Object(_, found) => {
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
                let connection = origin.active.name.clone();
                return panels::request(Request::RunSql { connection, sql }, window, cx);
            }
            Row::Table { schema, table, .. } => {
                path.push(Segment::new(ObjectKind::Schema, schema.as_str()));
                path.push(Segment::new(ObjectKind::Table, table.as_str()));
            }
        }
        let node = Node::Object {
            project: origin.active.project.clone(),
            id: origin.active.id.clone(),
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
                this.history = history_of(data, cx);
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

fn origin(row: &Row) -> &Arc<Origin> {
    match row {
        Row::Object(origin, _) | Row::Table { origin, .. } => origin,
    }
}

fn label(row: &Row, several: bool) -> String {
    let text = match row {
        Row::Object(_, found) => {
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
    };
    if !several {
        return text;
    }
    let origin = origin(row);
    let database = origin.source.database.as_deref();
    let database = database.map_or_else(String::new, |d| format!("/{d}"));
    format!("{}{database}: {text}", origin.active.name)
}

/// The connection, database and schema of a source, with its tables.
fn source_label(source: &Source, cx: &mut App) -> String {
    let name = open_of(&source.connection, cx).map(|a| a.name.clone());
    let mut text = name.unwrap_or_else(|| source.connection.1.clone());
    for part in [&source.database, &source.schema].into_iter().flatten() {
        text.push('/');
        text.push_str(part);
    }
    if !source.tables.is_empty() {
        text.push_str(": ");
        text.push_str(&source.tables.join(", "));
    }
    text
}

impl Render for Find {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let hover = cx.theme().list_hover;
        let muted = cx.theme().muted_foreground;
        let rows: Vec<_> = self.found().into_iter().enumerate().collect();
        let rows = rows.into_iter().map(|(at, text)| {
            h_flex()
                .id(at)
                .px_1()
                .hover(move |row| row.bg(hover))
                .child(text)
                .on_click(cx.listener(move |this, _, window, cx| this.open_row(at, window, cx)))
        });
        let rows: Vec<_> = rows.collect();
        let labels = self.offered(cx);
        let sources = labels.into_iter().zip(&self.sources).enumerate();
        let sources: Vec<_> = sources
            .map(|(at, (label, (source, checked)))| {
                let indent = [&source.database, &source.schema]
                    .into_iter()
                    .flatten()
                    .count()
                    + usize::from(!source.tables.is_empty());
                div().pl(px(16. * indent as f32)).child(
                    Checkbox::new(("source", at))
                        .label(label)
                        .checked(*checked)
                        .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                            this.sources[at].1 = *checked;
                            cx.notify();
                        })),
                )
            })
            .collect();
        let history: Vec<_> = self
            .history
            .iter()
            .take(HISTORY_SHOWN)
            .enumerate()
            .map(|(at, text)| {
                let text = text.clone();
                Button::new(("history", at))
                    .label(text.clone())
                    .ghost()
                    .xsmall()
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.set_text(&text, window, cx);
                        this.start(window, cx);
                    }))
            })
            .collect();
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
            .child(h_flex().gap_1().flex_wrap().children(history))
            .child(
                v_flex()
                    .id("find-sources")
                    .max_h(px(120.))
                    .overflow_y_scroll()
                    .children(sources),
            )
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
