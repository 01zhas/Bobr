//! Geometry as a database hands it over: WKB and EWKB, as bytes or hex, and WKT with the
//! SRID of EWKT. Coordinates are kept as they are, nothing is projected to another system.

use serde_json::{Value as Json, json};

/// An x, a y and then z, m or both.
pub type Coord = Vec<f64>;

/// Segments of a drawn arc.
const ARC_STEPS: usize = 32;
/// Deeper nesting than this is not a real geometry.
const MAX_DEPTH: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Point,
    LineString,
    Polygon,
    MultiPoint,
    MultiLineString,
    MultiPolygon,
    GeometryCollection,
    CircularString,
    CompoundCurve,
    CurvePolygon,
    MultiCurve,
    MultiSurface,
    PolyhedralSurface,
    Tin,
    Triangle,
}

/// Every kind with its number in WKB and its word in WKT.
const KINDS: [(Kind, u32, &str); 15] = [
    (Kind::Point, 1, "POINT"),
    (Kind::LineString, 2, "LINESTRING"),
    (Kind::Polygon, 3, "POLYGON"),
    (Kind::MultiPoint, 4, "MULTIPOINT"),
    (Kind::MultiLineString, 5, "MULTILINESTRING"),
    (Kind::MultiPolygon, 6, "MULTIPOLYGON"),
    (Kind::GeometryCollection, 7, "GEOMETRYCOLLECTION"),
    (Kind::CircularString, 8, "CIRCULARSTRING"),
    (Kind::CompoundCurve, 9, "COMPOUNDCURVE"),
    (Kind::CurvePolygon, 10, "CURVEPOLYGON"),
    (Kind::MultiCurve, 11, "MULTICURVE"),
    (Kind::MultiSurface, 12, "MULTISURFACE"),
    (Kind::PolyhedralSurface, 15, "POLYHEDRALSURFACE"),
    (Kind::Tin, 16, "TIN"),
    (Kind::Triangle, 17, "TRIANGLE"),
];

impl Kind {
    pub fn word(self) -> &'static str {
        let found = KINDS.iter().find(|(kind, ..)| *kind == self);
        found.map_or("", |(_, _, word)| word)
    }

    /// The kind of a part which WKT writes without its word.
    fn part(self) -> Option<Kind> {
        match self {
            Kind::MultiPoint => Some(Kind::Point),
            Kind::MultiLineString | Kind::CompoundCurve | Kind::CurvePolygon | Kind::MultiCurve => {
                Some(Kind::LineString)
            }
            Kind::MultiPolygon | Kind::MultiSurface | Kind::PolyhedralSurface => {
                Some(Kind::Polygon)
            }
            Kind::Tin => Some(Kind::Triangle),
            _ => None,
        }
    }

    fn body(self) -> Shape {
        match self {
            Kind::Point | Kind::LineString | Kind::CircularString => Shape::Coords,
            Kind::Polygon | Kind::Triangle => Shape::Rings,
            _ => Shape::Parts,
        }
    }
}

