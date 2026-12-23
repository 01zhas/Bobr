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

//! What an ER diagram shows, without a window: the tables and foreign keys of the catalog, where
//! the cards stand, what is kept between openings and the drawing as SVG.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use bobr_providers::pg::literal;
use layout::backends::svg::SVGWriter;
use layout::core::base::Orientation;
use layout::core::geometry::Point;
use layout::core::style::StyleAttr;
use layout::std_shapes::shapes::{Arrow, Element, ShapeKind};
use layout::topo::layout::VisualGraph;
use serde::{Deserialize, Serialize};

pub const HEADER: f32 = 26.;
pub const ROW: f32 = 20.;
const CHAR: f32 = 7.;
/// Room between cards which are placed without the layout library.
const GAP: f32 = 60.;

#[derive(Debug, Clone, PartialEq)]
pub struct Column {
    pub name: String,
    pub type_name: String,
    pub required: bool,
    /// Part of the primary key.
    pub key: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Table {
    pub name: String,
    pub columns: Vec<Column>,
    pub x: f32,
    pub y: f32,
    pub hidden: bool,
    /// It stood in the saved diagram and is not in the database any more.
    pub missing: bool,
}

impl Table {
    /// Width and height of its card.
    pub fn size(&self) -> (f32, f32) {
        let longest = self
            .columns
            .iter()
            .map(|c| c.name.chars().count() + c.type_name.chars().count() + 4)
            .chain([self.name.chars().count()])
            .max()
            .unwrap_or_default();
        let width = (longest as f32 * CHAR + 24.).clamp(170., 420.);
        (width, HEADER + ROW * self.columns.len().max(1) as f32 + 4.)
    }

