//! The Spatial panel: the geometries of the selected or the loaded rows on one plane, drawn
//! from their own coordinates. Nothing leaves the computer and nothing is projected.

use bobr_data::Value;
use gpui_kit::component::{
    ActiveTheme as _, Selectable as _, Sizable as _,
    button::{Button, ButtonVariants as _},
    h_flex, v_flex,
};
use gpui_kit::prelude::*;
use gpui_kit::{
    Bounds, ClipboardItem, Context, Entity, EntityId, Hsla, MouseButton, MouseDownEvent,
    MouseMoveEvent, PathBuilder, Pixels, ScrollDelta, ScrollEvent, Window, canvas, div, point, px,
};
use serde_json::json;

use super::shape::{self, Geometry, Primitive};
use crate::grid::Grid;
use crate::i18n::tr;
use crate::results::ResultsView;
use crate::results::panels::{chart::rows_of, message};

/// More geometries than this are not drawn.
pub const MAX_FEATURES: usize = 5000;
/// Half the side of the square of a point, and how near a click must be, in pixels.
const POINT: f32 = 4.;
const NEAR: f32 = 6.;
/// Characters of the geometry shown under the drawing.
const SHOWN: usize = 400;

/// One cell which is a geometry.
pub struct Feature {
    /// Its row as the grid numbers it, from 1, and its column.
    pub row: usize,
    pub column: usize,
    pub geometry: Geometry,
    /// The value as it came.
    pub text: String,
    drawn: Vec<Primitive>,
}

/// The geometries of a result, and what could not be drawn.
#[derive(Default)]
pub struct Layer {
    pub features: Vec<Feature>,
    pub nulls: usize,
    pub empty: usize,
    /// Row and reason of the values which are no geometry.
    pub broken: Vec<(usize, String)>,
    /// Geometries left out above [`MAX_FEATURES`].
    pub left_out: usize,
    /// The different SRIDs which were seen.
    pub srids: Vec<Option<i32>>,
}

fn read(value: &Value) -> Option<Result<(Geometry, String), String>> {
    let parsed = match value {
        Value::Null => return None,
        Value::Bytes(bytes) => shape::from_wkb(bytes).map(|g| {
            let text = g.ewkt();
            (g, text)
        }),
        other => {
            let text = other.text().unwrap_or_default();
            shape::parse(&text).map(|g| (g, text))
        }
    };
    Some(parsed)
}

/// The columns of geometries: the selected ones of them, else the first. A column is one by the
/// type of the database, or because its first value is a geometry.
fn columns(grid: &Grid, types: &[String]) -> Vec<usize> {
    let is_geometry = |&column: &usize| {
        let named = types.get(column);
        if named.is_some_and(|t| t.ends_with("geometry") || t.ends_with("geography")) {
            return true;
        }
        let first = grid.table.order().iter().take(100).find_map(|&id| {
            let row = grid.table.row(id)?;
            read(&row[column])
        });
        first.is_some_and(|parsed| parsed.is_ok())
    };
    let selected: Vec<usize> = grid
        .selected_columns()
        .into_iter()
        .filter(is_geometry)
        .collect();
    match selected.is_empty() {
        false => selected,
        true => (0..grid.columns.names.len())
            .find(is_geometry)
            .into_iter()
            .collect(),
    }
}