/// What a geometry of a kind is made of.
enum Shape {
    Coords,
    Rings,
    Parts,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Body {
    /// A point, none when it is empty, or the corners of a line or of arcs.
    Coords(Vec<Coord>),
    Rings(Vec<Vec<Coord>>),
    Parts(Vec<Geometry>),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Geometry {
    pub kind: Kind,
    /// Known only when the value says it.
    pub srid: Option<i32>,
    pub z: bool,
    pub m: bool,
    pub body: Body,
}

/// What is drawn of a geometry, in its own coordinates.
#[derive(Debug, Clone, PartialEq)]
pub enum Primitive {
    Point([f64; 2]),
    Line(Vec<[f64; 2]>),
    /// The outline and then the holes.
    Area(Vec<Vec<[f64; 2]>>),
}

/// A geometry from hex of WKB or EWKB, or from WKT or EWKT.
pub fn parse(text: &str) -> Result<Geometry, String> {
    let text = text.trim();
    if text.starts_with("00") || text.starts_with("01") {
        let digit = |b: u8| (b as char).to_digit(16);
        let bytes: Option<Vec<u8>> = (text.as_bytes().chunks(2))
            .map(|pair| match pair {
                [a, b] => Some((digit(*a)? * 16 + digit(*b)?) as u8),
                _ => None,
            })
            .collect();
        return from_wkb(&bytes.ok_or("Not hexadecimal")?);
    }
    from_wkt(text)
}

pub fn from_wkb(bytes: &[u8]) -> Result<Geometry, String> {
    let mut reader = Wkb { bytes };
    let geometry = reader.geometry(0)?;
    match reader.bytes.is_empty() {
        true => Ok(geometry),
        false => Err("Bytes after the geometry".to_owned()),
    }
}

struct Wkb<'a> {
    bytes: &'a [u8],
}

impl Wkb<'_> {
    fn take<const N: usize>(&mut self) -> Result<[u8; N], String> {
        let (head, rest) = self
            .bytes
            .split_first_chunk::<N>()
            .ok_or("The geometry is cut off")?;
        self.bytes = rest;
        Ok(*head)
    }

    fn u32(&mut self, little: bool) -> Result<u32, String> {
        let bytes = self.take()?;
        Ok(match little {
            true => u32::from_le_bytes(bytes),
            false => u32::from_be_bytes(bytes),
        })
    }

    /// A number of things, each of which takes at least `size` bytes of what is left.
    fn count(&mut self, little: bool, size: usize) -> Result<usize, String> {
        let count = self.u32(little)? as usize;
        match count.checked_mul(size) {
            Some(needed) if needed <= self.bytes.len() => Ok(count),
            _ => Err("The geometry is cut off".to_owned()),
        }
    }

    fn coord(&mut self, little: bool, size: usize) -> Result<Coord, String> {
        (0..size)
            .map(|_| {
                let bytes = self.take()?;
                Ok(match little {
                    true => f64::from_le_bytes(bytes),
                    false => f64::from_be_bytes(bytes),
                })
            })
            .collect()
    }

    fn line(&mut self, little: bool, size: usize) -> Result<Vec<Coord>, String> {
        let count = self.count(little, size * 8)?;
        (0..count).map(|_| self.coord(little, size)).collect()
    }

    fn geometry(&mut self, depth: usize) -> Result<Geometry, String> {
        if depth > MAX_DEPTH {
            return Err("Too deeply nested".to_owned());
        }
        let little = match self.take::<1>()?[0] {
            0 => false,
            1 => true,
            _ => return Err("Unknown byte order".to_owned()),
        };
        let tag = self.u32(little)?;
        // EWKB flags the dimensions in the high bits, ISO WKB adds thousands
        let number = (tag & 0x0fff_ffff) % 1000;
        let thousands = (tag & 0x0fff_ffff) / 1000;
        let z = tag & 0x8000_0000 != 0 || matches!(thousands, 1 | 3);
        let m = tag & 0x4000_0000 != 0 || matches!(thousands, 2 | 3);
        let srid = match tag & 0x2000_0000 {
            0 => None,
            _ => Some(self.u32(little)? as i32).filter(|srid| *srid != 0),
        };
        let kind = KINDS
            .iter()
            .find(|(_, n, _)| *n == number)
            .map(|(kind, ..)| *kind)
            .ok_or_else(|| format!("Unknown geometry type {number}"))?;
        let size = 2 + usize::from(z) + usize::from(m);
        let body = match kind.body() {
            Shape::Coords if kind == Kind::Point => {
                let coord = self.coord(little, size)?;
                // an empty point is written as not a number
                let empty = coord.iter().all(|n| n.is_nan());
                Body::Coords(if empty { Vec::new() } else { vec![coord] })
            }
            Shape::Coords => Body::Coords(self.line(little, size)?),
            Shape::Rings => {
                let count = self.count(little, 4)?;
                let rings = (0..count).map(|_| self.line(little, size));
                Body::Rings(rings.collect::<Result<_, _>>()?)
            }
            Shape::Parts => {
                let count = self.count(little, 5)?;
                let parts = (0..count).map(|_| self.geometry(depth + 1));
                Body::Parts(parts.collect::<Result<_, _>>()?)
            }
        };
        Ok(Geometry {
            kind,
            srid,
            z,
            m,
            body,
        })
    }
}

