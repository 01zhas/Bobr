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

//! The diagram as a tab between the editors: cards which are dragged and hidden, lines of the
//! foreign keys, zoom, panning and the export.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;

use bobr_catalog::ObjectKind;
use gpui_kit::component::button::Button;
use gpui_kit::component::dock::{BasePanel, Panel, PanelEvent, panel_handle, register_panel};
use gpui_kit::component::{ActiveTheme as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    App, Context, EventEmitter, FocusHandle, Focusable, MouseButton, MouseDownEvent,
    MouseMoveEvent, PathBuilder, ScrollDelta, ScrollEvent, Task, Window, canvas, div, point, px,
};

use super::model::{Diagram, HEADER, ROW, Saved};
use crate::i18n::tr;
use crate::layout::panels::{self, Request};
use crate::objects::ObjectRef;

/// Written into the layout file. A restored tab is empty: there is no connection yet.
pub const PANEL: &str = "diagram";

/// Reads the diagram from the database, on a background thread.
pub type Load = Arc<dyn Fn() -> Result<Diagram, String> + Send + Sync>;

pub(crate) fn register(cx: &mut App) {
    register_panel(cx, PANEL, |_, _, cx| {
        panel_handle(cx.new(DiagramPanel::empty))
    });
}

#[derive(Debug, Clone, Copy)]
enum Drag {
    /// Where the pointer and the view were at the press.
    View((f32, f32), (f32, f32)),
    /// The card, where the pointer and the card were at the press.
    Card(usize, (f32, f32), (f32, f32)),
}

/// Which diagram it is.
#[derive(Debug, Clone, PartialEq)]
pub struct Target {
    pub title: String,
    pub database: Option<String>,
    /// The tables of a diagram of a selection.
    pub tables: Option<Vec<String>>,
    /// Where its places are kept.
    pub file: PathBuf,
}

pub struct DiagramPanel {
    target: Option<Target>,
    load: Option<Load>,
    diagram: Diagram,
    zoom: f32,
    offset: (f32, f32),
    selected: Option<usize>,
    drag: Option<Drag>,
    message: Option<String>,
    /// The saved places could not be read: they are not to be written over.
    keep_file: bool,
    loading: Option<Task<()>>,
    focus: FocusHandle,
}

impl DiagramPanel {
    fn empty(cx: &mut Context<Self>) -> Self {
        Self {
            target: None,
            load: None,
            diagram: Diagram::default(),
            zoom: 1.,
            offset: (0., 0.),
            selected: None,
            drag: None,
            message: None,
            keep_file: false,
            loading: None,
            focus: cx.focus_handle(),
        }
    }

    pub fn new(target: Target, load: Load, cx: &mut Context<Self>) -> Self {
        let mut this = Self::empty(cx);
        this.target = Some(target);
        this.load = Some(load);
        this.refresh(cx);
        this
    }

    pub fn target(&self) -> Option<&Target> {
        self.target.as_ref()
    }

    pub fn diagram(&self) -> &Diagram {
        &self.diagram
    }

    pub fn message(&self) -> Option<&str> {
        self.message.as_deref()
    }