fn collect(grid: &Grid, columns: &[usize]) -> Layer {
    let mut layer = Layer::default();
    let (ids, selection) = rows_of(grid);
    // the numbers of the grid, also of selected rows
    let numbers: Vec<usize> = match selection {
        false => (1..=ids.len()).collect(),
        true => {
            let order = grid.table.order();
            let at = order.iter().enumerate();
            at.filter(|(_, id)| ids.contains(id))
                .map(|(at, _)| at + 1)
                .collect()
        }
    };
    for (&id, number) in ids.iter().zip(numbers) {
        let Some(row) = grid.table.row(id) else {
            continue;
        };
        for &column in columns {
            match read(&row[column]) {
                None => layer.nulls += 1,
                Some(Err(reason)) => layer.broken.push((number, reason)),
                Some(Ok((geometry, _))) if geometry.is_empty() => layer.empty += 1,
                Some(Ok(_)) if layer.features.len() == MAX_FEATURES => layer.left_out += 1,
                Some(Ok((geometry, text))) => {
                    if !layer.srids.contains(&geometry.srid) {
                        layer.srids.push(geometry.srid);
                    }
                    layer.features.push(Feature {
                        row: number,
                        column,
                        drawn: geometry.primitives(),
                        geometry,
                        text,
                    });
                }
            }
        }
    }
    layer
}

impl Layer {
    /// The features as a GeoJSON collection, in their own coordinates.
    pub fn geo_json(&self, names: &[String]) -> String {
        let features: Vec<_> = self
            .features
            .iter()
            .map(|f| {
                json!({
                    "type": "Feature",
                    "properties": {
                        "row": f.row,
                        "column": names.get(f.column),
                        "srid": f.geometry.srid,
                    },
                    "geometry": f.geometry.geo_json(),
                })
            })
            .collect();
        json!({"type": "FeatureCollection", "features": features}).to_string()
    }

    fn bounds(&self) -> Option<([f64; 2], [f64; 2])> {
        let corners: Vec<Primitive> = self
            .features
            .iter()
            .filter_map(|f| f.geometry.bounds())
            .map(|(low, high)| Primitive::Line(vec![low, high]))
            .collect();
        shape::bounds(&corners)
    }
}

/// Where the plane is in the drawing: its middle and the pixels of one unit, y upwards.
#[derive(Debug, Clone, Copy)]
struct Camera {
    center: [f64; 2],
    scale: f64,
}

impl Camera {
    /// All of `bounds` in a drawing of `size`, with a margin.
    fn fit(bounds: Option<([f64; 2], [f64; 2])>, size: (f32, f32)) -> Self {
        let (low, high) = bounds.unwrap_or(([-1., -1.], [1., 1.]));
        let span = |at: usize, side: f32| {
            let span = high[at] - low[at];
            match span > 0. {
                true => f64::from(side.max(50.) - 30.) / span,
                false => f64::INFINITY,
            }
        };
        let scale = span(0, size.0).min(span(1, size.1));
        Self {
            center: [(low[0] + high[0]) / 2., (low[1] + high[1]) / 2.],
            // one point alone
            scale: if scale.is_finite() { scale } else { 100. },
        }
    }

    fn screen(&self, p: [f64; 2], size: (f32, f32)) -> (f32, f32) {
        (
            size.0 / 2. + ((p[0] - self.center[0]) * self.scale) as f32,
            size.1 / 2. - ((p[1] - self.center[1]) * self.scale) as f32,
        )
    }

    fn plane(&self, at: (f32, f32), size: (f32, f32)) -> [f64; 2] {
        [
            self.center[0] + f64::from(at.0 - size.0 / 2.) / self.scale,
            self.center[1] - f64::from(at.1 - size.1 / 2.) / self.scale,
        ]
    }
}

#[derive(PartialEq)]
struct Key {
    grid: EntityId,
    revision: u64,
    selection: Option<(usize, usize, Vec<usize>)>,
}

pub struct SpatialPanel {
    view: Entity<ResultsView>,
    layer: Option<(Key, Layer)>,
    /// `None` until the drawing is fitted.
    camera: Option<Camera>,
    /// The place of the drawing in the window, from the last frame.
    bounds: Bounds<Pixels>,
    chosen: Option<usize>,
    /// Where a drag of the plane started, and whether it moved.
    drag: Option<((f32, f32), bool)>,
    pointer: Option<[f64; 2]>,
}

impl SpatialPanel {
    pub fn new(view: Entity<ResultsView>) -> Self {
        Self {
            view,
            layer: None,
            camera: None,
            bounds: Bounds::default(),
            chosen: None,
            drag: None,
            pointer: None,
        }
    }