pub fn from_wkt(text: &str) -> Result<Geometry, String> {
    let (srid, text) = match text.split_once(';') {
        Some((head, rest)) => {
            let head = head.trim().to_ascii_uppercase();
            let srid = head.strip_prefix("SRID=").ok_or("Not a geometry")?;
            let srid: i32 = srid.trim().parse().map_err(|_| "Not an SRID")?;
            (Some(srid).filter(|srid| *srid != 0), rest)
        }
        None => (None, text),
    };
    let mut reader = Wkt { rest: text };
    let mut geometry = reader.geometry(None, 0)?;
    if !reader.rest.trim().is_empty() {
        return Err("Text after the geometry".to_owned());
    }
    geometry.srid = srid;
    Ok(geometry)
}

struct Wkt<'a> {
    rest: &'a str,
}

impl<'a> Wkt<'a> {
    fn word(&mut self) -> &'a str {
        let rest = self.rest.trim_start();
        let end = rest.find(|c: char| !c.is_ascii_alphabetic());
        let (word, rest) = rest.split_at(end.unwrap_or(rest.len()));
        self.rest = rest;
        word
    }

    fn eat(&mut self, symbol: char) -> bool {
        let rest = self.rest.trim_start();
        match rest.strip_prefix(symbol) {
            Some(rest) => {
                self.rest = rest;
                true
            }
            None => false,
        }
    }

    fn need(&mut self, symbol: char) -> Result<(), String> {
        match self.eat(symbol) {
            true => Ok(()),
            false => Err(format!("Expected {symbol}")),
        }
    }

    /// `EMPTY`, or `(item, item)`.
    fn list<T>(
        &mut self,
        mut item: impl FnMut(&mut Self) -> Result<T, String>,
    ) -> Result<Vec<T>, String> {
        let before = self.rest;
        if self.word().eq_ignore_ascii_case("EMPTY") {
            return Ok(Vec::new());
        }
        self.rest = before;
        self.need('(')?;
        let mut items = vec![item(self)?];
        while self.eat(',') {
            items.push(item(self)?);
        }
        self.need(')')?;
        Ok(items)
    }

    fn coord(&mut self) -> Result<Coord, String> {
        let mut coord = Vec::new();
        loop {
            let rest = self.rest.trim_start();
            let end = rest.find(|c: char| c.is_whitespace() || c == ',' || c == ')');
            let (number, rest) = rest.split_at(end.unwrap_or(rest.len()));
            if number.is_empty() {
                break;
            }
            coord.push(number.parse::<f64>().map_err(|_| "Not a number")?);
            self.rest = rest;
        }
        match coord.len() {
            2..=4 => Ok(coord),
            _ => Err("A point has two to four numbers".to_owned()),
        }
    }

    /// A geometry which starts with its word, or without one a part of the kind `plain`.
    fn geometry(&mut self, plain: Option<Kind>, depth: usize) -> Result<Geometry, String> {
        if depth > MAX_DEPTH {
            return Err("Too deeply nested".to_owned());
        }
        let before = self.rest;
        let word = self.word().to_ascii_uppercase();
        let (kind, mut z, mut m) = match (word.as_str(), plain) {
            ("" | "EMPTY", Some(kind)) => {
                self.rest = before;
                (kind, false, false)
            }
            _ => {
                let (kind, mut tail) = KINDS
                    .iter()
                    .filter_map(|(kind, _, name)| Some((*kind, word.strip_prefix(name)?)))
                    .next()
                    .ok_or("Not a geometry")?;
                // `POINTZ` or `POINT Z`
                if tail.is_empty() {
                    let before = self.rest;
                    match self.word().to_ascii_uppercase().as_str() {
                        "Z" => tail = "Z",
                        "M" => tail = "M",
                        "ZM" => tail = "ZM",
                        _ => self.rest = before,
                    }
                }
                if !matches!(tail, "" | "Z" | "M" | "ZM") {
                    return Err("Not a geometry".to_owned());
                }
                (kind, tail.contains('Z'), tail.contains('M'))
            }
        };
        let body = match kind.body() {
            Shape::Coords if kind == Kind::Point && plain == Some(kind) => {
                // a part of a multipoint may go without its brackets
                let before = self.rest;
                let first = self.word();
                self.rest = before;
                match first.is_empty() && !self.rest.trim_start().starts_with('(') {
                    true => Body::Coords(vec![self.coord()?]),
                    false => Body::Coords(self.list(Wkt::coord)?),
                }
            }
            Shape::Coords => Body::Coords(self.list(Wkt::coord)?),
            Shape::Rings => Body::Rings(self.list(|r| r.list(Wkt::coord))?),
            Shape::Parts => Body::Parts(self.list(|r| r.geometry(kind.part(), depth + 1))?),
        };
        // PostGIS writes a third number without `Z`
        let size = first_coord(&body).map_or(2, Vec::len);
        if !z && !m {
            (z, m) = (size > 2, size > 3);
        }
        Ok(Geometry {
            kind,
            srid: None,
            z,
            m,
            body,
        })
    }
}

