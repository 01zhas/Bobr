/*
 * DBeaver - Universal Database Manager
 * Copyright (C) 2010-2026 DBeaver Corp and others
 *
 * Licensed under the Apache License, Version 2.0 (the "License");
 * you may not use this file except in compliance with the License.
 * You may obtain a copy of the License at
 *
 *     http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing, software
 * distributed under the License is distributed on an "AS IS" BASIS,
 * WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
 * See the License for the specific language governing permissions and
 * limitations under the License.
 */

//! The diagram as a tab between the editors: what it holds and what the user can do with it.
//! Every change of the kept state goes through [`DiagramPanel::change`], so that it can be
//! taken back. `draw` shows it.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use bobr_catalog::ObjectKind;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::dock::{BasePanel, Panel, PanelEvent, panel_handle, register_panel};
use gpui_kit::component::input::{InputEvent, InputState, TextareaState};
use gpui_kit::prelude::*;
use gpui_kit::{
    App, ClipboardItem, Context, Entity, EventEmitter, FocusHandle, Focusable, KeyDownEvent,
    Subscription, Task, Window, div,
};

use super::doc::{Attributes, History, Logical, Look, Member, Note, Saved, Style, defaults};
use super::export;
use super::model::{Diagram, GRID, Scope, Source, key, query, read};
use crate::i18n::tr;
use crate::layout::panels::{self, Request};
use crate::objects::ObjectRef;
use crate::objects::pg::PgSource;

/// Written into the layout file. A restored tab is empty: there is no connection yet.
pub const PANEL: &str = "diagram";

/// Runs a query of the diagram and returns its rows as texts, on a background thread.
pub type Load = Arc<dyn Fn(&str) -> Result<Vec<Vec<String>>, String> + Send + Sync>;

pub(crate) fn register(cx: &mut App) {
    register_panel(cx, PANEL, |_, _, cx| {
        panel_handle(cx.new(DiagramPanel::empty))
    });
}

/// The name of an open connection and the reader of one of its databases, by the id of the
/// connection; `None` when it is not open.
pub type Sources = Arc<dyn Fn(&str, Option<&str>, &mut App) -> Option<(String, Load)>>;

/// The open connections of the window.
fn open_connections() -> Sources {
    Arc::new(|id, database, cx| {
        let connections = crate::connection::global(cx);
        let active = connections.read(cx).all().iter().find(|a| a.id == id)?;
        let (active, database) = (active.clone(), database.map(str::to_owned));
        let name = active.name.clone();
        let load: Load = Arc::new(move |sql| {
            let session = active.session_of(database.as_deref())?;
            let timeout = Duration::from_secs(60);
            let source = PgSource::new(active.worker.clone(), session, timeout);
            source
                .rows(sql.to_owned())
                .map_err(|error| error.to_string())
        });
        Some((name, load))
    })
}

/// The tables which can be added to a diagram of the user's own.
const ALL_TABLES: &str = "SELECT n.nspname::text, c.relname::text FROM pg_catalog.pg_class c \
     JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
     WHERE c.relkind IN ('r', 'p', 'f', 'v', 'm') AND NOT c.relispartition \
     AND n.nspname NOT IN ('pg_catalog', 'information_schema') ORDER BY 1, 2";

/// Which diagram it is.
#[derive(Debug, Clone, PartialEq)]
pub struct Target {
    pub title: String,
    /// The id of the connection.
    pub connection: String,
    pub database: Option<String>,
    /// Empty for a diagram of the user's own.
    pub schema: String,
    /// The tables of a diagram of a selection.
    pub tables: Option<Vec<String>>,
    /// Where its state is kept.
    pub file: PathBuf,
}

impl Target {
    pub fn is_own(&self) -> bool {
        self.schema.is_empty()
    }
}

/// A table dragged from the navigator onto a diagram.
#[derive(Debug, Clone)]
pub struct DraggedTable {
    /// The id of the connection.
    pub connection: String,
    pub database: Option<String>,
    pub schema: String,
    pub table: String,
}

impl Render for DraggedTable {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_2()
            .border_1()
            .border_color(cx.theme().border)
            .bg(cx.theme().background)
            .child(format!("{}.{}", self.schema, self.table))
    }
}

/// What a press of the left button drags.
#[derive(Debug, Clone)]
pub(super) enum Drag {
    /// Where the pointer and the view were at the press.
    View((f32, f32), (f32, f32)),
    /// Where the pointer was at the press, and the state then: the selected cards and notes
    /// move together.
    Items((f32, f32), Box<Saved>),
    /// The note whose corner is pulled.
    Resize(usize, (f32, f32), Box<Saved>),
    /// A corner of a line.
    Bend(String, usize, Box<Saved>),
    /// The rubber band, from and to in the coordinates of the diagram.
    Band((f32, f32), (f32, f32)),
}