    /// The middle of the row of a column, from the top of the card.
    fn row_of(&self, column: &str) -> f32 {
        let index = self.columns.iter().position(|c| c.name == column);
        index.map_or(HEADER / 2., |i| HEADER + ROW * (i as f32 + 0.5))
    }
}

/// A foreign key between two tables of the diagram.
#[derive(Debug, Clone, PartialEq)]
pub struct Relation {
    pub name: String,
    /// The table which refers, and its columns in the order of the key.
    pub from: String,
    pub from_columns: Vec<String>,
    pub to: String,
    pub to_columns: Vec<String>,
    /// The referring columns are unique, so at most one row refers to each row.
    pub one_to_one: bool,
    /// A referring column may be `NULL`.
    pub optional: bool,
}

impl Relation {
    /// The cardinality at the referring end and at the referred end.
    pub fn ends(&self) -> (&'static str, &'static str) {
        let from = if self.one_to_one { "1" } else { "N" };
        (from, if self.optional { "0..1" } else { "1" })
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Diagram {
    pub schema: String,
    pub tables: Vec<Table>,
    pub relations: Vec<Relation>,
}

/// One row for each column of a table and for each column of a foreign key of the schema, of the
/// named `tables` or of all of them. Every value is text.
pub fn query(schema: &str, tables: Option<&[String]>) -> String {
    let schema = literal(schema);
    let only = |column: &str| match tables {
        None => String::new(),
        Some(names) => {
            let names: Vec<String> = names.iter().map(|n| literal(n)).collect();
            format!(" AND {column} IN ({})", names.join(", "))
        }
    };
    let (of_table, of_key, of_target) = (only("c.relname"), only("s.relname"), only("t.relname"));
    format!(
        "SELECT q.tag, q.t, q.a, q.b, q.c, q.d, q.e, q.f, q.n::text FROM (\
         SELECT 'c'::text AS tag, c.relname::text AS t, a.attname::text AS a, \
         pg_catalog.format_type(a.atttypid, a.atttypmod) AS b, a.attnotnull::text AS c, \
         COALESCE(a.attnum = ANY (p.conkey), false)::text AS d, ''::text AS e, ''::text AS f, \
         a.attnum::int AS n \
         FROM pg_catalog.pg_class c \
         JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
         LEFT JOIN pg_catalog.pg_attribute a \
         ON a.attrelid = c.oid AND a.attnum > 0 AND NOT a.attisdropped \
         LEFT JOIN pg_catalog.pg_constraint p ON p.conrelid = c.oid AND p.contype = 'p' \
         WHERE n.nspname = {schema} AND c.relkind IN ('r', 'p', 'f') \
         AND NOT c.relispartition{of_table} \
         UNION ALL \
         SELECT 'f', s.relname::text, k.conname::text, sa.attname::text, t.relname::text, \
         ta.attname::text, \
         EXISTS (SELECT 1 FROM pg_catalog.pg_index i WHERE i.indrelid = k.conrelid \
         AND i.indisunique AND i.indpred IS NULL \
         AND i.indnkeyatts = pg_catalog.cardinality(k.conkey) \
         AND (pg_catalog.string_to_array(i.indkey::text, ' ')::int2[])[1:i.indnkeyatts] \
         @> k.conkey)::text, (NOT sa.attnotnull)::text, u.n::int \
         FROM pg_catalog.pg_constraint k \
         JOIN pg_catalog.pg_class s ON s.oid = k.conrelid \
         JOIN pg_catalog.pg_namespace sn ON sn.oid = s.relnamespace \
         JOIN pg_catalog.pg_class t ON t.oid = k.confrelid \
         JOIN pg_catalog.pg_namespace tn ON tn.oid = t.relnamespace \
         CROSS JOIN LATERAL unnest(k.conkey, k.confkey) \
         WITH ORDINALITY AS u(o, f, n) \
         JOIN pg_catalog.pg_attribute sa ON sa.attrelid = s.oid AND sa.attnum = u.o \
         JOIN pg_catalog.pg_attribute ta ON ta.attrelid = t.oid AND ta.attnum = u.f \
         WHERE k.contype = 'f' AND k.conparentid = 0 AND sn.nspname = {schema} \
         AND tn.nspname = {schema}{of_key}{of_target}) q \
         ORDER BY q.tag, q.t, CASE WHEN q.tag = 'f' THEN q.a END, q.n"
    )
}

/// The rows of [`query`].
pub fn read(schema: &str, rows: &[Vec<String>]) -> Diagram {
    let mut diagram = Diagram {
        schema: schema.to_owned(),
        ..Diagram::default()
    };
    let yes = |text: &str| text == "true" || text == "t";
    for row in rows {
        let [tag, table, a, b, c, d, e, f, _] = row.as_slice() else {
            continue;
        };
        if tag == "c" {
            if diagram.tables.last().is_none_or(|t| t.name != *table) {
                diagram.tables.push(Table {
                    name: table.clone(),
                    columns: Vec::new(),
                    x: 0.,
                    y: 0.,
                    hidden: false,
                    missing: false,
                });
            }
            // a table without columns has one row of empty texts
            if !a.is_empty()
                && let Some(last) = diagram.tables.last_mut()
            {
                last.columns.push(Column {
                    name: a.clone(),
                    type_name: b.clone(),
                    required: yes(c),
                    key: yes(d),
                });
            }
            continue;
        }
        let (name, column, target, target_column) = (a, b, c, d);
        match diagram.relations.last_mut() {
            Some(last) if last.from == *table && last.name == *name => {
                last.from_columns.push(column.clone());
                last.to_columns.push(target_column.clone());
                last.optional |= yes(f);
            }
            _ => diagram.relations.push(Relation {
                name: name.clone(),
                from: table.clone(),
                from_columns: vec![column.clone()],
                to: target.clone(),
                to_columns: vec![target_column.clone()],
                one_to_one: yes(e),
                optional: yes(f),
            }),
        }
    }
    diagram
}

/// What is kept of a diagram, by table name: a renamed table is a new one, and the old name is
/// shown as missing rather than given to another table.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Saved {
    pub positions: BTreeMap<String, (f32, f32)>,
    #[serde(default)]
    pub hidden: BTreeSet<String>,
}

/// Where the diagrams of a connection are kept.
pub fn file(data: &Path, connection: &str, database: Option<&str>, schema: &str) -> PathBuf {
    // names of the database may hold anything, file names may not
    let safe = |text: &str| -> String {
        text.chars()
            .map(|c| match c {
                'a'..='z' | 'A'..='Z' | '0'..='9' | '-' | '_' => c.to_string(),
                _ => format!("%{:x}.", u32::from(c)),
            })
            .collect()
    };
    let name = match database {
        Some(database) => format!("{}.{}.json", safe(database), safe(schema)),
        None => format!("{}.json", safe(schema)),
    };
    data.join("diagrams").join(safe(connection)).join(name)
}

impl Diagram {
    /// Puts the saved tables where they were. New ones get a place of the layout library when
    /// nothing was saved yet, and otherwise one at the right of the others: opening a saved
    /// diagram lays nothing out again. `asked` names the tables of a diagram of a selection.
    pub fn restore(&mut self, saved: &Saved, asked: Option<&[String]>) {
        if saved.positions.is_empty() {
            return self.arrange();
        }
        let mut new = Vec::new();
        for (index, table) in self.tables.iter_mut().enumerate() {
            match saved.positions.get(&table.name) {
                Some(&(x, y)) => (table.x, table.y) = (x, y),
                None => new.push(index),
            }
            table.hidden = saved.hidden.contains(&table.name);
        }
        for (name, &(x, y)) in &saved.positions {
            let here = self.tables.iter().any(|t| t.name == *name);
            if !here && asked.is_none_or(|names| names.contains(name)) {
                self.tables.push(Table {
                    name: name.clone(),
                    columns: Vec::new(),
                    x,
                    y,
                    hidden: saved.hidden.contains(name),
                    missing: true,
                });
            }
        }
        let right = (self.tables.iter().enumerate())
            .filter(|(index, _)| !new.contains(index))
            .map(|(_, t)| t.x + t.size().0)
            .fold(0., f32::max);
        let mut y = 0.;
        for index in new {
            let table = &mut self.tables[index];
            (table.x, table.y) = (right + GAP, y);
            y += table.size().1 + GAP / 2.;
        }
    }

