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
//! the cards and lines stand, and what the kept state of the diagram adds to the catalog.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use bobr_providers::pg::literal;
use layout::backends::svg::SVGWriter;
use layout::core::base::Orientation;
use layout::core::geometry::Point;
use layout::core::style::StyleAttr;
use layout::std_shapes::shapes::{Arrow, Element, ShapeKind};
use layout::topo::layout::VisualGraph;

use super::doc::{Attributes, Logical, Look, Member, Notation, Saved, Style};

pub const HEADER: f32 = 26.;
pub const ROW: f32 = 20.;
pub const CHAR: f32 = 7.;
/// Room between cards which are placed without the layout library.
const GAP: f32 = 60.;
pub const GRID: f32 = 20.;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Column {
    pub name: String,
    pub type_name: String,
    pub required: bool,
    /// Part of the primary key, of the database or of the diagram.
    pub key: bool,
    pub comment: String,
    /// Part of a foreign key or of a relation of the diagram.
    pub reference: bool,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Table {
    /// How the diagram calls it: the table name, with the schema in front when the schema is
    /// not the one of the diagram.
    pub name: String,
    pub schema: String,
    /// The name in the database, without a schema.
    pub table: String,
    pub comment: String,
    pub view: bool,
    pub partition: bool,
    pub columns: Vec<Column>,
    pub x: f32,
    pub y: f32,
    pub hidden: bool,
    /// It stood in the saved diagram and is not in the database any more.
    pub missing: bool,
    /// `#rrggbb`, when the user chose one.
    pub color: Option<String>,
    pub look: Look,
    /// The columns the card shows, in their order on it.
    pub shown: Vec<usize>,
    pub title: String,
    /// The text of each shown column: the name and what stands at the right.
    pub rows: Vec<(String, String)>,
    /// The other connection or database the table is of.
    pub source: Option<Source>,
}

/// A connection and database which is not the diagram's own.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Source {
    pub connection: String,
    pub database: Option<String>,
    /// The name of the connection, with the database when it is named.
    pub label: String,
}

impl Table {
    /// Width and height of its card.
    pub fn size(&self) -> (f32, f32) {
        let longest = self
            .rows
            .iter()
            .map(|(name, right)| name.chars().count() + right.chars().count() + 4)
            .chain([self.title.chars().count() + 3])
            .max()
            .unwrap_or_default();
        let width = (longest as f32 * CHAR + 24.).clamp(170., 520.);
        let rows = if self.missing { 1 } else { self.shown.len() };
        let scale = self.look.scale();
        (width * scale, (HEADER + ROW * rows as f32 + 4.) * scale)
    }

    /// The middle of the row of a column, from the top of the card; of the title when the
    /// column is not shown.
    fn row_of(&self, column: &str) -> f32 {
        let index = self
            .shown
            .iter()
            .position(|&c| self.columns[c].name == column);
        self.look.scale() * index.map_or(HEADER / 2., |i| HEADER + ROW * (i as f32 + 0.5))
    }

    /// Chooses the columns of the card and their texts.
    fn present(&mut self, style: &Style, attributes: Attributes) {
        let mut shown: Vec<usize> = (0..self.columns.len())
            .filter(|&i| {
                let column = &self.columns[i];
                match attributes {
                    Attributes::All => true,
                    Attributes::Keys => column.key || column.reference,
                    Attributes::Primary => column.key,
                    Attributes::None => false,
                }
            })
            .collect();
        if style.sorted {
            shown.sort_by_key(|&i| self.columns[i].name.to_lowercase());
        }
        self.rows = shown
            .iter()
            .map(|&i| {
                let column = &self.columns[i];
                let mut right = Vec::new();
                if style.types {
                    right.push(column.type_name.clone());
                }
                if style.required && column.required {
                    right.push("NOT NULL".to_owned());
                }
                if style.comments && !column.comment.is_empty() {
                    right.push(column.comment.clone());
                }
                (column.name.clone(), right.join(" "))
            })
            .collect();
        self.shown = shown;
        self.title = match &self.source {
            Some(source) => format!("{}: {}.{}", source.label, self.schema, self.table),
            None if style.schema_names && !self.schema.is_empty() => {
                format!("{}.{}", self.schema, self.table)
            }
            None => self.name.clone(),
        };
        if style.comments && !self.comment.is_empty() {
            self.title = format!("{} · {}", self.title, self.comment);
        }
    }
}