    fn saved(&self) -> Result<Saved, String> {
        let Some(target) = &self.target else {
            return Ok(Saved::default());
        };
        match std::fs::read(&target.file) {
            Ok(text) => serde_json::from_slice(&text)
                .map_err(|_| format!("{}: {}", tr("erd.broken"), target.file.display())),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Saved::default()),
            Err(error) => Err(format!("{}: {error}", target.file.display())),
        }
    }

    /// Reads the database again; cards stay where they are.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let Some(load) = self.load.clone() else {
            return;
        };
        let read = cx.background_executor().spawn(async move { load() });
        self.message = Some(tr("erd.loading"));
        self.loading = Some(cx.spawn(async move |this, cx| {
            let read = read.await;
            _ = this.update(cx, |this, cx| this.show(read, cx));
        }));
        cx.notify();
    }

    fn show(&mut self, read: Result<Diagram, String>, cx: &mut Context<Self>) {
        self.loading = None;
        match read {
            Ok(mut diagram) => {
                let saved = self.saved();
                self.keep_file = saved.is_err();
                self.message = saved.as_ref().err().cloned();
                let tables = self.target.as_ref().and_then(|t| t.tables.as_deref());
                diagram.restore(&saved.unwrap_or_default(), tables);
                self.diagram = diagram;
                self.selected = None;
                self.drag = None;
                self.save();
            }
            Err(message) => self.message = Some(message),
        }
        cx.notify();
    }

    fn save(&mut self) {
        let Some(target) = &self.target else {
            return;
        };
        if self.keep_file {
            return;
        }
        let kept = self.diagram.keep(self.saved().unwrap_or_default());
        let written = serde_json::to_vec_pretty(&kept)
            .map_err(|error| error.to_string())
            .and_then(|text| {
                if let Some(folder) = target.file.parent() {
                    std::fs::create_dir_all(folder).map_err(|error| error.to_string())?;
                }
                bobr_workspace::write_atomic(&target.file, &text).map_err(|error| error.to_string())
            });
        if let Err(error) = written {
            self.message = Some(error);
        }
    }

    /// Puts a card at a place, as dragging it does.
    pub fn move_table(&mut self, name: &str, x: f32, y: f32, cx: &mut Context<Self>) {
        if let Some(table) = self.diagram.tables.iter_mut().find(|t| t.name == name) {
            (table.x, table.y) = (x.max(0.), y.max(0.));
            self.save();
            cx.notify();
        }
    }

    pub fn hide_table(&mut self, name: &str, cx: &mut Context<Self>) {
        if let Some(table) = self.diagram.tables.iter_mut().find(|t| t.name == name) {
            table.hidden = true;
            self.save();
            cx.notify();
        }
    }

    pub fn show_hidden(&mut self, cx: &mut Context<Self>) {
        for table in &mut self.diagram.tables {
            table.hidden = false;
        }
        self.save();
        cx.notify();
    }

    /// Lays the cards out anew, only when the user asks for it.
    pub fn arrange(&mut self, cx: &mut Context<Self>) {
        self.diagram.arrange();
        self.offset = (0., 0.);
        self.save();
        cx.notify();
    }

    fn zoom_by(&mut self, factor: f32, cx: &mut Context<Self>) {
        self.zoom = (self.zoom * factor).clamp(0.25, 3.);
        cx.notify();
    }

    fn export(&mut self, cx: &mut Context<Self>) {
        let Some(target) = &self.target else {
            return;
        };
        let svg = self.diagram.svg();
        let name = format!("{}.svg", target.title);
        let start = std::env::var_os("HOME").map_or_else(PathBuf::new, PathBuf::from);
        let path = cx.prompt_for_new_path(&start, Some(&name));
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(path))) = path.await else {
                return;
            };
            let message = match std::fs::write(&path, svg) {
                Ok(()) => format!("{}: {}", tr("erd.exported"), path.display()),
                Err(error) => format!("{}: {error}", path.display()),
            };
            _ = this.update(cx, |this, cx| {
                this.message = Some(message);
                cx.notify();
            });
        })
        .detach();
    }

    fn moved(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        let at = (f32::from(event.position.x), f32::from(event.position.y));
        // the button may have gone up outside the window
        if event.pressed_button != Some(MouseButton::Left) {
            return self.release(cx);
        }
        match self.drag {
            Some(Drag::View(from, was)) => {
                self.offset = (was.0 + at.0 - from.0, was.1 + at.1 - from.1);
            }
            Some(Drag::Card(index, from, was)) => {
                if let Some(table) = self.diagram.tables.get_mut(index) {
                    table.x = (was.0 + (at.0 - from.0) / self.zoom).max(0.);
                    table.y = (was.1 + (at.1 - from.1) / self.zoom).max(0.);
                }
            }
            None => return,
        }
        cx.notify();
    }

    fn release(&mut self, cx: &mut Context<Self>) {
        if let Some(Drag::Card(..)) = self.drag.take() {
            self.save();
            cx.notify();
        }
    }

    fn open_table(&self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(target), Some(table)) = (&self.target, self.diagram.tables.get(index)) else {
            return;
        };
        if !table.missing {
            let object = ObjectRef::new(ObjectKind::Table, &*self.diagram.schema, &*table.name)
                .in_database(target.database.as_deref());
            panels::request(Request::Object(object), window, cx);
        }
    }

    fn toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let button = |id: &'static str, label: String| Button::new(id).small().label(label);
        let hidden = self.diagram.tables.iter().filter(|t| t.hidden).count();
        h_flex()
            .gap_1()
            .p_1()
            .child(
                button("zoom-out", "−".to_owned())
                    .on_click(cx.listener(|this, _, _, cx| this.zoom_by(0.8, cx))),
            )
            .child(
                button("zoom-reset", format!("{:.0}%", self.zoom * 100.)).on_click(cx.listener(
                    |this, _, _, cx| {
                        this.offset = (0., 0.);
                        this.zoom_by(1. / this.zoom, cx);
                    },
                )),
            )
            .child(
                button("zoom-in", "+".to_owned())
                    .on_click(cx.listener(|this, _, _, cx| this.zoom_by(1.25, cx))),
            )
            .child(
                button("arrange", tr("erd.arrange"))
                    .on_click(cx.listener(|this, _, _, cx| this.arrange(cx))),
            )
            .child(
                button("refresh-diagram", tr("menu.refresh"))
                    .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
            )
            .child(
                button("export-diagram", tr("erd.export"))
                    .on_click(cx.listener(|this, _, _, cx| this.export(cx))),
            )
            .when(hidden > 0, |row| {
                let label = format!("{} ({hidden})", tr("erd.show_hidden"));
                row.child(
                    button("show-hidden", label)
                        .on_click(cx.listener(|this, _, _, cx| this.show_hidden(cx))),
                )
            })
            .children(
                self.message
                    .clone()
                    .map(|message| div().ml_2().text_xs().child(message)),
            )
    }

    fn lines(&self, cx: &Context<Self>) -> (gpui_kit::AnyElement, Vec<gpui_kit::Div>) {
        let (zoom, offset) = (self.zoom, self.offset);
        let place = move |(x, y): (f32, f32)| (x * zoom + offset.0, y * zoom + offset.1);
        let selected = self.selected.and_then(|i| self.diagram.tables.get(i));
        let mut lines = Vec::new();
        // several relations may end in one row: their cardinalities are written once, together
        let mut ends = BTreeMap::<(i32, i32), BTreeSet<&str>>::new();
        for relation in &self.diagram.relations {
            let Some(route) = self.diagram.route(relation) else {
                continue;
            };
            let lit = selected.is_some_and(|t| t.name == relation.from || t.name == relation.to);
            let (from, to) = relation.ends();
            for (text, end, next) in [(from, route[0], route[1]), (to, route[3], route[2])] {
                let (x, y) = place(end);
                let x = if next.0 >= end.0 {
                    x + 3.
                } else {
                    x - 20. * zoom
                };
                let at = (x.round() as i32, (y - 15. * zoom).round() as i32);
                ends.entry(at).or_default().insert(text);
            }
            lines.push((route.into_iter().map(place).collect::<Vec<_>>(), lit));
        }
        let labels = ends
            .into_iter()
            .map(|((x, y), texts)| {
                div()
                    .absolute()
                    .left(px(x as f32))
                    .top(px(y as f32))
                    .text_size(px(11. * zoom))
                    .child(texts.into_iter().collect::<Vec<_>>().join(", "))
            })
            .collect();
        let plain = cx.theme().muted_foreground;
        let accent = cx.theme().primary;
        let drawing = canvas(
            |_, _, _| (),
            move |bounds, _, window, _| {
                for (line, lit) in lines {
                    let mut path = PathBuilder::stroke(px(if lit { 2. } else { 1. }));
                    let at = |(x, y): (f32, f32)| bounds.origin + point(px(x), px(y));
                    for (i, &corner) in line.iter().enumerate() {
                        match i {
                            0 => path.move_to(at(corner)),
                            _ => path.line_to(at(corner)),
                        }
                    }
                    if let Ok(path) = path.build() {
                        window.paint_path(path, if lit { accent } else { plain });
                    }
                }
            },
        )
        .absolute()
        .size_full();
        (drawing.into_any_element(), labels)
    }

    fn card(&self, index: usize, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let table = &self.diagram.tables[index];
        let zoom = self.zoom;
        let (w, h) = table.size();
        let name = table.name.clone();
        let border = if self.selected == Some(index) {
            cx.theme().primary
        } else {
            cx.theme().border
        };
        let muted = cx.theme().muted_foreground;
        let header = h_flex()
            .h(px(HEADER * zoom))
            .px(px(8. * zoom))
            .justify_between()
            .border_b_1()
            .border_color(border)
            .font_weight(gpui_kit::FontWeight::BOLD)
            .child(div().overflow_hidden().child(table.name.clone()))
            .child(
                div()
                    .id(("hide", index))
                    .px_1()
                    .cursor_pointer()
                    .child("×")
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |this, _, _, cx| this.hide_table(&name, cx))),
            );
        let columns = table.columns.iter().map(|column| {
            h_flex()
                .h(px(ROW * zoom))
                .px(px(8. * zoom))
                .justify_between()
                .gap_2()
                .child(
                    div()
                        .when(column.key, |d| d.font_weight(gpui_kit::FontWeight::BOLD))
                        .child(column.name.clone()),
                )
                .child(div().text_color(muted).child(column.type_name.clone()))
        });
        v_flex()
            .id(("table", index))
            .absolute()
            .left(px(table.x * zoom + self.offset.0))
            .top(px(table.y * zoom + self.offset.1))
            .w(px(w * zoom))
            .h(px(h * zoom))
            .overflow_hidden()
            .text_size(px(12. * zoom))
            .bg(cx.theme().background)
            .border_1()
            .border_color(border)
            .when(table.missing, |d| d.border_dashed())
            .child(header)
            .children(columns)
            .when(table.missing, |d| {
                d.child(
                    div()
                        .px(px(8. * zoom))
                        .text_color(muted)
                        .child(tr("erd.missing")),
                )
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.selected = Some(index);
                    if event.click_count == 2 {
                        this.open_table(index, window, cx);
                    } else if let Some(table) = this.diagram.tables.get(index) {
                        let at = (f32::from(event.position.x), f32::from(event.position.y));
                        this.drag = Some(Drag::Card(index, at, (table.x, table.y)));
                    }
                    cx.notify();
                }),
            )
    }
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