    /// Lays all cards out anew, referring tables on the left of the referred ones.
    pub fn arrange(&mut self) {
        let mut graph = VisualGraph::new(Orientation::LeftToRight);
        let nodes: Vec<_> = self
            .tables
            .iter()
            .map(|table| {
                let (w, h) = table.size();
                let size = Point::new(f64::from(w) + 40., f64::from(h) + 20.);
                graph.add_node(Element::create(
                    ShapeKind::new_box(""),
                    StyleAttr::simple(),
                    Orientation::LeftToRight,
                    size,
                ))
            })
            .collect();
        let index = |name: &str| self.tables.iter().position(|t| t.name == name);
        for relation in &self.relations {
            // a self reference is drawn beside its card and has no say in the places
            if let (Some(from), Some(to)) = (index(&relation.from), index(&relation.to))
                && from != to
            {
                graph.add_edge(Arrow::simple(""), nodes[from], nodes[to]);
            }
        }
        if nodes.is_empty() {
            return;
        }
        graph.do_it(false, false, false, &mut SVGWriter::new());
        let places: Vec<(f32, f32)> = self
            .tables
            .iter()
            .zip(&nodes)
            .map(|(table, &node)| {
                let middle = graph.pos(node).center();
                let (w, h) = table.size();
                (middle.x as f32 - w / 2., middle.y as f32 - h / 2.)
            })
            .collect();
        let left = places.iter().map(|p| p.0).fold(f32::MAX, f32::min);
        let top = places.iter().map(|p| p.1).fold(f32::MAX, f32::min);
        for (table, (x, y)) in self.tables.iter_mut().zip(places) {
            (table.x, table.y) = (x - left + GAP / 2., y - top + GAP / 2.);
        }
    }

    /// What to keep, over what was kept before: a diagram of a selection does not forget the
    /// places of the other tables.
    pub fn keep(&self, mut before: Saved) -> Saved {
        for table in &self.tables {
            before
                .positions
                .insert(table.name.clone(), (table.x, table.y));
            if table.hidden {
                before.hidden.insert(table.name.clone());
            } else {
                before.hidden.remove(&table.name);
            }
        }
        before
    }

    /// The corners of the line of a relation, from the referring table; `None` when an end is
    /// not shown.
    pub fn route(&self, relation: &Relation) -> Option<Vec<(f32, f32)>> {
        let shown = |name: &str| self.tables.iter().find(|t| t.name == name && !t.hidden);
        let (from, to) = (shown(&relation.from)?, shown(&relation.to)?);
        let y = |table: &Table, columns: &[String]| {
            table.y + table.row_of(columns.first().map_or("", String::as_str))
        };
        let (y1, y2) = (y(from, &relation.from_columns), y(to, &relation.to_columns));
        let (w1, w2) = (from.size().0, to.size().0);
        let (x1, x2, bend) = if from.x + w1 + 20. <= to.x {
            (from.x + w1, to.x, (from.x + w1 + to.x) / 2.)
        } else if to.x + w2 + 20. <= from.x {
            (from.x, to.x + w2, (to.x + w2 + from.x) / 2.)
        } else {
            // cards above each other and self references go around the right side
            let right = (from.x + w1).max(to.x + w2);
            (from.x + w1, to.x + w2, right + 30.)
        };
        Some(vec![(x1, y1), (bend, y1), (bend, y2), (x2, y2)])
    }

