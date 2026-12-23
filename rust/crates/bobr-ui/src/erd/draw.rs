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

//! How the diagram panel looks: toolbar, cards, notes, lines and the small overview.

use std::collections::{BTreeMap, BTreeSet};

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, Textarea};
use gpui_kit::component::{ActiveTheme as _, Selectable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, Context, Div, FontWeight, Hsla, MouseButton, MouseDownEvent, MouseMoveEvent,
    PathBuilder, ScrollDelta, ScrollEvent, SharedString, Window, canvas, div, point, px, rgb,
};

use super::doc::{Attributes, Notation};
use super::export::{delete_colour, header_colour, parse_colour};
use super::model::{GRID, HEADER, Line, ROW};
use super::view::{DiagramPanel, Drag, DraggedTable, Target};
use crate::i18n::tr;

/// The colours offered for cards and notes.
const SWATCHES: [&str; 6] = [
    "#fff9c4", "#d6eaf8", "#d5f5e3", "#fadbd8", "#e8daef", "#fdebd0",
];

/// The colours of text offered for cards, in turn; after the last one the usual colour.
const TEXTS: [&str; 4] = ["#b03a2e", "#1f618d", "#1e8449", "#6c3483"];

fn button(id: impl Into<SharedString>, label: impl Into<SharedString>) -> Button {
    Button::new(id.into()).small().ghost().label(label)
}