pub struct DiagramPanel {
    pub(super) target: Option<Target>,
    load: Option<Load>,
    sources: Sources,
    /// The input of the font of the selected cards.
    pub(super) font: Option<Entity<InputState>>,
    pub(super) diagram: Diagram,
    pub(super) state: Saved,
    history: History,
    pub(super) zoom: f32,
    pub(super) offset: (f32, f32),
    /// Selected tables.
    pub(super) selected: BTreeSet<String>,
    pub(super) note: Option<usize>,
    pub(super) relation: Option<String>,
    /// Picked columns, for keys and relations of the diagram.
    pub(super) picked: Vec<(String, String)>,
    /// The referring end of a relation which is being drawn.
    pub(super) link_from: Vec<(String, String)>,
    pub(super) drag: Option<Drag>,
    pub(super) message: Option<String>,
    /// The kept state could not be read: it is not to be written over.
    keep_file: bool,
    loading: Option<Task<()>>,
    /// The panels under the toolbar which are open.
    pub(super) options: bool,
    pub(super) formats: bool,
    /// The tables which can be added, while the list is open.
    pub(super) offered: Option<Vec<(String, String)>>,
    pub(super) search: Option<Entity<InputState>>,
    pub(super) filter: Option<Entity<InputState>>,
    pub(super) editor: Option<Entity<TextareaState>>,
    /// The note the editor shows.
    editing: Option<usize>,
    /// Text was typed into it, which one undo takes back.
    typing: bool,
    /// Size of the drawing area at its last frame.
    pub(super) area: (f32, f32),
    pub(super) origin: (f32, f32),
    subscriptions: Vec<Subscription>,
    pub(super) focus: FocusHandle,
}

impl DiagramPanel {
    fn empty(cx: &mut Context<Self>) -> Self {
        Self {
            target: None,
            load: None,
            sources: open_connections(),
            font: None,
            diagram: Diagram::default(),
            state: Saved::default(),
            history: History::default(),
            zoom: 1.,
            offset: (0., 0.),
            selected: BTreeSet::new(),
            note: None,
            relation: None,
            picked: Vec::new(),
            link_from: Vec::new(),
            drag: None,
            message: None,
            keep_file: false,
            loading: None,
            options: false,
            formats: false,
            offered: None,
            search: None,
            filter: None,
            editor: None,
            editing: None,
            typing: false,
            area: (800., 600.),
            origin: (0., 0.),
            subscriptions: Vec::new(),
            focus: cx.focus_handle(),
        }
    }

    pub fn new(target: Target, load: Load, cx: &mut Context<Self>) -> Self {
        let mut this = Self::empty(cx);
        let new = !target.file.exists();
        match Saved::load(&target.file) {
            Ok(mut state) => {
                if new
                    && let Some(text) = defaults(&target.file).and_then(|f| std::fs::read(f).ok())
                    && let Ok(style) = serde_json::from_slice(&text)
                {
                    state.style = style;
                }
                this.state = state;
            }
            Err(error) => {
                this.keep_file = true;
                this.message = Some(format!("{}: {error}", tr("erd.broken")));
            }
        }
        this.target = Some(target);
        this.load = Some(load);
        this.refresh(cx);
        this
    }

    /// Where the tables of other connections are read from, instead of the open ones.
    pub fn set_sources(&mut self, sources: Sources, cx: &mut Context<Self>) {
        self.sources = sources;
        self.refresh(cx);
    }

    pub fn target(&self) -> Option<&Target> {
        self.target.as_ref()
    }

    pub fn diagram(&self) -> &Diagram {
        &self.diagram
    }

    pub fn state(&self) -> &Saved {
        &self.state
    }

    pub fn message(&self) -> Option<&str> {
        self.message.as_deref()
    }

    pub fn selected(&self) -> &BTreeSet<String> {
        &self.selected
    }