fn first_coord(body: &Body) -> Option<&Coord> {
    match body {
        Body::Coords(coords) => coords.first(),
        Body::Rings(rings) => rings.iter().find_map(|ring| ring.first()),
        Body::Parts(parts) => parts.iter().find_map(|part| first_coord(&part.body)),
    }
}

/// The points of the arcs through each three corners, the ends shared.
fn arcs(corners: &[[f64; 2]]) -> Vec<[f64; 2]> {
    let mut line: Vec<[f64; 2]> = corners.first().copied().into_iter().collect();
    for arc in corners.windows(3).step_by(2) {
        let [a, b, c] = [arc[0], arc[1], arc[2]];
        let (bx, by, cx, cy) = (b[0] - a[0], b[1] - a[1], c[0] - a[0], c[1] - a[1]);
        let turn = 2. * (bx * cy - by * cx);
        // a full circle: the middle is opposite the start
        let center = if a == c {
            [(a[0] + b[0]) / 2., (a[1] + b[1]) / 2.]
        } else if turn.abs() < f64::EPSILON * (bx * bx + by * by + cx * cx + cy * cy) {
            line.extend([b, c]);
            continue;
        } else {
            let (b2, c2) = (bx * bx + by * by, cx * cx + cy * cy);
            [
                a[0] + (cy * b2 - by * c2) / turn,
                a[1] + (bx * c2 - cx * b2) / turn,
            ]
        };
        let angle = |p: [f64; 2]| (p[1] - center[1]).atan2(p[0] - center[0]);
        let radius = (a[0] - center[0]).hypot(a[1] - center[1]);
        let start = angle(a);
        let full = std::f64::consts::TAU;
        let mut sweep = (angle(c) - start).rem_euclid(full);
        if a == c {
            sweep = full;
        } else if turn < 0. {
            sweep -= full;
        }
        line.extend((1..ARC_STEPS).map(|step| {
            let at = start + sweep * step as f64 / ARC_STEPS as f64;
            [center[0] + radius * at.cos(), center[1] + radius * at.sin()]
        }));
        line.push(c);
    }
    line
}

impl Geometry {
    fn flat(coords: &[Coord]) -> Vec<[f64; 2]> {
        coords.iter().map(|c| [c[0], c[1]]).collect()
    }