impl Render for DiagramPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.target.is_none() {
            return div()
                .track_focus(&self.focus)
                .size_full()
                .p_2()
                .child(tr("objects.disconnected"));
        }
        let (lines, labels) = self.lines(cx);
        let cards: Vec<_> = (0..self.diagram.tables.len())
            .filter(|&i| !self.diagram.tables[i].hidden)
            .map(|i| self.card(i, cx).into_any_element())
            .collect();
        let area = div()
            .id("diagram")
            .relative()
            .flex_1()
            .w_full()
            .overflow_hidden()
            .bg(cx.theme().muted)
            .child(lines)
            .children(cards)
            .children(labels)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    window.focus(&this.focus, cx);
                    let at = (f32::from(event.position.x), f32::from(event.position.y));
                    this.drag = Some(Drag::View(at, this.offset));
                    this.selected = None;
                    cx.notify();
                }),
            )
            .on_mouse_move(cx.listener(|this, event, _, cx| this.moved(event, cx)))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.release(cx)),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.release(cx)),
            )
            .on_scroll(cx.listener(|this, event: &ScrollEvent, _, cx| {
                let (x, y) = match event.delta {
                    ScrollDelta::Pixels(p) => (f32::from(p.x), f32::from(p.y)),
                    ScrollDelta::Lines(p) => (p.x * ROW, p.y * ROW),
                };
                if event.modifiers.secondary(cx) {
                    this.zoom_by(if y > 0. { 1.1 } else { 0.9 }, cx);
                } else {
                    this.offset = (this.offset.0 + x, this.offset.1 + y);
                    cx.notify();
                }
            }));
        v_flex()
            .track_focus(&self.focus)
            .size_full()
            .child(self.toolbar(cx))
            .child(area)
    }
}