    /// Reads the database again; cards stay where they are.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let (Some(load), Some(target)) = (self.load.clone(), self.target.clone()) else {
            return;
        };
        let members = self.state.members.clone();
        type Tables = Vec<(String, String)>;
        let mut others: BTreeMap<(String, Option<String>), Tables> = BTreeMap::new();
        for member in &self.state.others {
            let at = (member.connection.clone(), member.database.clone());
            let tables = others.entry(at).or_default();
            tables.push((member.schema.clone(), member.table.clone()));
        }
        // the tables of a connection which is not open stand as missing ones
        let mut closed = false;
        let others: Vec<(Source, Tables, Load)> = others
            .into_iter()
            .filter_map(|((connection, database), tables)| {
                let found = (self.sources)(&connection, database.as_deref(), cx);
                closed |= found.is_none();
                let (name, load) = found?;
                let label = match &database {
                    Some(database) => format!("{name}/{database}"),
                    None => name,
                };
                let source = Source {
                    connection,
                    database,
                    label,
                };
                Some((source, tables, load))
            })
            .collect();
        let read_rows = cx.background_executor().spawn(async move {
            let scope = match target.is_own() {
                true => Scope::Tables(&members),
                false => Scope::Schema(&target.schema, target.tables.as_deref()),
            };
            let mut diagram = read(&target.schema, &load(&query(scope))?);
            for (source, tables, load) in others {
                let rows = load(&query(Scope::Tables(&tables)))
                    .map_err(|error| format!("{}: {error}", source.label))?;
                diagram.merge(read("", &rows), source);
            }
            Ok::<_, String>(diagram)
        });
        if !self.keep_file {
            self.message = Some(tr("erd.loading"));
        }
        self.loading = Some(cx.spawn(async move |this, cx| {
            let read = read_rows.await;
            _ = this.update(cx, |this, cx| {
                this.show(read, cx);
                if closed && this.message.is_none() {
                    this.message = Some(tr("erd.closed_connection"));
                }
            });
        }));
        cx.notify();
    }

    fn show(&mut self, read: Result<Diagram, String>, cx: &mut Context<Self>) {
        self.loading = None;
        match read {
            Ok(diagram) => {
                if !self.keep_file {
                    self.message = None;
                }
                self.diagram = diagram;
                self.apply();
                self.state.place(&self.diagram);
                self.save();
            }
            Err(message) => self.message = Some(message),
        }
        cx.notify();
    }

    /// Puts the kept state over what was read.
    fn apply(&mut self) {
        let tables = self.target.as_ref().and_then(|t| t.tables.as_deref());
        // a diagram of the user's own asks for its members only
        let members: Option<Vec<String>> = self.target.as_ref().filter(|t| t.is_own()).map(|_| {
            (self.state.members.iter())
                .map(|(s, t)| key("", s, t))
                .chain(self.state.others.iter().map(Member::name))
                .collect()
        });
        let asked = members.as_deref().or(tables);
        self.diagram.restore(&self.state, asked);
        self.selected
            .retain(|name| self.diagram.table(name).is_some());
        if self.note.is_some_and(|i| i >= self.state.notes.len()) {
            self.note = None;
        }
    }

    fn save(&mut self) {
        let Some(target) = &self.target else {
            return;
        };
        if self.keep_file {
            return;
        }
        // a diagram of the user's own which was deleted stays deleted
        if target.is_own() && !target.file.exists() {
            self.message = Some(tr("erd.deleted"));
            return;
        }
        if let Err(error) = self.state.store(&target.file) {
            self.message = Some(error);
        }
    }

    /// Changes the kept state, so that it can be taken back.
    pub fn change(&mut self, cx: &mut Context<Self>, change: impl FnOnce(&mut Saved)) {
        let before = self.state.clone();
        change(&mut self.state);
        self.commit(before, cx);
    }

    /// Ends a change which began at `before`.
    fn commit(&mut self, before: Saved, cx: &mut Context<Self>) {
        if before == self.state {
            return;
        }
        let members = before.members != self.state.members || before.others != self.state.others;
        self.history.push(before);
        self.apply();
        self.save();
        if members {
            self.refresh(cx);
        }
        cx.notify();
    }

    fn go(&mut self, state: Option<Saved>, cx: &mut Context<Self>) {
        let Some(state) = state else {
            return;
        };
        let members = state.members != self.state.members || state.others != self.state.others;
        self.state = state;
        self.editing = None;
        self.apply();
        self.save();
        if members {
            self.refresh(cx);
        }
        cx.notify();
    }

    pub fn undo(&mut self, cx: &mut Context<Self>) {
        let state = self.history.undo(&self.state);
        self.go(state, cx);
    }

    pub fn redo(&mut self, cx: &mut Context<Self>) {
        let state = self.history.redo(&self.state);
        self.go(state, cx);
    }

    /// Puts a card at a place, as dragging it does.
    pub fn move_table(&mut self, name: &str, x: f32, y: f32, cx: &mut Context<Self>) {
        let name = name.to_owned();
        self.change(cx, |state| {
            state.positions.insert(name, (x.max(0.), y.max(0.)));
        });
    }

    pub fn hide_table(&mut self, name: &str, cx: &mut Context<Self>) {
        let name = name.to_owned();
        self.change(cx, |state| {
            state.hidden.insert(name);
        });
    }

    pub fn show_hidden(&mut self, cx: &mut Context<Self>) {
        self.change(cx, |state| state.hidden.clear());
    }

    /// Lays the cards out anew, only when the user asks for it.
    pub fn arrange(&mut self, cx: &mut Context<Self>) {
        let before = self.state.clone();
        self.diagram.arrange();
        self.state.place(&self.diagram);
        self.state.bends.clear();
        self.offset = (0., 0.);
        self.commit(before, cx);
    }

    pub fn set_style(&mut self, cx: &mut Context<Self>, set: impl FnOnce(&mut Style)) {
        self.change(cx, |state| set(&mut state.style));
    }

    /// The columns of the selected cards, apart from the others.
    pub fn set_visibility(&mut self, attributes: Option<Attributes>, cx: &mut Context<Self>) {
        let chosen = self.selected.clone();
        self.change(cx, |state| {
            for name in chosen {
                match attributes {
                    Some(attributes) => state.visibility.insert(name, attributes),
                    None => state.visibility.remove(&name),
                };
            }
        });
    }

    /// Colours the selected cards and note; `None` takes the colour away.
    pub fn set_colour(&mut self, colour: Option<String>, cx: &mut Context<Self>) {
        let (chosen, note) = (self.selected.clone(), self.note);
        self.change(cx, |state| {
            for name in chosen {
                match &colour {
                    Some(colour) => state.colors.insert(name, colour.clone()),
                    None => state.colors.remove(&name),
                };
            }
            if let Some(note) = note.and_then(|i| state.notes.get_mut(i)) {
                note.color = colour;
            }
        });
    }

    /// Changes the look of the selected cards.
    pub fn set_look(&mut self, cx: &mut Context<Self>, set: impl Fn(&mut Look)) {
        let chosen = self.selected.clone();
        self.change(cx, |state| {
            for name in chosen {
                let mut look = state.looks.remove(&name).unwrap_or_default();
                set(&mut look);
                if look != Look::default() {
                    state.looks.insert(name, look);
                }
            }
        });
    }

    /// Keeps the look of this diagram as the one new diagrams start with.
    pub fn keep_style(&mut self, cx: &mut Context<Self>) {
        let Some(file) = self.target.as_ref().and_then(|t| defaults(&t.file)) else {
            return;
        };
        let written = serde_json::to_vec_pretty(&self.state.style)
            .map_err(|error| error.to_string())
            .and_then(|text| {
                bobr_workspace::write_atomic(&file, &text).map_err(|error| error.to_string())
            });
        self.message = Some(match written {
            Ok(()) => tr("erd.style_kept"),
            Err(error) => error,
        });
        cx.notify();
    }

    /// Adds a note in the middle of what is seen.
    pub fn add_note(&mut self, cx: &mut Context<Self>) {
        let x = ((self.area.0 / 2. - self.offset.0) / self.zoom - 90.).max(0.);
        let y = ((self.area.1 / 2. - self.offset.1) / self.zoom - 40.).max(0.);
        let text = tr("erd.note_text");
        self.note = Some(self.state.notes.len());
        self.selected.clear();
        self.change(cx, |state| {
            state.notes.push(Note {
                text,
                x,
                y,
                width: 180.,
                height: 80.,
                ..Note::default()
            });
        });
    }

    /// What is typed into the editor goes into its note; taking it back takes back all of it.
    fn type_note(&mut self, text: String, cx: &mut Context<Self>) {
        let Some(index) = self.editing.filter(|&i| i < self.state.notes.len()) else {
            return;
        };
        if self.state.notes[index].text == text {
            return;
        }
        if !self.typing {
            self.history.push(self.state.clone());
            self.typing = true;
        }
        self.state.notes[index].text = text;
        self.save();
        cx.notify();
    }

    pub fn set_note_text(&mut self, index: usize, text: &str, cx: &mut Context<Self>) {
        let text = text.to_owned();
        self.change(cx, |state| {
            if let Some(note) = state.notes.get_mut(index) {
                note.text = text;
            }
        });
    }

    /// Brings the selected note before the cards or behind them.
    pub fn order_note(&mut self, back: bool, cx: &mut Context<Self>) {
        let Some(index) = self.note.filter(|&i| i < self.state.notes.len()) else {
            return;
        };
        self.note = Some(match back {
            true => 0,
            false => self.state.notes.len() - 1,
        });
        self.editing = None;
        self.change(cx, |state| {
            let mut note = state.notes.remove(index);
            note.back = back;
            match back {
                true => state.notes.insert(0, note),
                false => state.notes.push(note),
            }
        });
    }

    /// Deletes what is selected: a note, a relation of the diagram, or tables. A table leaves a
    /// diagram of the user's own, and is hidden in one of a schema.
    pub fn delete(&mut self, cx: &mut Context<Self>) {
        let own = self.target.as_ref().is_some_and(Target::is_own);
        let note = self.note.take();
        let chosen = std::mem::take(&mut self.selected);
        let relation = self.relation.take();
        self.editing = None;
        self.change(cx, |state| {
            if let Some(index) = note.filter(|&i| i < state.notes.len()) {
                state.notes.remove(index);
            }
            if let Some(id) = relation {
                state
                    .relations
                    .retain(|r| format!("{}/{}", r.from, r.name) != id);
                state.bends.remove(&id);
            }
            for name in chosen {
                if own {
                    state.remove(&name);
                } else {
                    state.hidden.insert(name);
                }
            }
        });
    }

    pub fn select_all(&mut self, cx: &mut Context<Self>) {
        self.selected = (self.diagram.cards())
            .map(|(_, t)| t.name.clone())
            .collect();
        cx.notify();
    }

    pub fn select(&mut self, name: &str, more: bool, cx: &mut Context<Self>) {
        if !more && !self.selected.contains(name) {
            self.selected.clear();
        }
        if more && self.selected.contains(name) {
            self.selected.remove(name);
        } else {
            self.selected.insert(name.to_owned());
        }
        self.note = None;
        self.relation = None;
        cx.notify();
    }

    /// Picks a column, for a key or a relation of the diagram.
    pub fn pick(&mut self, table: &str, column: &str, more: bool, cx: &mut Context<Self>) {
        let chosen = (table.to_owned(), column.to_owned());
        if let Some(at) = self.picked.iter().position(|p| *p == chosen) {
            self.picked.remove(at);
        } else {
            // columns of a key or an end of a relation are of one table
            if !more || self.picked.iter().any(|p| p.0 != table) {
                self.picked.clear();
            }
            self.picked.push(chosen);
        }
        cx.notify();
    }

    /// Takes the picked columns as the referring end of a new relation.
    pub fn link_from(&mut self, cx: &mut Context<Self>) {
        self.link_from = std::mem::take(&mut self.picked);
        cx.notify();
    }

    /// Ends the relation at the picked columns: as many as at the referring end.
    pub fn link_to(&mut self, cx: &mut Context<Self>) {
        let (from, to) = (&self.link_from, &self.picked);
        let (Some(first), Some(far)) = (from.first(), to.first()) else {
            return;
        };
        if from.len() != to.len() {
            self.message = Some(tr("erd.link_count"));
            return cx.notify();
        }
        let relation = Logical {
            name: String::new(),
            from: first.0.clone(),
            from_columns: from.iter().map(|p| p.1.clone()).collect(),
            to: far.0.clone(),
            to_columns: to.iter().map(|p| p.1.clone()).collect(),
        };
        self.link_from.clear();
        self.picked.clear();
        self.message = None;
        self.change(cx, |state| state.relate(relation));
    }

    /// Makes the picked columns the logical key of their table, or takes the key away when
    /// none is picked.
    pub fn set_key(&mut self, cx: &mut Context<Self>) {
        let Some(table) = self.picked.first().map(|p| p.0.clone()) else {
            return;
        };
        let columns: Vec<String> = self.picked.drain(..).map(|p| p.1).collect();
        self.change(cx, |state| {
            if state.keys.get(&table) == Some(&columns) {
                state.keys.remove(&table);
            } else {
                state.keys.insert(table, columns);
            }
        });
    }

    /// Adds a table to a diagram of the user's own.
    pub fn add_table(&mut self, schema: &str, table: &str, cx: &mut Context<Self>) {
        if !self.target.as_ref().is_some_and(Target::is_own) {
            return;
        }
        let member = (schema.to_owned(), table.to_owned());
        self.change(cx, |state| {
            if !state.members.contains(&member) {
                state.members.push(member);
            }
        });
    }

    /// Adds a table dragged here to a diagram of the user's own, of any connection.
    pub fn drop_table(&mut self, dragged: &DraggedTable, cx: &mut Context<Self>) {
        let Some(target) = self.target.as_ref().filter(|t| t.is_own()) else {
            return;
        };
        if target.connection == dragged.connection && target.database == dragged.database {
            return self.add_table(&dragged.schema, &dragged.table, cx);
        }
        let member = Member {
            connection: dragged.connection.clone(),
            database: dragged.database.clone(),
            schema: dragged.schema.clone(),
            table: dragged.table.clone(),
        };
        self.change(cx, |state| {
            if !state.others.contains(&member) {
                state.others.push(member);
            }
        });
    }

    /// Opens or closes the list of the tables which can be added.
    pub(super) fn offer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.offered.take().is_some() {
            return cx.notify();
        }
        let Some(load) = self.load.clone() else {
            return;
        };
        if self.filter.is_none() {
            let input =
                cx.new(|cx| InputState::new(window, cx).placeholder(tr("erd.filter_tables")));
            self.subscriptions
                .push(cx.subscribe(&input, |_, _, _: &InputEvent, cx| cx.notify()));
            self.filter = Some(input);
        }
        let rows = cx
            .background_executor()
            .spawn(async move { load(ALL_TABLES) });
        cx.spawn(async move |this, cx| {
            let rows = rows.await;
            _ = this.update(cx, |this, cx| {
                match rows {
                    Ok(rows) => {
                        let pairs = rows.into_iter().filter_map(|row| match row.as_slice() {
                            [s, t] => Some((s.clone(), t.clone())),
                            _ => None,
                        });
                        this.offered = Some(pairs.collect());
                    }
                    Err(message) => this.message = Some(message),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Selects what holds `text` and brings the first one into view.
    pub fn find(&mut self, text: &str, cx: &mut Context<Self>) {
        let found = self.diagram.find(text);
        if let Some(table) = found.first().and_then(|name| self.diagram.table(name)) {
            self.center((table.x, table.y));
        }
        self.selected = found.into_iter().collect();
        cx.notify();
    }

    /// Moves the view so that a place of the diagram is near its middle.
    pub(super) fn center(&mut self, (x, y): (f32, f32)) {
        self.offset = (
            (self.area.0 / 3. - x * self.zoom).min(0.),
            (self.area.1 / 3. - y * self.zoom).min(0.),
        );
    }

    pub(super) fn zoom_by(&mut self, factor: f32, cx: &mut Context<Self>) {
        self.zoom = (self.zoom * factor).clamp(0.25, 3.);
        cx.notify();
    }

    /// The selected tables and note as text, which a diagram can take back.
    pub fn copy(&self) -> String {
        let mut taken = Saved::default();
        for name in &self.selected {
            if let Some(table) = self.diagram.table(name) {
                let (schema, of) = (table.schema.clone(), table.table.clone());
                match &table.source {
                    Some(source) => taken.others.push(Member {
                        connection: source.connection.clone(),
                        database: source.database.clone(),
                        schema,
                        table: of,
                    }),
                    None => taken.members.push((schema, of)),
                }
                taken.positions.insert(name.clone(), (table.x, table.y));
            }
        }
        if let Some(note) = self.note.and_then(|i| self.state.notes.get(i)) {
            taken.notes.push(note.clone());
        }
        serde_json::to_string(&taken).unwrap_or_default()
    }

    /// Adds what [`DiagramPanel::copy`] took: notes to any diagram, tables to one of the
    /// user's own.
    pub fn paste(&mut self, text: &str, cx: &mut Context<Self>) {
        let Ok(taken) = serde_json::from_str::<Saved>(text) else {
            return;
        };
        let own = self.target.as_ref().is_some_and(Target::is_own);
        self.change(cx, |state| {
            for mut note in taken.notes {
                (note.x, note.y) = (note.x + GRID, note.y + GRID);
                state.notes.push(note);
            }
            if own {
                for (schema, table) in taken.members {
                    let member = (schema, table);
                    if !state.members.contains(&member) {
                        let name = key("", &member.0, &member.1);
                        if let Some(&at) = taken.positions.get(&name) {
                            state.positions.insert(name, at);
                        }
                        state.members.push(member);
                    }
                }
                for member in taken.others {
                    if !state.others.contains(&member) {
                        let name = member.name();
                        if let Some(&at) = taken.positions.get(&name) {
                            state.positions.insert(name, at);
                        }
                        state.others.push(member);
                    }
                }
            }
        });
    }

    pub(super) fn open_table(&self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(target), Some(table)) = (&self.target, self.diagram.table(name)) else {
            return;
        };
        // the properties are read on the connection which is in front
        let elsewhere = table.source.as_ref().is_some_and(|source| {
            crate::connection::active(cx).is_none_or(|active| active.id != source.connection)
        });
        if !table.missing && !elsewhere {
            let kind = match table.view {
                true => ObjectKind::View,
                false => ObjectKind::Table,
            };
            let database = match &table.source {
                Some(source) => source.database.as_deref(),
                None => target.database.as_deref(),
            };
            let object = ObjectRef::new(kind, &*table.schema, &*table.table).in_database(database);
            panels::request(Request::Object(object), window, cx);
        }
    }

    /// Writes the diagram into a file of the format its extension names.
    pub fn write(&self, path: &std::path::Path) -> Result<(), String> {
        let extension = (path.extension())
            .map(|e| e.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        let target = self.target.as_ref().ok_or_else(|| tr("erd.title"))?;
        let text = match extension.as_str() {
            "svg" => export::svg(&self.diagram, &self.state.notes),
            "graphml" => export::graphml(&self.diagram),
            "erd" => export::erd(
                &self.diagram,
                &self.state,
                &target.title,
                &target.connection,
            ),
            "png" | "gif" | "bmp" => {
                return export::raster(&export::svg(&self.diagram, &self.state.notes), path);
            }
            "pdf" => {
                let picture = export::svg(&self.diagram, &self.state.notes);
                return export::pdf(&picture, &self.state.style, path);
            }
            _ => return Err(format!("{}: .{extension}", tr("erd.unknown_format"))),
        };
        std::fs::write(path, text).map_err(|error| error.to_string())
    }

    pub(super) fn export(&mut self, extension: &str, cx: &mut Context<Self>) {
        let Some(target) = &self.target else {
            return;
        };
        let name = format!("{}.{extension}", target.title.replace(['/', ':'], "_"));
        let start = std::env::var_os("HOME").map_or_else(PathBuf::new, PathBuf::from);
        let path = cx.prompt_for_new_path(&start, Some(&name));
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(path))) = path.await else {
                return;
            };
            _ = this.update(cx, |this, cx| {
                this.message = Some(match this.write(&path) {
                    Ok(()) => format!("{}: {}", tr("erd.exported"), path.display()),
                    Err(error) => format!("{}: {error}", path.display()),
                });
                cx.notify();
            });
        })
        .detach();
    }

    /// Opens the pages in the program of the system, which prints them.
    pub(super) fn print(&mut self, cx: &mut Context<Self>) {
        let folder = std::env::temp_dir().join(format!("bobr-diagram-{}", std::process::id()));
        let file = folder.join("diagram.pdf");
        let written = std::fs::create_dir_all(&folder)
            .map_err(|error| error.to_string())
            .and_then(|()| self.write(&file));
        match written {
            Ok(()) => cx.open_with_system(&file),
            Err(error) => self.message = Some(error),
        }
        cx.notify();
    }

    /// Makes the inputs, which need a window, and keeps the editor at the selected note.
    pub(super) fn inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.search.is_none() {
            let search = cx.new(|cx| InputState::new(window, cx).placeholder(tr("erd.search")));
            self.subscriptions.push(cx.subscribe(
                &search,
                |this: &mut Self, input, event: &InputEvent, cx| {
                    if matches!(event, InputEvent::Change) {
                        let text = input.read(cx).value().to_string();
                        this.find(&text, cx);
                    }
                },
            ));
            self.search = Some(search);
        }
        if self.font.is_none() {
            let font = cx.new(|cx| InputState::new(window, cx).placeholder(tr("erd.font")));
            self.subscriptions.push(cx.subscribe(
                &font,
                |this: &mut Self, input, event: &InputEvent, cx| {
                    if matches!(event, InputEvent::PressEnter { .. }) {
                        let name = input.read(cx).value().trim().to_string();
                        this.set_look(cx, |look| {
                            look.font = (!name.is_empty()).then(|| name.clone())
                        });
                    }
                },
            ));
            self.font = Some(font);
        }
        if self.editor.is_none() {
            let editor = cx.new(|cx| TextareaState::new(window, cx));
            self.subscriptions.push(cx.subscribe(
                &editor,
                |this: &mut Self, input, event: &InputEvent, cx| {
                    if matches!(event, InputEvent::Change) {
                        let text = input.read(cx).value().to_string();
                        this.type_note(text, cx);
                    }
                },
            ));
            self.editor = Some(editor);
        }
        if self.editing != self.note {
            self.editing = self.note;
            self.typing = false;
            let text = self
                .note
                .and_then(|i| self.state.notes.get(i))
                .map(|n| n.text.clone())
                .unwrap_or_default();
            if let Some(editor) = &self.editor {
                editor.update(cx, |editor, cx| editor.set_value(text, window, cx));
            }
        }
    }

    pub(super) fn key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // the inputs have keys of their own
        if !self.focus.is_focused(window) {
            return;
        }
        let command = event.keystroke.modifiers.secondary(cx);
        let shift = event.keystroke.modifiers.shift;
        match (command, event.keystroke.key.as_str()) {
            (true, "z") if shift => self.redo(cx),
            (true, "z") => self.undo(cx),
            (true, "y") => self.redo(cx),
            (true, "a") => self.select_all(cx),
            (true, "c") => cx.write_to_clipboard(ClipboardItem::new_string(self.copy())),
            (true, "v") => {
                if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                    self.paste(&text, cx);
                }
            }
            (false, "delete" | "backspace") => self.delete(cx),
            (false, "escape") => {
                self.selected.clear();
                self.picked.clear();
                self.link_from.clear();
                self.note = None;
                self.relation = None;
                cx.notify();
            }
            _ => return,
        }
        cx.stop_propagation();
    }

    /// Ends what was dragged: it becomes one change.
    pub(super) fn release(&mut self, cx: &mut Context<Self>) {
        match self.drag.take() {
            Some(Drag::Items(_, before) | Drag::Resize(_, _, before)) => {
                if self.state.style.snap {
                    let snap = |v: f32| (v / GRID).round() * GRID;
                    for name in &self.selected {
                        if let Some(at) = self.state.positions.get_mut(name) {
                            *at = (snap(at.0), snap(at.1));
                        }
                    }
                    if let Some(note) = self.note.and_then(|i| self.state.notes.get_mut(i)) {
                        (note.x, note.y) = (snap(note.x), snap(note.y));
                    }
                }
                self.commit(*before, cx);
            }
            Some(Drag::Bend(_, _, before)) => self.commit(*before, cx),
            Some(Drag::Band(from, to)) => {
                let (left, right) = (from.0.min(to.0), from.0.max(to.0));
                let (top, bottom) = (from.1.min(to.1), from.1.max(to.1));
                self.selected = (self.diagram.cards())
                    .filter(|(_, t)| {
                        let (w, h) = t.size();
                        t.x < right && t.x + w > left && t.y < bottom && t.y + h > top
                    })
                    .map(|(_, t)| t.name.clone())
                    .collect();
                cx.notify();
            }
            Some(Drag::View(..)) | None => {}
        }
    }

    /// Follows the pointer: `at` is its place in the window.
    pub(super) fn drag_to(&mut self, at: (f32, f32), cx: &mut Context<Self>) {
        let zoom = self.zoom;
        let here = self.place_of(at);
        let Some(drag) = &mut self.drag else {
            return;
        };
        match drag {
            Drag::View(from, was) => {
                self.offset = (was.0 + at.0 - from.0, was.1 + at.1 - from.1);
            }
            Drag::Band(_, to) => *to = here,
            Drag::Items(from, before) => {
                let by = ((at.0 - from.0) / zoom, (at.1 - from.1) / zoom);
                let moved = |(x, y): (f32, f32)| ((x + by.0).max(0.), (y + by.1).max(0.));
                for name in &self.selected {
                    if let Some(&was) = before.positions.get(name) {
                        self.state.positions.insert(name.clone(), moved(was));
                    }
                }
                if let Some(i) = self.note
                    && let (Some(note), Some(was)) =
                        (self.state.notes.get_mut(i), before.notes.get(i))
                {
                    (note.x, note.y) = moved((was.x, was.y));
                }
                self.apply();
            }
            Drag::Resize(i, from, before) => {
                if let (Some(note), Some(was)) =
                    (self.state.notes.get_mut(*i), before.notes.get(*i))
                {
                    note.width = (was.width + (at.0 - from.0) / zoom).max(60.);
                    note.height = (was.height + (at.1 - from.1) / zoom).max(30.);
                }
            }
            Drag::Bend(id, index, _) => {
                if let Some(corner) = (self.state.bends.get_mut(id)).and_then(|b| b.get_mut(*index))
                {
                    *corner = here;
                }
                self.apply();
            }
        }
        cx.notify();
    }

    /// The place of the diagram under a place of the window.
    pub(super) fn place_of(&self, (x, y): (f32, f32)) -> (f32, f32) {
        (
            (x - self.origin.0 - self.offset.0) / self.zoom,
            (y - self.origin.1 - self.offset.1) / self.zoom,
        )
    }

    /// A press beside every card: on a line it selects the relation and pulls a corner out of
    /// it, elsewhere it moves the view, or draws a rubber band when `band` is set. A second
    /// press on a corner takes it away.
    pub(super) fn press_ground(
        &mut self,
        at: (f32, f32),
        band: bool,
        twice: bool,
        cx: &mut Context<Self>,
    ) {
        let here = self.place_of(at);
        let near = 6. / self.zoom;
        self.note = None;
        self.relation = None;
        if !band {
            self.selected.clear();
        }
        let hit = self.diagram.relations.iter().find_map(|relation| {
            let line = self.diagram.route(relation)?;
            let segment = line
                .windows(2)
                .position(|w| distance(here, w[0], w[1]) < near)?;
            Some((relation.id(), line, segment))
        });
        let Some((id, line, segment)) = hit else {
            self.drag = Some(match band {
                true => Drag::Band(here, here),
                false => Drag::View(at, self.offset),
            });
            return cx.notify();
        };
        self.relation = Some(id.clone());
        let before = self.state.clone();
        // the corners which are kept are the inner points of the line
        let mut bends = (self.state.bends.get(&id).cloned())
            .unwrap_or_else(|| line[1..line.len() - 1].to_vec());
        let corner = bends
            .iter()
            .position(|&b| (b.0 - here.0).hypot(b.1 - here.1) < near);
        match corner {
            Some(index) if twice => {
                bends.remove(index);
                if bends.is_empty() {
                    self.state.bends.remove(&id);
                } else {
                    self.state.bends.insert(id, bends);
                }
                self.apply();
                self.commit(before, cx);
            }
            Some(index) => {
                self.state.bends.insert(id.clone(), bends);
                self.drag = Some(Drag::Bend(id, index, Box::new(before)));
            }
            None => {
                let index = segment.min(bends.len());
                bends.insert(index, here);
                self.state.bends.insert(id.clone(), bends);
                self.drag = Some(Drag::Bend(id, index, Box::new(before)));
                self.apply();
            }
        }
        cx.notify();
    }
}

/// From a point to a segment.
fn distance(p: (f32, f32), a: (f32, f32), b: (f32, f32)) -> f32 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let length = dx * dx + dy * dy;
    let along = if length == 0. {
        0.
    } else {
        (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / length).clamp(0., 1.)
    };
    (p.0 - a.0 - dx * along).hypot(p.1 - a.1 - dy * along)
}

impl BasePanel for DiagramPanel {
    fn panel_name(&self) -> &'static str {
        PANEL
    }
}

impl Panel for DiagramPanel {
    fn title(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        match &self.target {
            Some(target) => target.title.clone(),
            None => tr("erd.title"),
        }
    }
}

impl EventEmitter<PanelEvent> for DiagramPanel {}

impl Focusable for DiagramPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}