    /// Width and height which hold every shown card and line.
    pub fn extent(&self) -> (f32, f32) {
        let cards = self.tables.iter().filter(|t| !t.hidden).map(|t| {
            let (w, h) = t.size();
            (t.x + w, t.y + h)
        });
        let lines = self
            .relations
            .iter()
            .filter_map(|r| self.route(r))
            .flatten();
        cards
            .chain(lines)
            .fold((0., 0.), |(w, h), (x, y)| (f32::max(w, x), f32::max(h, y)))
    }

    /// The shown cards and relations as a picture.
    pub fn svg(&self) -> String {
        let text = |value: &str| {
            value
                .replace('&', "&amp;")
                .replace('<', "&lt;")
                .replace('>', "&gt;")
        };
        let shown: Vec<&Table> = self.tables.iter().filter(|t| !t.hidden).collect();
        let left = shown.iter().map(|t| t.x).fold(0., f32::min) - 20.;
        let top = shown.iter().map(|t| t.y).fold(0., f32::min) - 20.;
        let (right, bottom) = self.extent();
        let (width, height) = (right - left + 40., bottom - top + 40.);
        let mut svg = format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{width}\" height=\"{height}\" \
             viewBox=\"{left} {top} {width} {height}\" font-family=\"sans-serif\" \
             font-size=\"12\">\n<rect x=\"{left}\" y=\"{top}\" width=\"{width}\" \
             height=\"{height}\" fill=\"white\"/>\n"
        );
        for relation in &self.relations {
            let Some(line) = self.route(relation) else {
                continue;
            };
            let points: Vec<String> = line.iter().map(|(x, y)| format!("{x},{y}")).collect();
            let _ = writeln!(
                svg,
                "<polyline points=\"{}\" fill=\"none\" stroke=\"gray\"><title>{}</title></polyline>",
                points.join(" "),
                text(&relation.name)
            );
            let (from, to) = relation.ends();
            for (label, end, next) in [(from, line[0], line[1]), (to, line[3], line[2])] {
                let x = if next.0 >= end.0 {
                    end.0 + 4.
                } else {
                    end.0 - 18.
                };
                let _ = writeln!(svg, "<text x=\"{x}\" y=\"{}\">{label}</text>", end.1 - 3.);
            }
        }
        for table in shown {
            let (w, h) = table.size();
            let (x, y) = (table.x, table.y);
            let dash = if table.missing {
                " stroke-dasharray=\"4\""
            } else {
                ""
            };
            let _ = writeln!(
                svg,
                "<rect x=\"{x}\" y=\"{y}\" width=\"{w}\" height=\"{h}\" fill=\"white\" \
                 stroke=\"black\"{dash}/>\n<text x=\"{}\" y=\"{}\" font-weight=\"bold\">{}</text>\n\
                 <line x1=\"{x}\" y1=\"{}\" x2=\"{}\" y2=\"{}\" stroke=\"black\"/>",
                x + 8.,
                y + 17.,
                text(&table.name),
                y + HEADER,
                x + w,
                y + HEADER
            );
            for (i, column) in table.columns.iter().enumerate() {
                let base = y + HEADER + ROW * i as f32 + 14.;
                let weight = if column.key { "bold" } else { "normal" };
                let _ = writeln!(
                    svg,
                    "<text x=\"{}\" y=\"{base}\" font-weight=\"{weight}\">{}</text>\n\
                     <text x=\"{}\" y=\"{base}\" text-anchor=\"end\" fill=\"gray\">{}</text>",
                    x + 8.,
                    text(&column.name),
                    x + w - 8.,
                    text(&column.type_name)
                );
            }
        }
        svg.push_str("</svg>\n");
        svg
    }
}