impl DiagramPanel {
    fn toolbar(&self, cx: &mut Context<Self>) -> Div {
        let own = self.target.as_ref().is_some_and(Target::is_own);
        let hidden = self.diagram.tables.iter().filter(|t| t.hidden).count();
        h_flex()
            .flex_wrap()
            .gap_1()
            .p_1()
            .child(
                button("zoom-out", "−")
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
                button("zoom-in", "+")
                    .on_click(cx.listener(|this, _, _, cx| this.zoom_by(1.25, cx))),
            )
            .child(button("undo", "↶").on_click(cx.listener(|this, _, _, cx| this.undo(cx))))
            .child(button("redo", "↷").on_click(cx.listener(|this, _, _, cx| this.redo(cx))))
            .child(
                button("arrange", tr("erd.arrange"))
                    .on_click(cx.listener(|this, _, _, cx| this.arrange(cx))),
            )
            .child(
                button("refresh-diagram", tr("menu.refresh"))
                    .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
            )
            .child(
                button("add-note", tr("erd.add_note"))
                    .on_click(cx.listener(|this, _, _, cx| this.add_note(cx))),
            )
            .when(own, |row| {
                row.child(
                    button("add-table", tr("erd.add_table"))
                        .selected(self.offered.is_some())
                        .on_click(cx.listener(|this, _, window, cx| this.offer(window, cx))),
                )
            })
            .child(
                button("view-options", tr("erd.view"))
                    .selected(self.options)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.options = !this.options;
                        cx.notify();
                    })),
            )
            .child(
                button("export-diagram", tr("erd.export"))
                    .selected(self.formats)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.formats = !this.formats;
                        cx.notify();
                    })),
            )
            .child(
                button("print-diagram", tr("erd.print"))
                    .on_click(cx.listener(|this, _, _, cx| this.print(cx))),
            )
            .when(hidden > 0, |row| {
                let label = format!("{} ({hidden})", tr("erd.show_hidden"));
                row.child(
                    button("show-hidden", label)
                        .on_click(cx.listener(|this, _, _, cx| this.show_hidden(cx))),
                )
            })
            .children(
                self.search
                    .as_ref()
                    .map(|search| div().w(px(180.)).child(Input::new(search))),
            )
            .children(
                self.message
                    .clone()
                    .map(|message| div().ml_2().text_xs().child(message)),
            )
    }

    /// The look of the diagram.
    fn view_row(&self, cx: &mut Context<Self>) -> Div {
        let style = &self.state.style;
        let mut row = h_flex().flex_wrap().gap_1().px_1();
        macro_rules! switch {
            ($field:ident, $label:literal) => {
                row = row.child(
                    button(stringify!($field), tr($label))
                        .selected(style.$field)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.set_style(cx, |style| style.$field = !style.$field)
                        })),
                );
            };
        }
        macro_rules! choice {
            ($field:ident, $value:expr, $id:literal, $label:literal) => {
                row = row.child(
                    button($id, tr($label))
                        .selected(style.$field == $value)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.set_style(cx, |style| style.$field = $value)
                        })),
                );
            };
        }
        choice!(
            attributes,
            Attributes::All,
            "columns-all",
            "erd.columns_all"
        );
        choice!(
            attributes,
            Attributes::Keys,
            "columns-keys",
            "erd.columns_keys"
        );
        choice!(
            attributes,
            Attributes::Primary,
            "columns-primary",
            "erd.columns_primary"
        );
        choice!(
            attributes,
            Attributes::None,
            "columns-none",
            "erd.columns_none"
        );
        switch!(types, "erd.types");
        switch!(required, "erd.required");
        switch!(comments, "erd.comments");
        switch!(sorted, "erd.sorted");
        switch!(schema_names, "erd.schema_names");
        switch!(views, "erd.views");
        switch!(partitions, "erd.partitions");
        choice!(
            notation,
            Notation::Numbers,
            "notation-numbers",
            "erd.notation_numbers"
        );
        choice!(
            notation,
            Notation::CrowsFoot,
            "notation-crow",
            "erd.notation_crow"
        );
        choice!(
            notation,
            Notation::Idef1x,
            "notation-idef",
            "erd.notation_idef"
        );
        switch!(straight, "erd.straight");
        switch!(colour_deletes, "erd.colour_deletes");
        switch!(colour_schemas, "erd.colour_schemas");
        switch!(grid, "erd.grid");
        switch!(snap, "erd.snap");
        switch!(overview, "erd.overview");
        switch!(letter, "erd.letter");
        switch!(landscape, "erd.landscape");
        switch!(split, "erd.split");
        let margin = style.margin;
        row = row.child(
            button("margin", format!("{}: {margin} mm", tr("erd.margin"))).on_click(cx.listener(
                move |this, _, _, cx| {
                    this.set_style(cx, |style| style.margin = (margin / 5 + 1) % 5 * 5)
                },
            )),
        );
        row.child(
            button("keep-style", tr("erd.keep_style"))
                .on_click(cx.listener(|this, _, _, cx| this.keep_style(cx))),
        )
    }

    fn export_row(&self, cx: &mut Context<Self>) -> Div {
        h_flex()
            .gap_1()
            .px_1()
            .children(
                ["svg", "png", "gif", "bmp", "pdf", "graphml", "erd"].map(|extension| {
                    button(format!("export-{extension}"), extension.to_uppercase())
                        .on_click(cx.listener(move |this, _, _, cx| this.export(extension, cx)))
                }),
            )
    }

    /// What can be done with the selection; nothing when there is none.
    fn selection_row(&self, cx: &mut Context<Self>) -> Option<Div> {
        let picked = !self.picked.is_empty();
        let linking = !self.link_from.is_empty();
        let cards = !self.selected.is_empty();
        let note = self.note.is_some();
        let relation = self.relation.as_ref().is_some_and(|id| {
            self.diagram
                .relations
                .iter()
                .any(|r| r.logical && r.id() == *id)
        });
        if !(picked || linking || cards || note || relation) {
            return None;
        }
        let mut row = h_flex().flex_wrap().gap_1().px_1().items_center();
        if cards || note {
            row = row.children(SWATCHES.map(|colour| {
                div()
                    .id(colour)
                    .size(px(16.))
                    .border_1()
                    .border_color(cx.theme().border)
                    .bg(rgb(parse_colour(colour).unwrap_or_default()))
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.set_colour(Some(colour.to_owned()), cx)
                    }))
            }));
            row = row.child(
                button("no-colour", tr("erd.no_colour"))
                    .on_click(cx.listener(|this, _, _, cx| this.set_colour(None, cx))),
            );
        }
        if cards {
            let choices = [
                (None, "erd.columns_default"),
                (Some(Attributes::All), "erd.columns_all"),
                (Some(Attributes::Keys), "erd.columns_keys"),
                (Some(Attributes::None), "erd.columns_none"),
            ];
            row = row.children(choices.map(|(value, label)| {
                button(format!("own-{label}"), tr(label))
                    .on_click(cx.listener(move |this, _, _, cx| this.set_visibility(value, cx)))
            }));
        }
        if cards {
            row = row
                .child(
                    button("transparent", tr("erd.transparent")).on_click(cx.listener(
                        |this, _, _, cx| {
                            this.set_look(cx, |look| look.transparent = !look.transparent)
                        },
                    )),
                )
                .child(button("border", tr("erd.border")).on_click(cx.listener(
                    // 1, 2 and 3 points in turn
                    |this, _, _, cx| {
                        this.set_look(cx, |look| look.border = (look.border.max(1) % 3 + 1) % 4)
                    },
                )))
                .child(
                    button("smaller", "A−").on_click(cx.listener(|this, _, _, cx| {
                        this.set_look(cx, |look| {
                            look.size = ((look.scale() * 100.) as u16).saturating_sub(10).max(60)
                        })
                    })),
                )
                .child(
                    button("bigger", "A+").on_click(cx.listener(|this, _, _, cx| {
                        this.set_look(cx, |look| {
                            look.size = ((look.scale() * 100.) as u16 + 10).min(250)
                        })
                    })),
                )
                .child(
                    button("text-colour", tr("erd.text_colour")).on_click(cx.listener(
                        |this, _, _, cx| {
                            this.set_look(cx, |look| {
                                let at =
                                    TEXTS.iter().position(|&c| look.text.as_deref() == Some(c));
                                let next = TEXTS.get(at.map_or(0, |i| i + 1));
                                look.text = next.map(|&c| c.to_owned());
                            })
                        },
                    )),
                )
                .children(
                    self.font
                        .as_ref()
                        .map(|font| div().w(px(140.)).child(Input::new(font).xsmall())),
                );
        }
        if note {
            row = row
                .child(
                    button("note-front", tr("erd.front"))
                        .on_click(cx.listener(|this, _, _, cx| this.order_note(false, cx))),
                )
                .child(
                    button("note-back", tr("erd.back"))
                        .on_click(cx.listener(|this, _, _, cx| this.order_note(true, cx))),
                );
        }
        if picked {
            row = row
                .child(
                    button("logical-key", tr("erd.key"))
                        .on_click(cx.listener(|this, _, _, cx| this.set_key(cx))),
                )
                .child(
                    button("link-from", tr("erd.link_from"))
                        .on_click(cx.listener(|this, _, _, cx| this.link_from(cx))),
                );
        }
        if linking {
            let from: Vec<String> = (self.link_from.iter())
                .map(|(t, c)| format!("{t}.{c}"))
                .collect();
            row = row
                .child(div().text_xs().child(format!("{} →", from.join(", "))))
                .when(picked, |row| {
                    row.child(
                        button("link-to", tr("erd.link_to"))
                            .on_click(cx.listener(|this, _, _, cx| this.link_to(cx))),
                    )
                });
        }
        if cards || note || relation {
            row = row.child(
                button("delete-selected", tr("erd.delete"))
                    .on_click(cx.listener(|this, _, _, cx| this.delete(cx))),
            );
        }
        Some(row)
    }

    /// The list of the tables which can be added to a diagram of the user's own.
    fn offered_list(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let offered = self.offered.as_ref()?;
        let input = self.filter.as_ref()?;
        let wanted = input.read(cx).value().to_lowercase();
        let rows: Vec<AnyElement> = offered
            .iter()
            .filter(|member| !self.state.members.contains(member))
            .filter(|(s, t)| format!("{s}.{t}").to_lowercase().contains(&wanted))
            // more than a person reads; the filter narrows the rest
            .take(200)
            .map(|(s, t)| {
                let (schema, table) = (s.clone(), t.clone());
                div()
                    .id(SharedString::from(format!("offer-{s}.{t}")))
                    .px_2()
                    .cursor_pointer()
                    .hover(|d| d.bg(cx.theme().accent))
                    .child(format!("{s}.{t}"))
                    .on_click(
                        cx.listener(move |this, _, _, cx| this.add_table(&schema, &table, cx)),
                    )
                    .into_any_element()
            })
            .collect();
        let list = v_flex()
            .w(px(240.))
            .h_full()
            .p_1()
            .gap_1()
            .text_sm()
            .child(Input::new(input))
            .child(
                v_flex()
                    .id("offered")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .children(rows),
            );
        Some(list.into_any_element())
    }

    fn lines(&self, cx: &Context<Self>) -> (AnyElement, Vec<Div>) {
        let (zoom, offset) = (self.zoom, self.offset);
        let place = move |(x, y): (f32, f32)| (x * zoom + offset.0, y * zoom + offset.1);
        let style = &self.diagram.style;
        let plain: Hsla = cx.theme().muted_foreground;
        let accent: Hsla = cx.theme().primary;
        // line, colour, width, dashed
        let mut strokes: Vec<(Line, Hsla, f32, bool)> = Vec::new();
        // several relations may end in one row: their cardinalities are written once, together
        let mut ends = BTreeMap::<(i32, i32), BTreeSet<&str>>::new();
        for relation in &self.diagram.relations {
            let Some(route) = self.diagram.route(relation) else {
                continue;
            };
            let chosen = self.relation.as_deref() == Some(relation.id().as_str());
            let lit = chosen
                || self.selected.contains(&relation.from)
                || self.selected.contains(&relation.to);
            let colour = match () {
                () if lit => accent,
                () if style.colour_deletes && !relation.logical => {
                    rgb(delete_colour(relation.on_delete)).into()
                }
                () => plain,
            };
            let width = if lit { 2. } else { 1. };
            for mark in self.diagram.marks(relation, &route) {
                strokes.push((mark.into_iter().map(place).collect(), colour, width, false));
            }
            if style.notation == Notation::Numbers {
                let (from, to) = relation.ends();
                let n = route.len();
                for (text, end, next) in
                    [(from, route[0], route[1]), (to, route[n - 1], route[n - 2])]
                {
                    let (x, y) = place(end);
                    let x = if next.0 >= end.0 {
                        x + 3.
                    } else {
                        x - 20. * zoom
                    };
                    let at = (x.round() as i32, (y - 15. * zoom).round() as i32);
                    ends.entry(at).or_default().insert(text);
                }
            }
            if chosen {
                // the corners which can be dragged
                for &(x, y) in &route[1..route.len() - 1] {
                    let (x, y) = place((x, y));
                    let square = vec![
                        (x - 3., y - 3.),
                        (x + 3., y - 3.),
                        (x + 3., y + 3.),
                        (x - 3., y + 3.),
                        (x - 3., y - 3.),
                    ];
                    strokes.push((square, accent, 1., false));
                }
            }
            let line = route.into_iter().map(place).collect();
            strokes.push((line, colour, width, self.diagram.dashed(relation)));
        }
        if let Some(Drag::Band(from, to)) = &self.drag {
            let (a, b) = (place(*from), place(*to));
            strokes.push((vec![a, (b.0, a.1), b, (a.0, b.1), a], accent, 1., true));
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
        let grid = style.grid.then(|| (GRID * zoom, offset, cx.theme().border));
        let entity = cx.entity().downgrade();
        let drawing = canvas(
            // the panel needs the place of the drawing to read the pointer
            move |bounds, _, cx| {
                let origin = (f32::from(bounds.origin.x), f32::from(bounds.origin.y));
                let size = (f32::from(bounds.size.width), f32::from(bounds.size.height));
                _ = entity.update(cx, |this, _| (this.origin, this.area) = (origin, size));
            },
            move |bounds, _, window, _| {
                let at = |(x, y): (f32, f32)| bounds.origin + point(px(x), px(y));
                let mut draw = |line: &[(f32, f32)], colour: Hsla, width: f32, dashed: bool| {
                    let mut path = PathBuilder::stroke(px(width));
                    if dashed {
                        path = path.dash_array(&[px(5.), px(3.)]);
                    }
                    for (i, &corner) in line.iter().enumerate() {
                        match i {
                            0 => path.move_to(at(corner)),
                            _ => path.line_to(at(corner)),
                        }
                    }
                    if let Ok(path) = path.build() {
                        window.paint_path(path, colour);
                    }
                };
                if let Some((step, offset, colour)) = grid {
                    let (w, h) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
                    let mut x = offset.0.rem_euclid(step);
                    while x < w {
                        draw(&[(x, 0.), (x, h)], colour, 1., false);
                        x += step;
                    }
                    let mut y = offset.1.rem_euclid(step);
                    while y < h {
                        draw(&[(0., y), (w, y)], colour, 1., false);
                        y += step;
                    }
                }
                for (line, colour, width, dashed) in &strokes {
                    draw(line, *colour, *width, *dashed);
                }
            },
        )
        .absolute()
        .size_full();
        (drawing.into_any_element(), labels)
    }

    fn card(&self, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let table = &self.diagram.tables[index];
        // a card of another size draws everything in that size
        let zoom = self.zoom * table.look.scale();
        let (w, h) = table.size();
        let name = table.name.clone();
        let chosen = self.selected.contains(&name);
        let border = if chosen {
            cx.theme().primary
        } else {
            cx.theme().border
        };
        let muted = cx.theme().muted_foreground;
        let fill = table.color.as_deref().and_then(parse_colour);
        let background: Hsla = fill.map_or(cx.theme().background, |c| rgb(c).into());
        // the colours to choose from are light, so their texts are dark in every theme
        let text: Hsla = match table.look.text.as_deref().and_then(parse_colour) {
            Some(colour) => rgb(colour).into(),
            None => fill.map_or(cx.theme().foreground, |_| rgb(0x20_20_20).into()),
        };
        let width = f32::from(table.look.border.max(1));
        let schema = header_colour(&self.diagram, table);
        let hidden = name.clone();
        let header = h_flex()
            .h(px(HEADER * zoom))
            .px(px(8. * zoom))
            .justify_between()
            .border_b_1()
            .border_color(border)
            .font_weight(FontWeight::BOLD)
            .when_some(schema, |d, colour| {
                d.bg(rgb(colour)).text_color(rgb(0x20_20_20))
            })
            .child(div().overflow_hidden().child(table.title.clone()))
            .child(
                div()
                    .id(("hide", index))
                    .px_1()
                    .cursor_pointer()
                    .child("×")
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |this, _, _, cx| this.hide_table(&hidden, cx))),
            );
        let columns: Vec<AnyElement> = table
            .shown
            .iter()
            .zip(&table.rows)
            .enumerate()
            .map(|(row, (&column, (label, right)))| {
                let column = &table.columns[column];
                let pick = (name.clone(), column.name.clone());
                let picked = self.picked.contains(&pick) || self.link_from.contains(&pick);
                h_flex()
                    .id(("column", index * 10_000 + row))
                    .h(px(ROW * zoom))
                    .px(px(8. * zoom))
                    .justify_between()
                    .gap_2()
                    .when(picked, |d| d.bg(cx.theme().accent))
                    .child(
                        div()
                            .when(column.key, |d| d.font_weight(FontWeight::BOLD))
                            .child(label.clone()),
                    )
                    .child(
                        div()
                            .text_color(muted)
                            .overflow_hidden()
                            .child(right.clone()),
                    )
                    .on_click(
                        cx.listener(move |this, event: &gpui_kit::ClickEvent, _, cx| {
                            let more = event.modifiers().secondary(cx) || event.modifiers().shift;
                            this.pick(&pick.0, &pick.1, more, cx)
                        }),
                    )
                    .into_any_element()
            })
            .collect();
        v_flex()
            .id(("table", index))
            .absolute()
            .left(px(table.x * self.zoom + self.offset.0))
            .top(px(table.y * self.zoom + self.offset.1))
            .w(px(w * self.zoom))
            .h(px(h * self.zoom))
            .overflow_hidden()
            .text_size(px(12. * zoom))
            .text_color(text)
            .when_some(table.look.font.clone(), |d, font| d.font_family(font))
            .when(!table.look.transparent, |d| d.bg(background))
            .border(px(width))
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
                    window.focus(&this.focus, cx);
                    let more = event.modifiers.secondary(cx) || event.modifiers.shift;
                    this.select(&name, more, cx);
                    if event.click_count == 2 {
                        this.open_table(&name, window, cx);
                    } else if this.selected.contains(&name) {
                        let at = (f32::from(event.position.x), f32::from(event.position.y));
                        this.drag = Some(Drag::Items(at, Box::new(this.state.clone())));
                    }
                }),
            )
            .into_any_element()
    }

    fn note_box(&self, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let note = &self.state.notes[index];
        let zoom = self.zoom;
        let fill = note.color.as_deref().and_then(parse_colour);
        let border = if self.note == Some(index) {
            cx.theme().primary
        } else {
            cx.theme().border
        };
        div()
            .id(("note", index))
            .absolute()
            .left(px(note.x * zoom + self.offset.0))
            .top(px(note.y * zoom + self.offset.1))
            .w(px(note.width * zoom))
            .h(px(note.height * zoom))
            .p(px(6. * zoom))
            .overflow_hidden()
            .text_size(px(12. * zoom))
            .bg(rgb(fill.unwrap_or(0xff_f9_c4)))
            .text_color(rgb(0x20_20_20))
            .border_1()
            .border_color(border)
            .child(note.text.clone())
            .child(
                div()
                    .id(("resize", index))
                    .absolute()
                    .right_0()
                    .bottom_0()
                    .size(px(10.))
                    .bg(border)
                    .cursor_nwse_resize()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                            cx.stop_propagation();
                            window.focus(&this.focus, cx);
                            this.selected.clear();
                            this.note = Some(index);
                            let at = (f32::from(event.position.x), f32::from(event.position.y));
                            let before = Box::new(this.state.clone());
                            this.drag = Some(Drag::Resize(index, at, before));
                            cx.notify();
                        }),
                    ),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    window.focus(&this.focus, cx);
                    this.selected.clear();
                    this.relation = None;
                    this.note = Some(index);
                    let at = (f32::from(event.position.x), f32::from(event.position.y));
                    this.drag = Some(Drag::Items(at, Box::new(this.state.clone())));
                    cx.notify();
                }),
            )
            .into_any_element()
    }

    /// The whole diagram in a corner; a press moves the view there.
    fn overview(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.diagram.style.overview {
            return None;
        }
        const WIDTH: f32 = 180.;
        const HEIGHT: f32 = 120.;
        let (right, bottom) = self.diagram.extent();
        let scale = (WIDTH / right.max(1.)).min(HEIGHT / bottom.max(1.));
        let cards = self.diagram.cards().map(|(_, t)| {
            let (w, h) = t.size();
            let colour = if self.selected.contains(&t.name) {
                cx.theme().primary
            } else {
                cx.theme().muted_foreground
            };
            let (at, middle) = ((t.x, t.y), t.name.clone());
            div()
                .id(SharedString::from(format!("mini-{middle}")))
                .absolute()
                .left(px(t.x * scale))
                .top(px(t.y * scale))
                .w(px((w * scale).max(2.)))
                .h(px((h * scale).max(2.)))
                .bg(colour)
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.center(at);
                        cx.notify();
                    }),
                )
        });
        let map = div()
            .absolute()
            .right_2()
            .bottom_2()
            .w(px(WIDTH))
            .h(px(HEIGHT))
            .overflow_hidden()
            .bg(cx.theme().background)
            .border_1()
            .border_color(cx.theme().border)
            .children(cards);
        Some(map.into_any_element())
    }
}

