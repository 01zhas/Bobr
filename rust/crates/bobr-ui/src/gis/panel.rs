//! The Spatial panel: the geometries of the selected or the loaded rows on one plane, drawn
//! from their own coordinates, or projected over a map which the user turned on. Another
//! system of coordinates is asked from the database.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use base64::Engine as _;
use bobr_data::Value;
use gpui_kit::component::{
    ActiveTheme as _, Selectable as _, Sizable as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Input, InputState},
    v_flex,
};
use gpui_kit::prelude::*;
use gpui_kit::{
    App, Bounds, ClipboardItem, Context, Entity, EntityId, Hsla, Image, ImageFormat, MouseButton,
    MouseDownEvent, MouseMoveEvent, PathBuilder, Pixels, ScrollDelta, ScrollEvent, SharedString,
    Window, canvas, div, img, point, px,
};
use serde_json::json;

use super::shape::{self, Geometry, Primitive};
use super::tiles::{self, Fetch, Tile};
use crate::grid::Grid;
use crate::i18n::tr;
use crate::results::ResultsView;
use crate::results::panels::{Area, chart::rows_of, message};

/// More geometries than this are not drawn.
pub const MAX_FEATURES: usize = 5000;
/// Half the side of the square of a point, and how near a click must be, in pixels.
const POINT: f32 = 4.;
const NEAR: f32 = 6.;
/// Characters of the geometry shown under the drawing.
const SHOWN: usize = 400;
/// Geometries which get a label, and which are sent to be transformed.
const MAX_LABELS: usize = 200;
const MAX_TRANSFORMED: usize = 1000;
/// Tiles read at one time, and kept.
const LOADING: usize = 6;
const KEPT_TILES: usize = 256;
const SIDE: &str = "spatial";
/// The systems which are projected to the map without the database.
const DEGREES: i32 = 4326;
const MERCATOR: i32 = 3857;

/// What the user chose, kept between starts.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Choice {
    /// The address of the tiles of the map; no map and no network without it.
    pub tiles: Option<String>,
    /// The SRID of values which do not say theirs.
    pub srid: Option<i32>,
    /// x is latitude and y longitude.
    pub flip: bool,
    /// The column whose values stand beside the geometries.
    pub labels: Option<String>,
}

impl Choice {
    /// A point as it is drawn: projected to the map when there is one. `None` when the map
    /// cannot take coordinates of that system.
    pub fn place(&self, srid: Option<i32>, p: [f64; 2]) -> Option<[f64; 2]> {
        let p = if self.flip { [p[1], p[0]] } else { p };
        if self.tiles.is_none() {
            return Some(p);
        }
        match srid.or(self.srid)? {
            DEGREES => Some(tiles::mercator(p)),
            MERCATOR | 900_913 => Some(p),
            _ => None,
        }
    }
}