    /// The line of a curve: its corners, its arcs or its segments one after another.
    fn path(&self) -> Vec<[f64; 2]> {
        match &self.body {
            Body::Coords(coords) if self.kind == Kind::CircularString => arcs(&Self::flat(coords)),
            Body::Coords(coords) => Self::flat(coords),
            Body::Parts(parts) => {
                let mut line: Vec<[f64; 2]> = Vec::new();
                for part in parts {
                    let next = part.path();
                    let shared = usize::from(line.last() == next.first() && !next.is_empty());
                    line.extend_from_slice(&next[shared.min(next.len())..]);
                }
                line
            }
            Body::Rings(_) => Vec::new(),
        }
    }

    pub fn primitives(&self) -> Vec<Primitive> {
        let mut out = Vec::new();
        self.push_primitives(&mut out);
        out
    }

    fn push_primitives(&self, out: &mut Vec<Primitive>) {
        match (self.kind, &self.body) {
            (Kind::Point, Body::Coords(coords)) => {
                out.extend(coords.iter().map(|c| Primitive::Point([c[0], c[1]])));
            }
            (Kind::LineString | Kind::CircularString | Kind::CompoundCurve, _) => {
                let line = self.path();
                if !line.is_empty() {
                    out.push(Primitive::Line(line));
                }
            }
            (_, Body::Rings(rings)) if !rings.is_empty() => {
                out.push(Primitive::Area(
                    rings.iter().map(|r| Self::flat(r)).collect(),
                ));
            }
            // the parts of a curved polygon are its rings
            (Kind::CurvePolygon, Body::Parts(rings)) if !rings.is_empty() => {
                out.push(Primitive::Area(rings.iter().map(Geometry::path).collect()));
            }
            (_, Body::Parts(parts)) => {
                for part in parts {
                    part.push_primitives(out);
                }
            }
            _ => {}
        }
    }

    pub fn is_empty(&self) -> bool {
        first_coord(&self.body).is_none()
    }

    /// The smallest and the largest x and y, `None` of an empty geometry.
    pub fn bounds(&self) -> Option<([f64; 2], [f64; 2])> {
        bounds(&self.primitives())
    }

    pub fn wkt(&self) -> String {
        let mut text = String::new();
        self.write_wkt(true, &mut text);
        text
    }

    /// WKT with the SRID in front, as PostGIS reads it.
    pub fn ewkt(&self) -> String {
        match self.srid {
            Some(srid) => format!("SRID={srid};{}", self.wkt()),
            None => self.wkt(),
        }
    }

    fn write_wkt(&self, named: bool, text: &mut String) {
        if named {
            text.push_str(self.kind.word());
            let dimensions = match (self.z, self.m) {
                (true, true) => " ZM",
                (true, false) => " Z",
                (false, true) => " M",
                _ => "",
            };
            text.push_str(dimensions);
            text.push(' ');
        }
        let coord = |c: &Coord, text: &mut String| {
            let numbers: Vec<_> = c.iter().map(f64::to_string).collect();
            text.push_str(&numbers.join(" "));
        };
        let line = |coords: &[Coord], text: &mut String| list(coords, text, coord);
        match &self.body {
            Body::Coords(coords) => line(coords, text),
            Body::Rings(rings) => list(rings, text, |ring, text| line(ring, text)),
            Body::Parts(parts) => list(parts, text, |part, text| {
                part.write_wkt(Some(part.kind) != self.kind.part(), text);
            }),
        }
    }

