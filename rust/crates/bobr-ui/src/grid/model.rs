//! What the grid shows and what is selected, without a window.
//!
//! The rows and their order are those of [`bobr_data::Table`], which sorts and filters the loaded
//! rows only. Nothing here reaches a database.

use super::nested::Nested;
use std::collections::{HashMap, HashSet};
use std::ops::RangeInclusive;

use bobr_data::transform::Transform;
use bobr_data::{Filter, RowId, SortKey, SortRule, Table, Value};

use super::edit::Step;
use super::format::Formats;

/// What a NULL cell shows, `DBConstants.NULL_VALUE_LABEL`. An empty text shows nothing.
pub const NULL_LABEL: &str = "[NULL]";

/// The columns as the user arranged them. Columns are numbered as in the table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Columns {
    pub names: Vec<String>,
    /// All columns, in the order of the screen.
    order: Vec<usize>,
    hidden: HashSet<usize>,
    /// This many of the first visible columns do not scroll.
    pinned: usize,
}

impl Columns {
    pub fn new(names: Vec<String>) -> Self {
        Self {
            order: (0..names.len()).collect(),
            names,
            hidden: HashSet::new(),
            pinned: 0,
        }
    }

    pub fn visible(&self) -> Vec<usize> {
        let shown = self.order.iter().filter(|c| !self.hidden.contains(c));
        shown.copied().collect()
    }

    pub fn pinned(&self) -> usize {
        self.pinned
    }

    pub fn pin(&mut self, count: usize) {
        self.pinned = count.min(self.names.len());
    }

    /// Adds a column which stands right after `after` on the screen.
    pub(super) fn insert_after(&mut self, name: String, after: usize) {
        let column = self.names.len();
        self.names.push(name);
        let at = self.order.iter().position(|&c| c == after);
        self.order
            .insert(at.map_or(self.order.len(), |at| at + 1), column);
    }

    pub fn show(&mut self, column: usize) {
        self.hidden.remove(&column);
    }

    pub fn hide(&mut self, column: usize) {
        self.hidden.insert(column);
    }

    pub fn show_all(&mut self) {
        self.hidden.clear();
    }

    /// Moves a visible column, both places counted among the visible ones.
    pub fn move_visible(&mut self, from: usize, to: usize) {
        let visible = self.visible();
        let (Some(&column), Some(&target)) = (visible.get(from), visible.get(to)) else {
            return;
        };
        let at = self.order.iter().position(|&c| c == target).unwrap_or(0);
        self.order.retain(|&c| c != column);
        self.order.insert(at.min(self.order.len()), column);
    }
}

/// A cell by its place on the screen: the row in [`Table::order`], the column among the visible.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Place {
    pub row: usize,
    pub column: usize,
}

#[derive(Debug, Clone)]
enum Rows {
    Range,
    /// The rows of a range whose order changed: they stay selected, wherever they went.
    Set(HashSet<RowId>),
}

/// A rectangle from the anchor to the cursor. After sorting or filtering it keeps its rows and
/// columns, not its rectangle.
#[derive(Debug, Clone)]
pub struct Selection {
    anchor: Place,
    pub cursor: Place,
    rows: Rows,
    /// Table columns, fixed when the selection was made.
    columns: Vec<usize>,
    /// The cells of the other rectangles, which Ctrl+click keeps.
    extra: HashMap<RowId, HashSet<usize>>,
    /// Every column with a selected cell.
    all_columns: Vec<usize>,
}

impl Selection {
    pub fn new(anchor: Place, cursor: Place, columns: &Columns) -> Self {
        let visible = columns.visible();
        let span = span(anchor.column, cursor.column);
        let columns = visible
            .get(*span.start()..=(*span.end()).min(visible.len().saturating_sub(1)))
            .unwrap_or_default()
            .to_vec();
        Self {
            anchor,
            cursor,
            rows: Rows::Range,
            all_columns: columns.clone(),
            columns,
            extra: HashMap::new(),
        }
    }

    /// Keeps the cells of the other rectangles beside this one.
    fn with(mut self, extra: HashMap<RowId, HashSet<usize>>) -> Self {
        for &column in extra.values().flatten() {
            if !self.all_columns.contains(&column) {
                self.all_columns.push(column);
            }
        }
        self.extra = extra;
        self
    }

    pub fn anchor(&self) -> Place {
        self.anchor
    }

    pub fn contains(&self, row: usize, id: RowId, column: usize) -> bool {
        (self.columns.contains(&column) && self.in_rectangle(row, id))
            || self.extra.get(&id).is_some_and(|c| c.contains(&column))
    }

    fn has_row(&self, row: usize, id: RowId) -> bool {
        (!self.columns.is_empty() && self.in_rectangle(row, id)) || self.extra.contains_key(&id)
    }