/// A foreign key between two tables of the diagram, or a relation the user drew.
#[derive(Debug, Clone, Default, PartialEq)]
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
    /// The `ON DELETE` rule as `pg_constraint.confdeltype` writes it.
    pub on_delete: char,
    /// Kept in the diagram only; the database does not know it.
    pub logical: bool,
}

impl Relation {
    /// The cardinality at the referring end and at the referred end.
    pub fn ends(&self) -> (&'static str, &'static str) {
        let from = if self.one_to_one { "1" } else { "N" };
        (from, if self.optional { "0..1" } else { "1" })
    }

    /// What its bends are kept under.
    pub fn id(&self) -> String {
        format!("{}/{}", self.from, self.name)
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Diagram {
    /// Empty for a diagram of the user's own, which takes tables of any schema.
    pub schema: String,
    pub tables: Vec<Table>,
    pub relations: Vec<Relation>,
    pub style: Style,
    bends: std::collections::BTreeMap<String, Vec<(f32, f32)>>,
}

/// Which tables are read.
#[derive(Debug, Clone, Copy)]
pub enum Scope<'a> {
    /// The named tables of a schema, or all of them.
    Schema(&'a str, Option<&'a [String]>),
    /// Tables of any schema, as `(schema, table)`.
    Tables(&'a [(String, String)]),
}

impl Scope<'_> {
    /// The condition on the relation `class` in the namespace `space`.
    fn condition(&self, space: &str, class: &str) -> String {
        match self {
            Scope::Schema(schema, tables) => {
                let mut text = format!("{space}.nspname = {}", literal(schema));
                if let Some(tables) = tables {
                    let names: Vec<String> = tables.iter().map(|n| literal(n)).collect();
                    text += &format!(" AND {class}.relname IN ({})", names.join(", "));
                }
                text
            }
            Scope::Tables([]) => "false".to_owned(),
            Scope::Tables(tables) => {
                let pairs: Vec<String> = tables
                    .iter()
                    .map(|(s, t)| format!("({}, {})", literal(s), literal(t)))
                    .collect();
                format!(
                    "({space}.nspname::text, {class}.relname::text) IN ({})",
                    pairs.join(", ")
                )
            }
        }
    }
}

/// One row for each column of a table or view and for each column of a foreign key between
/// them. Every value is text.
pub fn query(scope: Scope) -> String {
    let (own, key, target) = (
        scope.condition("n", "c"),
        scope.condition("sn", "s"),
        scope.condition("tn", "t"),
    );
    format!(
        "SELECT q.tag, q.s, q.t, q.a, q.b, q.c, q.d, q.e, q.f, q.g, q.n::text FROM (\
         SELECT 'c'::text AS tag, n.nspname::text AS s, c.relname::text AS t, \
         a.attname::text AS a, pg_catalog.format_type(a.atttypid, a.atttypmod) AS b, \
         a.attnotnull::text AS c, COALESCE(a.attnum = ANY (p.conkey), false)::text AS d, \
         COALESCE(pg_catalog.col_description(c.oid, a.attnum), '') AS e, \
         COALESCE(pg_catalog.obj_description(c.oid, 'pg_class'), '') AS f, \
         CASE WHEN c.relispartition THEN 'partition' \
         WHEN c.relkind IN ('v', 'm') THEN 'view' ELSE 'table' END AS g, a.attnum::int AS n \
         FROM pg_catalog.pg_class c \
         JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
         LEFT JOIN pg_catalog.pg_attribute a \
         ON a.attrelid = c.oid AND a.attnum > 0 AND NOT a.attisdropped \
         LEFT JOIN pg_catalog.pg_constraint p ON p.conrelid = c.oid AND p.contype = 'p' \
         WHERE c.relkind IN ('r', 'p', 'f', 'v', 'm') AND {own} \
         UNION ALL \
         SELECT 'f', sn.nspname::text, s.relname::text, k.conname::text, sa.attname::text, \
         tn.nspname::text, t.relname::text, ta.attname::text, \
         EXISTS (SELECT 1 FROM pg_catalog.pg_index i WHERE i.indrelid = k.conrelid \
         AND i.indisunique AND i.indpred IS NULL \
         AND i.indnkeyatts = pg_catalog.cardinality(k.conkey) \
         AND (pg_catalog.string_to_array(i.indkey::text, ' ')::int2[])[1:i.indnkeyatts] \
         @> k.conkey)::text || ' ' || (NOT sa.attnotnull)::text, k.confdeltype::text, \
         u.n::int \
         FROM pg_catalog.pg_constraint k \
         JOIN pg_catalog.pg_class s ON s.oid = k.conrelid \
         JOIN pg_catalog.pg_namespace sn ON sn.oid = s.relnamespace \
         JOIN pg_catalog.pg_class t ON t.oid = k.confrelid \
         JOIN pg_catalog.pg_namespace tn ON tn.oid = t.relnamespace \
         CROSS JOIN LATERAL unnest(k.conkey, k.confkey) \
         WITH ORDINALITY AS u(o, f, n) \
         JOIN pg_catalog.pg_attribute sa ON sa.attrelid = s.oid AND sa.attnum = u.o \
         JOIN pg_catalog.pg_attribute ta ON ta.attrelid = t.oid AND ta.attnum = u.f \
         WHERE k.contype = 'f' AND k.conparentid = 0 AND {key} AND {target}) q \
         ORDER BY q.tag, q.s, q.t, CASE WHEN q.tag = 'f' THEN q.a END, q.n"
    )
}