impl Render for DiagramPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.target.is_none() {
            return div()
                .track_focus(&self.focus)
                .size_full()
                .p_2()
                .child(tr("objects.disconnected"));
        }
        self.inputs(window, cx);
        let (lines, labels) = self.lines(cx);
        let shown: Vec<usize> = self.diagram.cards().map(|(i, _)| i).collect();
        let cards: Vec<AnyElement> = shown.into_iter().map(|i| self.card(i, cx)).collect();
        let (mut under, mut over) = (Vec::new(), Vec::new());
        for i in 0..self.state.notes.len() {
            let back = self.state.notes[i].back;
            let note = self.note_box(i, cx);
            if back {
                under.push(note);
            } else {
                over.push(note);
            }
        }
        let area = div()
            .id("diagram")
            .on_drop(
                cx.listener(|this, dragged: &DraggedTable, _, cx| this.drop_table(dragged, cx)),
            )
            .relative()
            .flex_1()
            .h_full()
            .overflow_hidden()
            .bg(cx.theme().muted)
            .child(lines)
            .children(under)
            .children(cards)
            .children(over)
            .children(labels)
            .children(self.overview(cx))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    window.focus(&this.focus, cx);
                    let at = (f32::from(event.position.x), f32::from(event.position.y));
                    let twice = event.click_count == 2;
                    this.press_ground(at, event.modifiers.shift, twice, cx);
                }),
            )
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                // the button may have gone up outside the window
                if event.pressed_button != Some(MouseButton::Left) {
                    return this.release(cx);
                }
                let at = (f32::from(event.position.x), f32::from(event.position.y));
                this.drag_to(at, cx);
            }))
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
        let editor = self
            .note
            .and(self.editor.as_ref())
            .map(|editor| div().h(px(80.)).p_1().child(Textarea::new(editor)));
        v_flex()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key))
            .size_full()
            .child(self.toolbar(cx))
            .when(self.options, |d| d.child(self.view_row(cx)))
            .when(self.formats, |d| d.child(self.export_row(cx)))
            .children(self.selection_row(cx))
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .children(self.offered_list(cx))
                    .child(area),
            )
            .children(editor)
    }
}