    fn in_rectangle(&self, row: usize, id: RowId) -> bool {
        match &self.rows {
            Rows::Range => span(self.anchor.row, self.cursor.row).contains(&row),
            Rows::Set(ids) => ids.contains(&id),
        }
    }

    pub fn all_columns(&self) -> &[usize] {
        &self.all_columns
    }

    /// The selected rows which are shown, in the order of the screen.
    pub fn row_ids<'a>(&'a self, table: &'a Table) -> impl Iterator<Item = RowId> + 'a {
        let order = table.order();
        order
            .iter()
            .enumerate()
            .filter(|(row, id)| self.has_row(*row, **id))
            .map(|(_, id)| *id)
    }

    /// Call before the order or the filter of the table changes.
    fn keep_rows(&mut self, table: &Table) {
        if matches!(self.rows, Rows::Range) {
            self.rows = Rows::Set(self.row_ids(table).collect());
        }
    }
}

fn span(a: usize, b: usize) -> RangeInclusive<usize> {
    a.min(b)..=a.max(b)
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum CopyFormat {
    /// Cells separated by tabs, rows by line feeds, nothing quoted.
    #[default]
    Tabs,
    /// Comma separated, quoted where a comma, a quote or a line break needs it.
    Csv,
}

/// Why a copy would not hold what the user selected.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CopyRefused {
    /// The pages of these rows were unloaded and have to be read again.
    Unloaded(Vec<RowId>),
    /// A large value of which only the beginning is here.
    Partial { row: RowId, column: usize },
}

/// The visible columns, rows of one table and the selection in them.
pub struct Grid {
    pub table: Table,
    pub columns: Columns,
    pub selection: Option<Selection>,
    /// Columns of geometries: their WKB hex is read and edited as EWKT, as DBeaver shows it.
    pub geometry: Vec<usize>,
    /// Name of the database type of each column, as far as it is known.
    pub types: Vec<String>,
    /// How numbers, dates and times are shown and copied.
    pub formats: Formats,
    /// By column, what the key of a row is called in the table it refers to.
    pub labels: HashMap<usize, HashMap<String, String>>,
    /// The transformers the user chose, by table column.
    pub transforms: HashMap<usize, Transform>,
    /// The time zone of the system, which the epoch transformer shows by default.
    pub zone: String,
    pub(super) undo: Vec<Step>,
    pub(super) nested: Vec<Nested>,
}

impl Grid {
    pub fn new(table: Table, names: Vec<String>) -> Self {
        Self {
            table,
            formats: Formats::default(),
            labels: HashMap::new(),
            columns: Columns::new(names),
            selection: None,
            geometry: Vec::new(),
            types: Vec::new(),
            transforms: HashMap::new(),
            zone: "UTC".to_owned(),
            undo: Vec::new(),
            nested: Vec::new(),
        }
    }

    pub fn rows(&self) -> usize {
        self.table.order().len()
    }

    /// A value of a column as it is read by the user. A value which is no geometry after all
    /// stays as it came.
    pub fn readable(&self, column: usize, value: Value) -> Value {
        let text = match &value {
            Value::Text(text) => Some(text),
            Value::Opaque(opaque) => opaque.text.as_ref(),
            _ => None,
        };
        if self.geometry.contains(&column)
            && let Some(text) = text
            && let Ok(geometry) = crate::gis::shape::parse(text)
        {
            return Value::Text(geometry.ewkt());
        }
        value
    }

    /// What the transformer of a column shows for a value, if it has one and it applies.
    pub fn transformed(&self, column: usize, value: &Value) -> Option<String> {
        self.transforms.get(&column)?.show(value, &self.zone)
    }

    fn clamp(&self, place: Place) -> Option<Place> {
        let columns = self.columns.visible().len();
        (self.rows() > 0 && columns > 0).then(|| Place {
            row: place.row.min(self.rows() - 1),
            column: place.column.min(columns - 1),
        })
    }

    /// Selects one cell.
    pub fn select(&mut self, place: Place) {
        self.selection = self
            .clamp(place)
            .map(|place| Selection::new(place, place, &self.columns));
    }

    /// Stretches the rectangle from its anchor, as Shift does.
    pub fn extend(&mut self, to: Place) {
        let Some(anchor) = self.selection.as_ref().map(Selection::anchor) else {
            return self.select(to);
        };
        if let (Some(anchor), Some(to)) = (self.clamp(anchor), self.clamp(to)) {
            let extra = self.selection.take().map(|s| s.extra).unwrap_or_default();
            self.selection = Some(Selection::new(anchor, to, &self.columns).with(extra));
        }
    }