/// How a diagram of `schema` calls a table.
pub fn key(schema: &str, of: &str, table: &str) -> String {
    match schema == of {
        true => table.to_owned(),
        false => format!("{of}.{table}"),
    }
}

/// The rows of [`query`].
pub fn read(schema: &str, rows: &[Vec<String>]) -> Diagram {
    let mut diagram = Diagram {
        schema: schema.to_owned(),
        ..Diagram::default()
    };
    let yes = |text: &str| text == "true" || text == "t";
    for row in rows {
        let [tag, of, table, a, b, c, d, e, f, g, _] = row.as_slice() else {
            continue;
        };
        let name = key(schema, of, table);
        if tag == "c" {
            if diagram.tables.last().is_none_or(|t| t.name != name) {
                diagram.tables.push(Table {
                    name,
                    schema: of.clone(),
                    table: table.clone(),
                    comment: f.clone(),
                    view: g == "view",
                    partition: g == "partition",
                    ..Table::default()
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
                    comment: e.clone(),
                    reference: false,
                });
            }
            continue;
        }
        let (constraint, column, far_schema, far_table, far_column) = (a, b, c, d, e);
        let (unique, nullable) = f.split_once(' ').unwrap_or((f, ""));
        match diagram.relations.last_mut() {
            Some(last) if last.from == name && last.name == *constraint => {
                last.from_columns.push(column.clone());
                last.to_columns.push(far_column.clone());
                last.optional |= yes(nullable);
            }
            _ => diagram.relations.push(Relation {
                name: constraint.clone(),
                from: name,
                from_columns: vec![column.clone()],
                to: key(schema, far_schema, far_table),
                to_columns: vec![far_column.clone()],
                one_to_one: yes(unique),
                optional: yes(nullable),
                on_delete: g.chars().next().unwrap_or('a'),
                logical: false,
            }),
        }
    }
    diagram.restyle();
    diagram
}

/// Where the diagrams of a connection are kept.
pub fn file(data: &Path, connection: &str, database: Option<&str>, schema: &str) -> PathBuf {
    let name = match database {
        Some(database) => format!("{}.{}.json", safe(database), safe(schema)),
        None => format!("{}.json", safe(schema)),
    };
    data.join("diagrams").join(safe(connection)).join(name)
}

/// Names of the database and of the user may hold anything, file names may not.
pub fn safe(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            'a'..='z' | 'A'..='Z' | '0'..='9' | '-' | '_' => c.to_string(),
            _ => format!("%{:x}.", u32::from(c)),
        })
        .collect()
}