    pub fn layer(&self) -> Option<&Layer> {
        self.layer.as_ref().map(|(_, layer)| layer)
    }

    pub fn chosen(&self) -> Option<&Feature> {
        self.layer()?.features.get(self.chosen?)
    }

    fn size(&self) -> (f32, f32) {
        let size = self.bounds.size;
        (f32::from(size.width), f32::from(size.height))
    }

    fn camera(&self) -> Camera {
        let bounds = self.layer().and_then(Layer::bounds);
        self.camera
            .unwrap_or_else(|| Camera::fit(bounds, self.size()))
    }

    /// The pointer within the drawing.
    fn within(&self, at: gpui_kit::Point<Pixels>) -> (f32, f32) {
        let at = at - self.bounds.origin;
        (f32::from(at.x), f32::from(at.y))
    }

    pub fn zoom(&mut self, factor: f64, cx: &mut Context<Self>) {
        let mut camera = self.camera();
        camera.scale = (camera.scale * factor).clamp(1e-9, 1e12);
        self.camera = Some(camera);
        cx.notify();
    }

    /// The top one of the geometries at a place of the drawing.
    pub fn choose_at(&mut self, at: (f32, f32), cx: &mut Context<Self>) {
        let camera = self.camera();
        let p = camera.plane(at, self.size());
        let near = f64::from(NEAR) / camera.scale;
        self.chosen = self.layer().and_then(|layer| {
            layer
                .features
                .iter()
                .rposition(|f| f.drawn.iter().any(|d| shape::hits(d, p, near)))
        });
        cx.notify();
    }

    fn details(
        &self,
        names: &[String],
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let feature = self.chosen()?;
        let geometry = &feature.geometry;
        let srid = geometry
            .srid
            .map_or_else(|| tr("gis.unknown"), |srid| srid.to_string());
        let mut lines = vec![
            format!(
                "{} {} · {} · {}",
                tr("gis.row"),
                feature.row,
                names.get(feature.column).map_or("", String::as_str),
                geometry.kind.word()
            ),
            format!("SRID: {srid}"),
        ];
        if let Some((low, high)) = geometry.bounds() {
            lines.push(format!(
                "x {} … {}, y {} … {}",
                low[0], high[0], low[1], high[1]
            ));
        }
        let wkt = geometry.wkt();
        lines.push(match wkt.char_indices().nth(SHOWN) {
            Some((end, _)) => format!("{}…", &wkt[..end]),
            None => wkt,
        });
        let copy = |id: &'static str, label: &str, text: String| {
            Button::new(id)
                .ghost()
                .xsmall()
                .label(format!("{} {label}", tr("gis.copy")))
                .on_click(move |_, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(text.clone()))
                })
        };
        let buttons = h_flex()
            .flex_wrap()
            .child(copy("gis-wkt", "WKT", geometry.ewkt()))
            .child(copy("gis-json", "GeoJSON", geometry.geo_json().to_string()))
            .child(copy("gis-value", &tr("gis.value"), feature.text.clone()));
        Some(
            v_flex()
                .id("gis-details")
                .max_h(px(160.))
                .overflow_y_scroll()
                .text_color(cx.theme().foreground)
                .children(lines.into_iter().map(|line| div().child(line)))
                .child(buttons),
        )
    }

    fn drawing(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let camera = self.camera;
        let entity = cx.entity();
        let (plain, chosen) = (cx.theme().blue, cx.theme().red);
        let layer = self.layer().expect("made before");
        let fitted = layer.bounds();
        // the chosen one is drawn last, over the others
        let shapes: Vec<(Vec<Primitive>, Hsla)> = layer
            .features
            .iter()
            .enumerate()
            .filter(|(at, _)| Some(*at) != self.chosen)
            .map(|(_, f)| (f.drawn.clone(), plain))
            .chain(self.chosen().map(|f| (f.drawn.clone(), chosen)))
            .collect();
        canvas(
            // the panel needs the place of the drawing to read the pointer
            move |bounds, _, cx| {
                entity.update(cx, |this, cx| {
                    if this.bounds != bounds {
                        this.bounds = bounds;
                        cx.notify();
                    }
                });
            },
            move |bounds, _, window, _| {
                let size = (f32::from(bounds.size.width), f32::from(bounds.size.height));
                let camera = camera.unwrap_or_else(|| Camera::fit(fitted, size));
                let at = |p: [f64; 2]| {
                    let (x, y) = camera.screen(p, size);
                    bounds.origin + point(px(x), px(y))
                };
                let trace = |mut path: PathBuilder, lines: &[Vec<[f64; 2]>]| {
                    for line in lines {
                        for (i, &corner) in line.iter().enumerate() {
                            match i {
                                0 => path.move_to(at(corner)),
                                _ => path.line_to(at(corner)),
                            }
                        }
                    }
                    path.build()
                };
                for (primitives, colour) in &shapes {
                    for primitive in primitives {
                        match primitive {
                            Primitive::Point(p) => {
                                let side = px(POINT * 2.);
                                let corner = at(*p) - point(px(POINT), px(POINT));
                                window.paint_quad(gpui_kit::fill(
                                    Bounds::new(corner, gpui_kit::size(side, side)),
                                    *colour,
                                ));
                            }
                            Primitive::Line(line) => {
                                let lines = std::slice::from_ref(line);
                                if let Ok(path) = trace(PathBuilder::stroke(px(2.)), lines) {
                                    window.paint_path(path, *colour);
                                }
                            }
                            Primitive::Area(rings) => {
                                // the holes stay empty: the fill counts the outlines
                                if let Ok(path) = trace(PathBuilder::fill(), rings) {
                                    window.paint_path(path, colour.opacity(0.25));
                                }
                                if let Ok(path) = trace(PathBuilder::stroke(px(1.)), rings) {
                                    window.paint_path(path, *colour);
                                }
                            }
                        }
                    }
                }
            },
        )
        .size_full()
    }
}