    /// Starts one more rectangle beside those which are selected, as Ctrl+click does. On a
    /// selected cell it takes that cell out instead.
    pub fn add_selection(&mut self, place: Place) {
        let Some(place) = self.clamp(place) else {
            return;
        };
        let Some((row, column)) = self.cell(place) else {
            return;
        };
        let mut extra: HashMap<RowId, HashSet<usize>> = HashMap::new();
        for (row, column) in self.selected_cells() {
            extra.entry(row).or_default().insert(column);
        }
        let selected = self.is_selected(place.row, place.column);
        let mut next = Selection::new(place, place, &self.columns);
        if selected {
            if let Some(columns) = extra.get_mut(&row) {
                columns.remove(&column);
                if columns.is_empty() {
                    extra.remove(&row);
                }
            }
            // the rectangle of the cursor selects nothing
            next.columns.clear();
            next.all_columns.clear();
        }
        self.selection = Some(next.with(extra));
    }

    pub fn select_all(&mut self) {
        let last = Place {
            row: usize::MAX,
            column: usize::MAX,
        };
        self.select(Place { row: 0, column: 0 });
        self.extend(last);
    }

    /// The place the keyboard moves to from the cursor, by rows and columns.
    pub fn neighbor(&self, rows: isize, columns: isize) -> Place {
        let cursor = self
            .selection
            .as_ref()
            .map_or(Place { row: 0, column: 0 }, |s| s.cursor);
        let place = Place {
            row: cursor.row.saturating_add_signed(rows),
            column: cursor.column.saturating_add_signed(columns),
        };
        self.clamp(place).unwrap_or(cursor)
    }

    /// The selected cells which are shown, row by row.
    pub fn selected_cells(&self) -> Vec<(RowId, usize)> {
        let Some(selection) = &self.selection else {
            return Vec::new();
        };
        let rows = self.table.order().iter().enumerate();
        rows.flat_map(|(at, &row)| {
            let columns = selection.all_columns().iter().copied();
            columns
                .filter(move |&column| selection.contains(at, row, column))
                .map(move |column| (row, column))
        })
        .collect()
    }

    pub fn selected_columns(&self) -> Vec<usize> {
        self.selection
            .as_ref()
            .map_or_else(Vec::new, |s| s.all_columns().to_vec())
    }

    pub fn is_selected(&self, row: usize, column: usize) -> bool {
        let (Some(selection), Some(&id)) = (&self.selection, self.table.order().get(row)) else {
            return false;
        };
        selection.contains(row, id, column)
    }

    /// Sorts the loaded rows; see [`Table::sort`].
    pub fn sort(&mut self, keys: &[SortKey], rule: SortRule) -> Result<(), bobr_core::Error> {
        if let Some(selection) = &mut self.selection {
            selection.keep_rows(&self.table);
        }
        // nested columns are read from their parents and do not order the rows
        let width = self.width();
        let keys: Vec<SortKey> = keys.iter().filter(|k| k.column < width).cloned().collect();
        self.table.sort(&keys, rule, || false).map(drop)
    }

    /// Filters the loaded rows; see [`Table::set_filter`].
    pub fn filter(&mut self, filter: Option<Filter>) -> Result<(), bobr_core::Error> {
        if let Some(selection) = &mut self.selection {
            selection.keep_rows(&self.table);
        }
        self.table.set_filter(filter, || false).map(drop)
    }

    /// The text of the selected cells. NULL is copied as nothing.
    pub fn copy(&self, format: CopyFormat, header: bool) -> Result<String, CopyRefused> {
        let (separator, quote) = match format {
            CopyFormat::Tabs => ("\t", false),
            CopyFormat::Csv => (",", true),
        };
        let field = |text: String| {
            if quote && text.contains([',', '"', '\n', '\r']) {
                format!("\"{}\"", text.replace('"', "\"\""))
            } else {
                text
            }
        };
        self.join_selected(false, header, false, separator, "\n", |text, _| field(text))
    }