pub type Line = Vec<(f32, f32)>;

impl Diagram {
    /// Takes over the tables and keys of another connection, read for a diagram of the
    /// user's own.
    pub fn merge(&mut self, other: Diagram, source: Source) {
        let prefix = Member::prefix(&source.connection, source.database.as_deref());
        for mut table in other.tables {
            table.name = format!("{prefix}{}", table.name);
            table.source = Some(source.clone());
            self.tables.push(table);
        }
        for mut relation in other.relations {
            relation.from = format!("{prefix}{}", relation.from);
            relation.to = format!("{prefix}{}", relation.to);
            self.relations.push(relation);
        }
    }

    pub fn table(&self, name: &str) -> Option<&Table> {
        self.tables.iter().find(|t| t.name == name)
    }

    fn shown(&self, name: &str) -> Option<&Table> {
        self.table(name).filter(|t| {
            !t.hidden && (self.style.views || !t.view) && (self.style.partitions || !t.partition)
        })
    }

    /// The cards which are drawn.
    pub fn cards(&self) -> impl Iterator<Item = (usize, &Table)> {
        (self.tables.iter().enumerate()).filter(|(_, t)| self.shown(&t.name).is_some())
    }

    /// Puts the cards where the kept state says and adds its relations and keys. Tables the
    /// state does not know get a place of the layout library when it knows none, and
    /// otherwise one at the right of the others: opening a saved diagram lays nothing out
    /// again. `asked` names the tables of a diagram of a selection.
    pub fn restore(&mut self, saved: &Saved, asked: Option<&[String]>) {
        self.style = saved.style.clone();
        self.bends = saved.bends.clone();
        self.relations.retain(|r| !r.logical);
        self.tables.retain(|t| !t.missing);
        for Logical {
            name,
            from,
            from_columns,
            to,
            to_columns,
        } in &saved.relations
        {
            self.relations.push(Relation {
                name: name.clone(),
                from: from.clone(),
                from_columns: from_columns.clone(),
                to: to.clone(),
                to_columns: to_columns.clone(),
                optional: true,
                on_delete: 'a',
                logical: true,
                ..Relation::default()
            });
        }
        let referring: BTreeSet<(String, String)> = self
            .relations
            .iter()
            .flat_map(|r| r.from_columns.iter().map(|c| (r.from.clone(), c.clone())))
            .collect();
        for table in &mut self.tables {
            let logical = saved.keys.get(&table.name);
            for column in &mut table.columns {
                column.reference = referring.contains(&(table.name.clone(), column.name.clone()));
                if logical.is_some_and(|key| key.contains(&column.name)) {
                    column.key = true;
                }
            }
            table.color = saved.colors.get(&table.name).cloned();
            table.look = saved.looks.get(&table.name).cloned().unwrap_or_default();
        }
        self.restyle_with(saved);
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
                    title: name.rsplit('/').next().unwrap_or(name).to_owned(),
                    x,
                    y,
                    hidden: saved.hidden.contains(name),
                    missing: true,
                    ..Table::default()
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

    fn restyle(&mut self) {
        let style = self.style.clone();
        for table in self.tables.iter_mut().filter(|t| !t.missing) {
            table.present(&style, style.attributes);
        }
    }

    fn restyle_with(&mut self, saved: &Saved) {
        let style = self.style.clone();
        for table in self.tables.iter_mut().filter(|t| !t.missing) {
            let own = saved.visibility.get(&table.name).copied();
            table.present(&style, own.unwrap_or(style.attributes));
        }
    }

    /// Lays all cards out anew, referring tables on the left of the referred ones.
    pub fn arrange(&mut self) {
        let mut graph = VisualGraph::new(Orientation::LeftToRight);
        let placed: Vec<usize> = self.cards().map(|(i, _)| i).collect();
        let nodes: Vec<_> = placed
            .iter()
            .map(|&i| {
                let (w, h) = self.tables[i].size();
                let size = Point::new(f64::from(w) + 40., f64::from(h) + 20.);
                graph.add_node(Element::create(
                    ShapeKind::new_box(""),
                    StyleAttr::simple(),
                    Orientation::LeftToRight,
                    size,
                ))
            })
            .collect();
        let index = |name: &str| placed.iter().position(|&i| self.tables[i].name == name);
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
        let places: Vec<(f32, f32)> = placed
            .iter()
            .zip(&nodes)
            .map(|(&i, &node)| {
                let middle = graph.pos(node).center();
                let (w, h) = self.tables[i].size();
                (middle.x as f32 - w / 2., middle.y as f32 - h / 2.)
            })
            .collect();
        let left = places.iter().map(|p| p.0).fold(f32::MAX, f32::min);
        let top = places.iter().map(|p| p.1).fold(f32::MAX, f32::min);
        for (&i, (x, y)) in placed.iter().zip(places) {
            (self.tables[i].x, self.tables[i].y) = (x - left + GAP / 2., y - top + GAP / 2.);
        }
        // the old corners of the lines belong to the old places
        self.bends.clear();
    }

    /// The corners of the line of a relation, from the referring table; `None` when an end is
    /// not shown.
    pub fn route(&self, relation: &Relation) -> Option<Line> {
        let (from, to) = (self.shown(&relation.from)?, self.shown(&relation.to)?);
        let y = |table: &Table, columns: &[String]| {
            table.y + table.row_of(columns.first().map_or("", String::as_str))
        };
        let (y1, y2) = (y(from, &relation.from_columns), y(to, &relation.to_columns));
        let (w1, w2) = (from.size().0, to.size().0);
        if let Some(bends) = self.bends.get(&relation.id())
            && let (Some(&first), Some(&last)) = (bends.first(), bends.last())
        {
            // the line leaves each card on the side of its nearest corner
            let side = |x: f32, w: f32, near: f32| if near < x + w / 2. { x } else { x + w };
            let mut line = vec![(side(from.x, w1, first.0), y1)];
            line.extend_from_slice(bends);
            line.push((side(to.x, w2, last.0), y2));
            return Some(line);
        }
        let (x1, x2, bend) = if from.x + w1 + 20. <= to.x {
            (from.x + w1, to.x, (from.x + w1 + to.x) / 2.)
        } else if to.x + w2 + 20. <= from.x {
            (from.x, to.x + w2, (to.x + w2 + from.x) / 2.)
        } else {
            // cards above each other and self references go around the right side
            let right = (from.x + w1).max(to.x + w2);
            (from.x + w1, to.x + w2, right + 30.)
        };
        let apart = from.x + w1 + 20. <= to.x || to.x + w2 + 20. <= from.x;
        Some(match self.style.straight && apart {
            true => vec![(x1, y1), (x2, y2)],
            false => self.around(&[&from.name, &to.name], (x1, y1), (x2, y2), bend),
        })
    }

    /// A line of right angles from `a` to `b` which stays clear of the other cards where a
    /// simple one can: first one upright part between them, then a way over or under.
    fn around(&self, ends: &[&str; 2], a: (f32, f32), b: (f32, f32), middle: f32) -> Line {
        let others: Vec<(f32, f32, f32, f32)> = self
            .cards()
            .filter(|(_, t)| !ends.contains(&t.name.as_str()))
            .map(|(_, t)| {
                let (w, h) = t.size();
                (t.x, t.y, t.x + w, t.y + h)
            })
            .collect();
        let clear = |line: &[(f32, f32)]| {
            line.windows(2).all(|s| {
                let (left, right) = (s[0].0.min(s[1].0), s[0].0.max(s[1].0));
                let (top, bottom) = (s[0].1.min(s[1].1), s[0].1.max(s[1].1));
                !others
                    .iter()
                    .any(|c| left < c.2 && right > c.0 && top < c.3 && bottom > c.1)
            })
        };
        let step = |x: f32| vec![a, (x, a.1), (x, b.1), b];
        let usual = step(middle);
        if clear(&usual) {
            return usual;
        }
        // the upright part may stand only where the line still leaves each end outwards
        let between = a.0.min(b.0)..=a.0.max(b.0);
        let sides = others.iter().flat_map(|c| [c.0 - 12., c.2 + 12.]);
        if let Some(line) = (sides.clone())
            .filter(|x| between.contains(x))
            .map(step)
            .find(|line| clear(line))
        {
            return line;
        }
        let out = |x: f32, toward: f32| x + if toward >= x { 12. } else { -12. };
        let (first, last) = (out(a.0, b.0), out(b.0, a.0));
        let mut levels: Vec<f32> = others.iter().flat_map(|c| [c.1 - 12., c.3 + 12.]).collect();
        levels.sort_by(|l, r| {
            let far = |y: f32| (y - a.1).abs() + (y - b.1).abs();
            far(*l).total_cmp(&far(*r))
        });
        levels
            .into_iter()
            .map(|y| vec![a, (first, a.1), (first, y), (last, y), (last, b.1), b])
            .find(|line| clear(line))
            .unwrap_or(usual)
    }

    /// The signs of the notation at both ends of a line.
    pub fn marks(&self, relation: &Relation, line: &Line) -> Vec<Line> {
        let [first, second, .., before, last] = match line.as_slice() {
            [a, b] => [*a, *b, *a, *b],
            [a, b, c] => [*a, *b, *b, *c],
            [a, b, .., y, z] => [*a, *b, *y, *z],
            _ => return Vec::new(),
        };
        let mut marks = Vec::new();
        // `d` leads from the card along the line, `n` is across it
        let mut end = |at: (f32, f32), next: (f32, f32), many: bool, optional: bool, dot: bool| {
            let length = (next.0 - at.0).hypot(next.1 - at.1).max(0.001);
            let d = ((next.0 - at.0) / length, (next.1 - at.1) / length);
            let n = (-d.1, d.0);
            let p = |along: f32, across: f32| {
                (
                    at.0 + d.0 * along + n.0 * across,
                    at.1 + d.1 * along + n.1 * across,
                )
            };
            let ring = |middle: f32, radius: f32| -> Line {
                (0..=12)
                    .map(|i| {
                        let angle = i as f32 * std::f32::consts::TAU / 12.;
                        p(middle + radius * angle.cos(), radius * angle.sin())
                    })
                    .collect()
            };
            match self.style.notation {
                Notation::Numbers => {}
                Notation::CrowsFoot => {
                    if many {
                        marks.push(vec![p(0., -6.), p(10., 0.), p(0., 6.)]);
                    } else {
                        marks.push(vec![p(6., -6.), p(6., 6.)]);
                    }
                    match optional {
                        true => marks.push(ring(15., 3.5)),
                        false => marks.push(vec![p(12., -6.), p(12., 6.)]),
                    }
                }
                Notation::Idef1x => {
                    if dot {
                        marks.push(ring(4., 4.));
                        marks.push(ring(4., 2.));
                    } else if optional {
                        marks.push(vec![
                            p(0., 0.),
                            p(5., -4.),
                            p(10., 0.),
                            p(5., 4.),
                            p(0., 0.),
                        ]);
                    }
                }
            }
        };
        // a referring row is always optional seen from the referred one
        end(first, second, !relation.one_to_one, true, true);
        end(last, before, false, relation.optional, false);
        marks
    }

    /// Whether the line is dashed: a relation of the diagram, and in IDEF1X one which is not
    /// part of the key of the referring table.
    pub fn dashed(&self, relation: &Relation) -> bool {
        let identifying = || {
            self.table(&relation.from).is_some_and(|t| {
                relation
                    .from_columns
                    .iter()
                    .all(|c| t.columns.iter().any(|x| x.name == *c && x.key))
            })
        };
        relation.logical || (self.style.notation == Notation::Idef1x && !identifying())
    }

    /// Width and height which hold every shown card and line.
    pub fn extent(&self) -> (f32, f32) {
        let cards = self.cards().map(|(_, t)| {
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

    /// The tables and columns which hold `text`, without regard to case.
    pub fn find(&self, text: &str) -> Vec<String> {
        let text = text.to_lowercase();
        if text.is_empty() {
            return Vec::new();
        }
        self.cards()
            .filter(|(_, t)| {
                t.title.to_lowercase().contains(&text)
                    || t.rows.iter().any(|r| r.0.to_lowercase().contains(&text))
            })
            .map(|(_, t)| t.name.clone())
            .collect()
    }
}