/// One cell which is a geometry.
pub struct Feature {
    /// Its row as the grid numbers it, from 1, and its column.
    pub row: usize,
    pub column: usize,
    pub geometry: Geometry,
    /// The value as it came.
    pub text: String,
    /// What is drawn; empty when the map cannot place it.
    drawn: Vec<Primitive>,
    label: Option<String>,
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
    /// Geometries of a system which the map cannot take.
    pub unplaced: usize,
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

fn project(primitives: &[Primitive], srid: Option<i32>, choice: &Choice) -> Vec<Primitive> {
    let at = |p: &[f64; 2]| choice.place(srid, *p);
    let line = |line: &Vec<[f64; 2]>| line.iter().map(at).collect::<Option<Vec<_>>>();
    let placed = primitives.iter().map(|primitive| match primitive {
        Primitive::Point(p) => at(p).map(Primitive::Point),
        Primitive::Line(l) => line(l).map(Primitive::Line),
        Primitive::Area(rings) => rings
            .iter()
            .map(line)
            .collect::<Option<_>>()
            .map(Primitive::Area),
    });
    placed.collect::<Option<_>>().unwrap_or_default()
}

/// The geometries of the columns. `transformed` holds what the database answered in place of
/// the values, by the number of the geometry.
fn collect(
    grid: &Grid,
    columns: &[usize],
    choice: &Choice,
    transformed: &HashMap<usize, Geometry>,
) -> Layer {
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
                    let new = transformed.get(&layer.features.len());
                    let geometry = new.cloned().unwrap_or(geometry);
                    if !layer.srids.contains(&geometry.srid) {
                        layer.srids.push(geometry.srid);
                    }
                    let drawn = project(&geometry.primitives(), geometry.srid, choice);
                    if drawn.is_empty() {
                        layer.unplaced += 1;
                    }
                    let label = choice.labels.as_ref().and_then(|name| {
                        let at = grid.columns.names.iter().position(|n| n == name)?;
                        grid.readable(at, row[at].clone()).text()
                    });
                    layer.features.push(Feature {
                        row: number,
                        column,
                        drawn,
                        geometry,
                        text,
                        label,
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

    /// Of what is drawn.
    fn bounds(&self) -> Option<([f64; 2], [f64; 2])> {
        let corners: Vec<Primitive> = self
            .features
            .iter()
            .filter_map(|f| shape::bounds(&f.drawn))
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

/// The query which asks the database for the geometries in another system, numbered as they
/// are drawn. Their text is written by [`Geometry::ewkt`], so it holds no quote. `None` when no
/// geometry says or is given its system.
pub fn transform_query(features: &[Feature], source: Option<i32>, target: i32) -> Option<String> {
    let rows: Vec<String> = features
        .iter()
        .enumerate()
        .filter_map(|(at, f)| {
            let srid = f.geometry.srid.or(source)?;
            Some(format!("({at}, 'SRID={srid};{}')", f.geometry.wkt()))
        })
        .take(MAX_TRANSFORMED)
        .collect();
    (!rows.is_empty()).then(|| {
        format!(
            "SELECT t.n, ST_AsEWKT(ST_Transform(ST_GeomFromEWKT(t.v), {target}))\n\
             FROM (VALUES {}) AS t(n, v)",
            rows.join(",\n")
        )
    })
}

fn escaped(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn image_format(bytes: &[u8]) -> ImageFormat {
    match bytes.starts_with(&[0xff, 0xd8]) {
        true => ImageFormat::Jpeg,
        false => ImageFormat::Png,
    }
}

/// A tile which is being read, was read or was refused.
type Loaded = Option<Result<Arc<Image>, String>>;

#[derive(PartialEq)]
struct Key {
    grid: EntityId,
    revision: u64,
    selection: Option<(usize, usize, Vec<usize>)>,
    choice: Choice,
    transformed: Option<String>,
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
    fetch: Fetch,
    /// By address.
    cache: HashMap<String, Loaded>,
    srid: Entity<InputState>,
    target: Entity<InputState>,
    /// The query of the transformation and the result it was made from.
    asked: Option<(u64, String)>,
    /// What became of saving a picture.
    saved: Option<String>,
}

impl SpatialPanel {
    pub fn new(view: Entity<ResultsView>, window: &mut Window, cx: &mut App) -> Self {
        let field = |value: String, window: &mut Window, cx: &mut App| {
            cx.new(|cx| InputState::new(window, cx).default_value(value))
        };
        let srid = Area::get(cx).spatial.srid;
        let srid = srid.map_or_else(String::new, |s| s.to_string());
        let srid = field(srid, window, cx);
        let target = field(DEGREES.to_string(), window, cx);
        Self {
            fetch: Arc::new(tiles::download),
            cache: HashMap::new(),
            srid,
            target,
            asked: None,
            saved: None,
            view,
            layer: None,
            camera: None,
            bounds: Bounds::default(),
            chosen: None,
            drag: None,
            pointer: None,
        }
    }

    /// Another way to read tiles, for a test.
    pub fn set_fetch(&mut self, fetch: Fetch) {
        self.fetch = fetch;
        self.cache.clear();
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

    /// The tiles under the drawing; those which are missing are asked for.
    fn tiles(&mut self, template: &str, cx: &mut Context<Self>) -> Vec<(Tile, Loaded)> {
        let camera = self.camera();
        let visible = tiles::visible(camera.center, camera.scale, self.size());
        if self.cache.len() > KEPT_TILES {
            let shown: Vec<String> = visible.iter().map(|t| t.url(template)).collect();
            self.cache.retain(|url, _| shown.contains(url));
        }
        let mut loading = self.cache.values().filter(|t| t.is_none()).count();
        visible
            .into_iter()
            .map(|tile| {
                let url = tile.url(template);
                if !self.cache.contains_key(&url) && loading < LOADING {
                    loading += 1;
                    self.cache.insert(url.clone(), None);
                    let (fetch, address) = (self.fetch.clone(), url.clone());
                    let read = cx.background_spawn(async move { fetch(&address) });
                    let url = url.clone();
                    cx.spawn(async move |this, cx| {
                        let read = read
                            .await
                            .map(|bytes| Arc::new(Image::from_bytes(image_format(&bytes), bytes)));
                        _ = this.update(cx, |this, cx| {
                            this.cache.insert(url, Some(read));
                            cx.notify();
                        });
                    })
                    .detach();
                }
                (tile, self.cache.get(&url).cloned().flatten())
            })
            .collect()
    }

    /// The drawing as it is seen, the map under it.
    pub fn svg(&self) -> String {
        let (size, camera) = (self.size(), self.camera());
        let (w, h) = size;
        let mut svg = format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{w}\" height=\"{h}\" \
             viewBox=\"0 0 {w} {h}\"><rect width=\"{w}\" height=\"{h}\" fill=\"white\"/>"
        );
        let choice = self.layer.as_ref().map(|(key, _)| key.choice.clone());
        if let Some(template) = choice.and_then(|c| c.tiles) {
            for tile in tiles::visible(camera.center, camera.scale, size) {
                let url = tile.url(&template);
                if let Some(Some(Ok(image))) = self.cache.get(&url) {
                    let data = base64::engine::general_purpose::STANDARD.encode(&image.bytes);
                    let kind = match image.format {
                        ImageFormat::Jpeg => "jpeg",
                        _ => "png",
                    };
                    let Tile {
                        left, top, side, ..
                    } = tile;
                    svg += &format!(
                        "<image x=\"{left}\" y=\"{top}\" width=\"{side}\" height=\"{side}\" \
                         href=\"data:image/{kind};base64,{data}\"/>"
                    );
                }
            }
        }
        let path = |lines: &[Vec<[f64; 2]>]| {
            let mut d = String::new();
            for line in lines {
                for (i, &corner) in line.iter().enumerate() {
                    let (x, y) = camera.screen(corner, size);
                    d += &format!("{}{x:.1} {y:.1} ", if i == 0 { 'M' } else { 'L' });
                }
            }
            d
        };
        let features = self.layer().map_or(&[][..], |l| &l.features);
        for feature in features {
            for primitive in &feature.drawn {
                svg += &match primitive {
                    Primitive::Point(p) => {
                        let (x, y) = camera.screen(*p, size);
                        format!(
                            "<rect x=\"{:.1}\" y=\"{:.1}\" width=\"8\" height=\"8\" fill=\"#1d5fd0\"/>",
                            x - POINT,
                            y - POINT
                        )
                    }
                    Primitive::Line(line) => format!(
                        "<path d=\"{}\" fill=\"none\" stroke=\"#1d5fd0\" stroke-width=\"2\"/>",
                        path(std::slice::from_ref(line))
                    ),
                    Primitive::Area(rings) => format!(
                        "<path d=\"{}\" fill=\"#1d5fd0\" fill-opacity=\"0.25\" \
                         fill-rule=\"evenodd\" stroke=\"#1d5fd0\"/>",
                        path(rings)
                    ),
                };
            }
        }
        for (text, (x, y)) in self.labels() {
            svg += &format!(
                "<text x=\"{x:.1}\" y=\"{y:.1}\" font-family=\"sans-serif\" font-size=\"12\">{}</text>",
                escaped(&text)
            );
        }
        svg + "</svg>"
    }

    /// Writes [`Self::svg`] as it is, or drawn into the picture of the extension of `file`.
    pub fn save(&self, file: &Path) -> Result<(), String> {
        let svg = self.svg();
        match file.extension().and_then(|e| e.to_str()) {
            Some("svg") => std::fs::write(file, svg).map_err(|e| e.to_string()),
            _ => crate::erd::export::raster(&svg, file),
        }
    }

    fn save_as(&mut self, cx: &mut Context<Self>) {
        let start = std::env::var_os("HOME").map_or_else(PathBuf::new, PathBuf::from);
        let path = cx.prompt_for_new_path(&start, Some("geometry.png"));
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(path))) = path.await else {
                return;
            };
            _ = this.update(cx, |this, cx| {
                this.saved = Some(match this.save(&path) {
                    Ok(()) => format!("{}: {}", tr("gis.saved"), path.display()),
                    Err(error) => format!("{}: {error}", path.display()),
                });
                cx.notify();
            });
        })
        .detach();
    }

    /// The labels and their places in the drawing.
    fn labels(&self) -> Vec<(String, (f32, f32))> {
        let (size, camera) = (self.size(), self.camera());
        let features = self.layer().map_or(&[][..], |l| &l.features);
        features
            .iter()
            .filter_map(|f| {
                let (low, high) = shape::bounds(&f.drawn)?;
                let middle = [(low[0] + high[0]) / 2., (low[1] + high[1]) / 2.];
                let (x, y) = camera.screen(middle, size);
                let inside = x > 0. && y > 0. && x < size.0 && y < size.1;
                f.label
                    .clone()
                    .filter(|_| inside)
                    .map(|label| (label, (x + NEAR, y)))
            })
            .take(MAX_LABELS)
            .collect()
    }

    fn details(
        &self,
        names: &[String],
        record: Vec<(String, String)>,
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
        // the other values of the row
        lines.extend(
            record
                .into_iter()
                .map(|(name, value)| format!("{name}: {value}")),
        );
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
        let choice = Area::get(cx).spatial;
        let results = self.view.read(cx);
        let serial = results.serial();
        let types = results.types().to_vec();
        let Some(view) = results.grid().cloned() else {
            return message(tr("results.empty"), cx);
        };
        // the answer of the database, once it came
        let asked = self.asked.clone().filter(|(of, _)| *of == serial);
        let answer = asked.as_ref().and_then(|(_, sql)| {
            self.view
                .update(cx, |view, cx| view.side(SIDE, sql.clone(), cx))
        });
        let mut failed = None;
        let transformed: HashMap<usize, Geometry> = match &answer {
            Some(Ok(rows)) => rows
                .rows
                .iter()
                .filter_map(|row| match row.as_slice() {
                    [Value::Int(n), Value::Text(text)] => {
                        Some((usize::try_from(*n).ok()?, shape::parse(text).ok()?))
                    }
                    _ => None,
                })
                .collect(),
            Some(Err(error)) => {
                failed = Some(error.clone());
                HashMap::new()
            }
            None => HashMap::new(),
        };
        let delegate = view.read(cx).state.read(cx).delegate();
        let grid = &delegate.grid;
        let more = delegate.more;
        let names = grid.columns.names.clone();
        let key = Key {
            choice: choice.clone(),
            transformed: asked
                .filter(|_| !transformed.is_empty())
                .map(|(_, sql)| sql),
            grid: view.entity_id(),
            revision: delegate.revision,
            selection: grid
                .selection
                .as_ref()
                .map(|s| (s.anchor().row, s.cursor.row, grid.selected_columns())),
        };
        if self.layer.as_ref().is_none_or(|(of, _)| *of != key) {
            let columns = columns(grid, &types);
            let layer = collect(grid, &columns, &choice, &transformed);
            // another result is fitted anew, another selection or projection too
            let same = self.layer.as_ref().is_some_and(|(of, _)| {
                (of.grid, of.revision, &of.selection) == (key.grid, key.revision, &key.selection)
                    && of.choice.tiles.is_some() == key.choice.tiles.is_some()
                    && (of.choice.flip, of.choice.srid, &of.transformed)
                        == (key.choice.flip, key.choice.srid, &key.transformed)
            });
            if !same {
                self.camera = None;
                self.chosen = None;
            }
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
            ("gis.unplaced", layer.unplaced),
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
            .map(|p| match choice.tiles {
                Some(_) => {
                    let p = tiles::degrees(p);
                    format!("lon {:.6}  lat {:.6}", p[0], p[1])
                }
                None => format!("x {:.6}  y {:.6}", p[0], p[1]),
            })
            .unwrap_or_default();
        let record = self.chosen().map(|f| {
            let values = grid.record(f.row - 1).into_iter().enumerate();
            values
                .filter(|(_, (name, _))| names.get(f.column).is_none_or(|n| n != name))
                .map(|(_, (name, value))| {
                    let value = value.unwrap_or_else(|| "NULL".to_owned());
                    (name.to_owned(), value)
                })
                .collect()
        });
        let details = self.details(&names, record.unwrap_or_default(), cx);

        let choose = |cx: &mut App, change: &dyn Fn(&mut Choice)| {
            change(&mut cx.default_global::<Area>().spatial);
        };
        let map = |id: SharedString, label: SharedString, template: Option<String>| {
            Button::new(id)
                .ghost()
                .xsmall()
                .label(label)
                .selected(choice.tiles == template)
                .on_click(cx.listener(move |_, _, _, cx| {
                    let template = template.clone();
                    choose(cx, &|c| c.tiles = template.clone());
                    cx.notify();
                }))
        };
        let maps = std::iter::once(map("gis-map-none".into(), tr("gis.no_map").into(), None))
            .chain(tiles::SOURCES.iter().map(|(name, url, _)| {
                map((*name).into(), (*name).into(), Some((*url).to_owned()))
            }));
        let maps: Vec<_> = maps.collect();
        let custom = Button::new("gis-map-custom")
            .ghost()
            .xsmall()
            .label(tr("gis.custom_map"))
            .on_click(cx.listener(|_, _, _, cx| {
                // the address of the own server is read from the clipboard
                let text = cx.read_from_clipboard().and_then(|item| item.text());
                if let Some(url) = text.filter(|t| t.starts_with("http") && t.contains("{z}")) {
                    cx.default_global::<Area>().spatial.tiles = Some(url.trim().to_owned());
                    cx.notify();
                }
            }));
        let flip = Button::new("gis-flip")
            .ghost()
            .xsmall()
            .label(tr("gis.flip"))
            .selected(choice.flip)
            .on_click(cx.listener(|_, _, _, cx| {
                let choice = &mut cx.default_global::<Area>().spatial;
                choice.flip = !choice.flip;
                cx.notify();
            }));
        let apply = Button::new("gis-srid")
            .ghost()
            .xsmall()
            .label(tr("gis.source_srid"))
            .on_click(cx.listener(|this, _, _, cx| {
                let srid = this.srid.read(cx).value().trim().parse().ok();
                cx.default_global::<Area>().spatial.srid = srid.filter(|s| *s != 0);
                cx.notify();
            }));
        let transform = Button::new("gis-transform")
            .ghost()
            .xsmall()
            .label(tr("gis.transform"))
            .on_click(cx.listener(move |this, _, _, cx| {
                let target = this.target.read(cx).value().trim().parse().ok();
                let source = Area::get(cx).spatial.srid;
                // from the values as they came, not from the last answer
                let Some(grid) = this.view.read(cx).grid().cloned() else {
                    return;
                };
                let grid = &grid.read(cx).state.read(cx).delegate().grid;
                let types = this.view.read(cx).types().to_vec();
                let columns = columns(grid, &types);
                let layer = collect(grid, &columns, &Choice::default(), &HashMap::new());
                let sql = target.and_then(|t| transform_query(&layer.features, source, t));
                if let Some(sql) = sql {
                    this.view.update(cx, |view, _| view.forget_side(SIDE));
                    this.asked = Some((serial, sql));
                    cx.notify();
                }
            }));
        let labels = names.iter().enumerate().map(|(at, name)| {
            let on = choice.labels.as_ref() == Some(name);
            let name = name.clone();
            Button::new(("gis-label", at))
                .ghost()
                .xsmall()
                .label(name.clone())
                .selected(on)
                .on_click(cx.listener(move |_, _, _, cx| {
                    cx.default_global::<Area>().spatial.labels = (!on).then(|| name.clone());
                    cx.notify();
                }))
        });
        let labels: Vec<_> = labels.collect();
        let save = Button::new("gis-save")
            .ghost()
            .xsmall()
            .label(tr("gis.save"))
            .on_click(cx.listener(|this, _, _, cx| this.save_as(cx)));
        let tiles = choice
            .tiles
            .clone()
            .map(|template| self.tiles(&template, cx));
        let credit = choice.tiles.as_ref().map(|template| {
            let known = tiles::SOURCES.iter().find(|(_, url, _)| url == template);
            known.map_or_else(|| template.clone(), |(.., credit)| (*credit).to_owned())
        });
        let refused = tiles.iter().flatten().find_map(|(_, t)| match t {
            Some(Err(error)) => Some(format!("{}: {error}", tr("gis.no_tiles"))),
            _ => None,
        });
        let labelled = self.labels();
        let muted = cx.theme().muted_foreground;
        let caption = |key| div().text_color(muted).child(tr(key));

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
                    .child(flip)
                    .child(all)
                    .child(save),
            )
            .child(
                h_flex()
                    .flex_wrap()
                    .child(caption("gis.map"))
                    .children(maps)
                    .child(custom),
            )
            .child(
                h_flex()
                    .flex_wrap()
                    .gap_1()
                    .child(apply)
                    .child(div().w(px(70.)).child(Input::new(&self.srid).xsmall()))
                    .child(transform)
                    .child(div().w(px(70.)).child(Input::new(&self.target).xsmall())),
            )
            .child(
                h_flex()
                    .flex_wrap()
                    .child(caption("gis.labels"))
                    .children(labels),
            )
            .child(div().child(status.join(" · ")))
            .children(
                [warning, broken, failed, refused, self.saved.clone()]
                    .into_iter()
                    .flatten()
                    .map(|text| div().text_color(cx.theme().danger).child(text)),
            )
            .child(
                div()
                    .id("gis-plane")
                    .flex_1()
                    .min_h(px(120.))
                    .relative()
                    .overflow_hidden()
                    .border_1()
                    .border_color(cx.theme().border)
                    .children(tiles.into_iter().flatten().filter_map(|(tile, loaded)| {
                        let image = loaded?.ok()?;
                        Some(
                            img(image)
                                .absolute()
                                .left(px(tile.left))
                                .top(px(tile.top))
                                .w(px(tile.side + 1.))
                                .h(px(tile.side + 1.)),
                        )
                    }))
                    .child(div().absolute().size_full().child(self.drawing(cx)))
                    .children(labelled.into_iter().map(|(text, (x, y))| {
                        div()
                            .absolute()
                            .left(px(x))
                            .top(px(y - 8.))
                            .text_xs()
                            .child(text)
                    }))
                    .children(credit.map(|credit| {
                        div()
                            .absolute()
                            .bottom_0()
                            .right_0()
                            .px_1()
                            .bg(cx.theme().background)
                            .text_xs()
                            .child(credit)
                    }))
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