    /// The selected rows with a place for every column which has a selected cell; the places of
    /// the cells which are not selected stay empty. `field` gets the text of a name or a cell,
    /// and whether it is a name.
    pub(super) fn join_selected(
        &self,
        editable: bool,
        header: bool,
        numbers: bool,
        separator: &str,
        row_separator: &str,
        field: impl Fn(String, bool) -> String,
    ) -> Result<String, CopyRefused> {
        let Some(selection) = &self.selection else {
            return Ok(String::new());
        };
        // In the order of the screen, which may differ from the order at selection
        let columns: Vec<usize> = self
            .columns
            .visible()
            .into_iter()
            .filter(|c| selection.all_columns().contains(c))
            .collect();
        let mut lines = Vec::new();
        if header {
            let number = numbers.then(|| "#".to_owned());
            let names = columns
                .iter()
                .map(|&c| field(self.columns.names[c].clone(), true));
            lines.push(number.into_iter().chain(names).collect::<Vec<_>>());
        }
        let mut unloaded = Vec::new();
        let rows = self.table.order().iter().enumerate();
        for (at, &id) in rows.filter(|(at, id)| selection.has_row(*at, **id)) {
            let Some(row) = self.row(id) else {
                unloaded.push(id);
                continue;
            };
            let mut cells = Vec::with_capacity(columns.len() + 1);
            if numbers {
                cells.push((at + 1).to_string());
            }
            for &column in &columns {
                if !selection.contains(at, id, column) {
                    cells.push(String::new());
                    continue;
                }
                if matches!(row[column], Value::Lob(_)) {
                    return Err(CopyRefused::Partial { row: id, column });
                }
                let value = self.readable(column, row[column].clone());
                // the URL transformer changes the look only
                let shown = self
                    .transforms
                    .get(&column)
                    .filter(|t| t.id != bobr_data::transform::URL)
                    .and_then(|t| t.show(&value, &self.zone));
                let text = shown.or_else(|| {
                    if editable {
                        value.text()
                    } else {
                        self.formats.text(&value)
                    }
                });
                cells.push(field(text.unwrap_or_default(), false));
            }
            lines.push(cells);
        }
        if unloaded.is_empty() {
            let lines: Vec<String> = lines.iter().map(|l| l.join(separator)).collect();
            Ok(lines.join(row_separator))
        } else {
            Err(CopyRefused::Unloaded(unloaded))
        }
    }

    /// The next cell after the cursor whose text matches, row by row and around the end. Looks
    /// at loaded rows only.
    pub fn find(&self, filter: &Filter) -> Option<Place> {
        let visible = self.columns.visible();
        let cells = self.rows() * visible.len();
        let after = self
            .selection
            .as_ref()
            .map_or(0, |s| s.cursor.row * visible.len() + s.cursor.column + 1);
        let mut row = None;
        (0..cells).find_map(|step| {
            let at = (after + step) % cells;
            let place = Place {
                row: at / visible.len(),
                column: at % visible.len(),
            };
            if row.as_ref().is_none_or(|(of, _)| *of != place.row) {
                row = Some((place.row, self.row(self.table.order()[place.row])));
            }
            let column = visible[place.column];
            let value = row.as_ref()?.1.as_ref()?[column].clone();
            let text = self.formats.text(&self.readable(column, value))?;
            filter.matches(&text).then_some(place)
        })
    }

    /// The record view of one row: each visible column with its value.
    pub fn record(&self, row: usize) -> Vec<(&str, Option<String>)> {
        let Some(values) = self.table.order().get(row).and_then(|&id| self.row(id)) else {
            return Vec::new();
        };
        let visible = self.columns.visible();
        visible
            .into_iter()
            .map(|c| {
                let value = self.readable(c, values[c].clone());
                (self.columns.names[c].as_str(), self.formats.text(&value))
            })
            .collect()
    }

    /// The text view of some rows: a table of characters, as the plain text presentation of CE.
    /// Widths count characters, so wide glyphs do not line up.
    pub fn text_view(&self, rows: std::ops::Range<usize>) -> String {
        let visible = self.columns.visible();
        let mut table: Vec<Vec<String>> = vec![
            visible
                .iter()
                .map(|&c| self.columns.names[c].clone())
                .collect(),
        ];
        let order = self.table.order();
        for &id in order
            .get(rows.start..rows.end.min(order.len()))
            .unwrap_or_default()
        {
            let Some(values) = self.row(id) else {
                continue;
            };
            let line = |&c: &usize| {
                let text = self.formats.text(&self.readable(c, values[c].clone()));
                if text.is_none() && !self.formats.text_nulls {
                    return String::new();
                }
                let text = one_line_of(text);
                match text.char_indices().nth(self.formats.text_max) {
                    Some((end, _)) => text[..end].to_owned(),
                    None => text,
                }
            };
            table.push(visible.iter().map(line).collect());
        }
        let widths: Vec<usize> = (0..visible.len())
            .map(|c| {
                table
                    .iter()
                    .map(|r| r[c].chars().count())
                    .max()
                    .unwrap_or(0)
            })
            .collect();
        let line = |cells: &[String]| {
            cells
                .iter()
                .zip(&widths)
                .map(|(cell, width)| format!("{cell:<width$}|"))
                .collect::<String>()
        };
        let mut lines = vec![line(&table[0])];
        lines.push(widths.iter().map(|w| "-".repeat(*w) + "|").collect());
        lines.extend(table[1..].iter().map(|r| line(r)));
        lines.join("\n")
    }
}

/// The text of a cell as one line, for drawing.
pub fn one_line(value: &Value) -> String {
    one_line_of(value.text())
}

/// The same for a text which is already made; `None` is NULL.
pub(super) fn one_line_of(text: Option<String>) -> String {
    match text {
        Some(text) if text.contains(['\n', '\r']) => text.replace(['\n', '\r'], " "),
        Some(text) => text,
        None => NULL_LABEL.to_owned(),
    }
}