impl Render for SpatialPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let results = self.view.read(cx);
        let types = results.types().to_vec();
        let Some(view) = results.grid().cloned() else {
            return message(tr("results.empty"), cx);
        };
        let delegate = view.read(cx).state.read(cx).delegate();
        let grid = &delegate.grid;
        let more = delegate.more;
        let names = grid.columns.names.clone();
        let key = Key {
            grid: view.entity_id(),
            revision: delegate.revision,
            selection: grid
                .selection
                .as_ref()
                .map(|s| (s.anchor().row, s.cursor.row, grid.selected_columns())),
        };
        if self.layer.as_ref().is_none_or(|(of, _)| *of != key) {
            let columns = columns(grid, &types);
            let layer = collect(grid, &columns);
            // another result is fitted anew, another selection too
            self.camera = None;
            self.chosen = None;
            self.layer = Some((key, layer));
        }
        let layer = &self.layer.as_ref().expect("made above").1;
        if layer.features.is_empty() && layer.broken.is_empty() && layer.nulls + layer.empty == 0 {
            return message(tr("gis.none"), cx);
        }

        let srids: Vec<String> = layer
            .srids
            .iter()
            .map(|srid| srid.map_or_else(|| tr("gis.unknown"), |s| s.to_string()))
            .collect();
        let mut status = vec![format!("{}: {}", tr("gis.shown"), layer.features.len())];
        status.push(format!("SRID: {}", srids.join(", ")));
        for (key, count) in [
            ("gis.nulls", layer.nulls),
            ("gis.empty", layer.empty),
            ("gis.left_out", layer.left_out),
        ] {
            if count > 0 {
                status.push(format!("{}: {count}", tr(key)));
            }
        }
        if more {
            status.push(tr("results.chart.partial"));
        }
        let warning = (layer.srids.len() > 1).then(|| tr("gis.mixed"));
        let broken = layer.broken.first().map(|(row, reason)| {
            format!(
                "{}: {} ({} {row}: {reason})",
                tr("gis.broken"),
                layer.broken.len(),
                tr("gis.row")
            )
        });

        let fit = Button::new("gis-fit")
            .ghost()
            .xsmall()
            .label(tr("gis.fit"))
            .selected(self.camera.is_none())
            .on_click(cx.listener(|this, _, _, cx| {
                this.camera = None;
                cx.notify();
            }));
        let zoom = |id: &'static str, label: &'static str, factor: f64| {
            Button::new(id)
                .ghost()
                .xsmall()
                .label(label)
                .on_click(cx.listener(move |this, _, _, cx| this.zoom(factor, cx)))
        };
        let zoom_in = zoom("gis-in", "+", 1.5);
        let zoom_out = zoom("gis-out", "−", 1. / 1.5);
        let all = Button::new("gis-all")
            .ghost()
            .xsmall()
            .label(format!("{} GeoJSON", tr("gis.copy")))
            .on_click(cx.listener(move |this, _, _, cx| {
                if let Some(layer) = this.layer() {
                    let names = this.view.read(cx).grid().map(|grid| {
                        let grid = grid.read(cx).state.read(cx);
                        grid.delegate().grid.columns.names.clone()
                    });
                    let text = layer.geo_json(&names.unwrap_or_default());
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                }
            }));
        let pointer = self
            .pointer
            .map(|p| format!("x {:.6}  y {:.6}", p[0], p[1]))
            .unwrap_or_default();
        let details = self.details(&names, cx);
        let muted = cx.theme().muted_foreground;

        v_flex()
            .size_full()
            .p_1()
            .gap_1()
            .child(
                h_flex()
                    .flex_wrap()
                    .child(fit)
                    .child(zoom_in)
                    .child(zoom_out)
                    .child(all),
            )
            .child(div().child(status.join(" · ")))
            .children(warning.map(|text| div().text_color(cx.theme().danger).child(text)))
            .children(broken.map(|text| div().text_color(cx.theme().danger).child(text)))
            .child(
                div()
                    .id("gis-plane")
                    .flex_1()
                    .min_h(px(120.))
                    .overflow_hidden()
                    .border_1()
                    .border_color(cx.theme().border)
                    .child(self.drawing(cx))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, event: &MouseDownEvent, _, _| {
                            this.drag = Some((this.within(event.position), false));
                        }),
                    )
                    .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                        let at = this.within(event.position);
                        let mut camera = this.camera();
                        this.pointer = Some(camera.plane(at, this.size()));
                        if event.pressed_button != Some(MouseButton::Left) {
                            this.drag = None;
                        }
                        if let Some((from, moved)) = this.drag {
                            let (x, y) = (at.0 - from.0, at.1 - from.1);
                            // a click which trembles is not a drag
                            if moved || x.hypot(y) > 3. {
                                camera.center[0] -= f64::from(x) / camera.scale;
                                camera.center[1] += f64::from(y) / camera.scale;
                                this.camera = Some(camera);
                                this.drag = Some((at, true));
                            }
                        }
                        cx.notify();
                    }))
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            if let Some((at, false)) = this.drag.take() {
                                this.choose_at(at, cx);
                            }
                        }),
                    )
                    .on_scroll(cx.listener(|this, event: &ScrollEvent, _, cx| {
                        let y = match event.delta {
                            ScrollDelta::Pixels(p) => f32::from(p.y),
                            ScrollDelta::Lines(p) => p.y,
                        };
                        if y != 0. {
                            this.zoom(if y > 0. { 1.2 } else { 1. / 1.2 }, cx);
                        }
                        cx.stop_propagation();
                    })),
            )
            .child(div().text_color(muted).child(pointer))
            .children(details)
            .into_any_element()
    }
}