    /// GeoJSON, which has no curves: arcs become the lines which are drawn.
    pub fn geo_json(&self) -> Json {
        let position = |c: &Coord| json!(c[..2 + usize::from(self.z)]);
        let line = |coords: &[Coord]| coords.iter().map(position).collect::<Vec<_>>();
        let geometry =
            |kind: &str, coordinates: Json| json!({"type": kind, "coordinates": coordinates});
        match (self.kind, &self.body) {
            (Kind::Point, Body::Coords(coords)) => {
                geometry("Point", coords.first().map_or_else(|| json!([]), position))
            }
            (Kind::LineString, Body::Coords(coords)) => geometry("LineString", json!(line(coords))),
            (Kind::CircularString | Kind::CompoundCurve, _) => {
                geometry("LineString", json!(self.path()))
            }
            (_, Body::Rings(rings)) => geometry(
                "Polygon",
                json!(rings.iter().map(|r| line(r)).collect::<Vec<_>>()),
            ),
            (Kind::CurvePolygon, Body::Parts(rings)) => geometry(
                "Polygon",
                json!(rings.iter().map(Geometry::path).collect::<Vec<_>>()),
            ),
            (kind, Body::Parts(parts)) => {
                let parts: Vec<_> = parts.iter().map(Geometry::geo_json).collect();
                let multi = match kind {
                    Kind::MultiPoint => "MultiPoint",
                    Kind::MultiLineString => "MultiLineString",
                    Kind::MultiPolygon => "MultiPolygon",
                    _ => return json!({"type": "GeometryCollection", "geometries": parts}),
                };
                let coordinates: Vec<_> = parts.iter().map(|p| p["coordinates"].clone()).collect();
                geometry(multi, json!(coordinates))
            }
            _ => Json::Null,
        }
    }
}

fn list<T>(items: &[T], text: &mut String, mut item: impl FnMut(&T, &mut String)) {
    if items.is_empty() {
        return text.push_str("EMPTY");
    }
    text.push('(');
    for (at, one) in items.iter().enumerate() {
        if at > 0 {
            text.push_str(", ");
        }
        item(one, text);
    }
    text.push(')');
}

pub fn bounds(primitives: &[Primitive]) -> Option<([f64; 2], [f64; 2])> {
    let points = primitives.iter().flat_map(|primitive| match primitive {
        Primitive::Point(p) => std::slice::from_ref(p).iter(),
        Primitive::Line(line) => line.iter(),
        // the holes are inside the outline
        Primitive::Area(rings) => rings[0].iter(),
    });
    points
        .filter(|p| p[0].is_finite() && p[1].is_finite())
        .fold(None, |bounds, p| {
            let (low, high) = bounds.unwrap_or((*p, *p));
            Some((
                [low[0].min(p[0]), low[1].min(p[1])],
                [high[0].max(p[0]), high[1].max(p[1])],
            ))
        })
}

fn distance(p: [f64; 2], a: [f64; 2], b: [f64; 2]) -> f64 {
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    let long = dx * dx + dy * dy;
    let along = match long > 0. {
        true => (((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / long).clamp(0., 1.),
        false => 0.,
    };
    (p[0] - a[0] - along * dx).hypot(p[1] - a[1] - along * dy)
}

/// Whether a point is at most `near` from what is drawn, or inside an area and outside its
/// holes.
pub fn hits(primitive: &Primitive, p: [f64; 2], near: f64) -> bool {
    let close = |line: &[[f64; 2]]| line.windows(2).any(|s| distance(p, s[0], s[1]) <= near);
    match primitive {
        Primitive::Point(at) => (p[0] - at[0]).hypot(p[1] - at[1]) <= near,
        Primitive::Line(line) => close(line),
        Primitive::Area(rings) => {
            // a ray to the right crosses the outlines an odd number of times from inside
            let crossings = rings.iter().flat_map(|ring| ring.windows(2)).filter(|s| {
                let (a, b) = (s[0], s[1]);
                (a[1] > p[1]) != (b[1] > p[1])
                    && p[0] < a[0] + (p[1] - a[1]) / (b[1] - a[1]) * (b[0] - a[0])
            });
            crossings.count() % 2 == 1 || rings.iter().any(|ring| close(ring))
        }
    }
}
