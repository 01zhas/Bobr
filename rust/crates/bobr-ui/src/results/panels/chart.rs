//! The Chart panel: the selected or the loaded rows drawn as lines, bars, areas, a pie or a
//! distribution. Nothing is asked from the database.

use std::collections::HashMap;

use bobr_data::Value;
use gpui_kit::component::{
    ActiveTheme as _, Selectable as _, Sizable as _,
    button::{Button, ButtonVariants as _},
    chart::{AreaChart, BarChart, LineChart, PieChart},
    h_flex, v_flex,
};
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, App, Context, Entity, EntityId, SharedString, Window, div, px};

use super::{Area, Rows, message};
use crate::grid::{Grid, GridView};
use crate::i18n::tr;
use crate::results::ResultsView;

/// More points than this are not drawn: they would be closer than a pixel.
pub const MAX_POINTS: usize = 500;
/// Columns drawn when none are chosen.
const DEFAULT_SERIES: usize = 3;

pub const KINDS: [&str; 5] = ["line", "bar", "area", "pie", "histogram"];
pub const AGGREGATES: [&str; 6] = ["none", "count", "sum", "avg", "min", "max"];

/// What the user chose, kept between starts. Columns are kept by name.
#[derive(Debug, Clone, PartialEq)]
pub struct Choice {
    pub kind: String,
    pub aggregate: String,
    /// The column of the labels; rows are numbered without one.
    pub x: Option<String>,
    /// The drawn columns; the first numeric ones when empty.
    pub y: Vec<String>,
}

impl Default for Choice {
    fn default() -> Self {
        Self {
            kind: KINDS[0].to_owned(),
            aggregate: AGGREGATES[0].to_owned(),
            x: None,
            y: Vec::new(),
        }
    }
}

/// A label and a value for each drawn column, `None` when the cells have no number.
#[derive(Debug, Clone, PartialEq)]
pub struct Point {
    pub label: String,
    pub values: Vec<Option<f64>>,
}

fn number(value: &Value) -> Option<f64> {
    let number = match value {
        Value::Int(n) => *n as f64,
        Value::Float(n) => f64::from(*n),
        Value::Double(n) => *n,
        Value::Decimal(_) => value.text()?.parse().ok()?,
        _ => return None,
    };
    number.is_finite().then_some(number)
}

/// One value of the cells of a group, the NULL ones left out.
fn combine(aggregate: &str, cells: &[Value]) -> Option<f64> {
    if aggregate == "count" {
        let present = cells.iter().filter(|cell| **cell != Value::Null);
        return Some(present.count() as f64);
    }
    let numbers = cells.iter().filter_map(number);
    let count = numbers.clone().count();
    (count > 0).then(|| match aggregate {
        "avg" => numbers.sum::<f64>() / count as f64,
        "min" => numbers.fold(f64::INFINITY, f64::min),
        "max" => numbers.fold(f64::NEG_INFINITY, f64::max),
        // "sum", and the single cell of "none"
        _ => numbers.sum(),
    })
}

/// The points of rows of a label and cells. With an aggregate the rows of one label are one
/// point, in the order the labels were first seen.
pub fn points(aggregate: &str, rows: Vec<(String, Vec<Value>)>) -> Vec<Point> {
    let point = |label, cells: &[Vec<Value>]| Point {
        label,
        values: cells.iter().map(|c| combine(aggregate, c)).collect(),
    };
    if aggregate == "none" {
        let one = |(label, cells): (String, Vec<Value>)| Point {
            label,
            values: cells.iter().map(number).collect(),
        };
        return rows.into_iter().map(one).collect();
    }
    let mut groups: Vec<(String, Vec<Vec<Value>>)> = Vec::new();
    let mut at = HashMap::new();
    for (label, cells) in rows {
        let group = *at.entry(label.clone()).or_insert_with(|| {
            groups.push((label, vec![Vec::new(); cells.len()]));
            groups.len() - 1
        });
        for (column, cell) in groups[group].1.iter_mut().zip(cells) {
            column.push(cell);
        }
    }
    groups
        .into_iter()
        .map(|(label, cells)| point(label, &cells))
        .collect()
}

/// How many numbers fall into each of the equal ranges between the smallest and the largest,
/// their number after the rule of Sturges. Empty without numbers.
pub fn distribution(numbers: &[f64]) -> Vec<(String, f64)> {
    if numbers.is_empty() {
        return Vec::new();
    }
    let low = numbers.iter().copied().fold(f64::INFINITY, f64::min);
    let high = numbers.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    if low == high {
        return vec![(short(low), numbers.len() as f64)];
    }
    let ranges = (numbers.len() as f64).log2().ceil() as usize + 1;
    let step = (high - low) / ranges as f64;
    let mut counts = vec![0.; ranges];
    for number in numbers {
        let at = ((number - low) / step) as usize;
        counts[at.min(ranges - 1)] += 1.;
    }
    counts
        .into_iter()
        .enumerate()
        .map(|(at, count)| (format!("≥ {}", short(low + step * at as f64)), count))
        .collect()
}

fn short(number: f64) -> String {
    let text = format!("{number:.2}");
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}

/// What the points were made from.
#[derive(PartialEq)]
struct Key {
    grid: EntityId,
    revision: u64,
    rows: Option<(usize, usize)>,
    choice: Choice,
}

struct Data {
    /// Names of the drawn columns.
    series: Vec<String>,
    points: Vec<Point>,
    /// Rows of the selection, when the points are of one.
    selected: Option<usize>,
    loaded: usize,
    more: bool,
}

/// The rows of the grid which are drawn: the selected ones when the selection spans several,
/// else all shown.
pub(crate) fn rows_of(grid: &Grid) -> (Vec<bobr_data::RowId>, bool) {
    let selected: Vec<_> = grid
        .selection
        .as_ref()
        .map(|selection| selection.row_ids(&grid.table).collect())
        .unwrap_or_default();
    match selected.len() {
        0 | 1 => (grid.table.order().to_vec(), false),
        _ => (selected, true),
    }
}

fn collect(grid: &Grid, choice: &Choice, more: bool) -> Data {
    let (ids, selection) = rows_of(grid);
    let names = &grid.columns.names;
    let at = |name: &String| names.iter().position(|n| n == name);
    let x = choice.x.as_ref().and_then(at);
    let mut y: Vec<usize> = choice.y.iter().filter_map(at).collect();
    if y.is_empty() {
        let first = ids.first().and_then(|&row| grid.table.row(row));
        y = (first.iter().flatten().enumerate())
            .filter(|(column, value)| Some(*column) != x && number(value).is_some())
            .map(|(column, _)| column)
            .take(DEFAULT_SERIES)
            .collect();
    }
    let rows = ids.iter().enumerate().filter_map(|(at, &id)| {
        let row = grid.table.row(id)?;
        let label = match x {
            Some(x) => row[x].text().unwrap_or_else(|| "NULL".to_owned()),
            None => (at + 1).to_string(),
        };
        Some((label, y.iter().map(|&column| row[column].clone()).collect()))
    });
    Data {
        series: y.iter().map(|&column| names[column].clone()).collect(),
        points: points(&choice.aggregate, rows.collect()),
        selected: selection.then_some(ids.len()),
        loaded: grid.rows(),
        more,
    }
}

pub struct ChartPanel {
    view: Entity<ResultsView>,
    data: Option<(Key, Data)>,
    /// The table of the drawn values, while it is shown.
    values: Option<Option<Entity<GridView>>>,
}

impl ChartPanel {
    pub fn new(view: Entity<ResultsView>) -> Self {
        Self {
            view,
            data: None,
            values: None,
        }
    }
}

fn choose(cx: &mut App, change: impl FnOnce(&mut Choice)) {
    change(&mut cx.default_global::<Area>().chart);
}

/// One chart of one column.
fn draw(kind: &str, at: usize, data: Vec<(SharedString, f64)>, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let colors = [
        theme.chart_1,
        theme.chart_2,
        theme.chart_3,
        theme.chart_4,
        theme.chart_5,
    ];
    let color = colors[at % colors.len()];
    let step = data.len().div_ceil(8).max(1);
    let label = |point: &(SharedString, f64)| point.0.clone();
    let value = |point: &(SharedString, f64)| point.1;
    match kind {
        "line" => LineChart::new(data)
            .id(("line", at))
            .x(label)
            .y(value)
            // a curve would show values which are not there
            .linear()
            .stroke(color)
            .y_axis(true)
            .tick_margin(step)
            .into_any_element(),
        "area" => AreaChart::new(data)
            .id(("area", at))
            .x(label)
            .y(value)
            // a curve would show values which are not there
            .linear()
            .stroke(color)
            .fill(color.opacity(0.3))
            .tick_margin(step)
            .into_any_element(),
        "pie" => {
            // a pie has no negative parts
            let parts: Vec<_> = data.into_iter().filter(|(_, v)| *v > 0.).collect();
            let legend = parts.iter().enumerate().map(|(i, (label, value))| {
                h_flex()
                    .gap_1()
                    .child(div().size(px(8.)).bg(colors[i % colors.len()]))
                    .child(format!("{label}: {}", short(*value)))
            });
            let legend = v_flex()
                .id(("legend", at))
                .max_h_full()
                .overflow_y_scroll()
                .children(legend);
            let shares: Vec<_> = (parts.iter().enumerate())
                .map(|(i, (_, value))| (colors[i % colors.len()], *value as f32))
                .collect();
            h_flex()
                .size_full()
                .gap_2()
                .child(
                    div().flex_1().h_full().child(
                        PieChart::new(shares)
                            .value(|share| share.1)
                            .color(|share| share.0),
                    ),
                )
                .child(legend)
                .into_any_element()
        }
        // bars, also of a distribution
        _ => BarChart::new(data)
            .band(label)
            .value(value)
            .fill(move |_, _, _, _| color)
            .value_axis(true)
            .tick_margin(step)
            .into_any_element(),
    }
}

impl Render for ChartPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let choice = Area::get(cx).chart;
        let Some(view) = self.view.read(cx).grid().cloned() else {
            return message(tr("results.empty"), cx);
        };
        let delegate = view.read(cx).state.read(cx).delegate();
        let grid = &delegate.grid;
        let key = Key {
            grid: view.entity_id(),
            revision: delegate.revision,
            rows: grid
                .selection
                .as_ref()
                .map(|s| (s.anchor().row, s.cursor.row)),
            choice: choice.clone(),
        };
        if self.data.as_ref().is_none_or(|(of, _)| *of != key) {
            self.data = Some((key, collect(grid, &choice, delegate.more)));
            if let Some(shown) = &mut self.values {
                *shown = None;
            }
        }
        let names = grid.columns.names.clone();
        let data = &self.data.as_ref().expect("made above").1;

        let pick = |id: &'static str, items: &[&'static str], chosen: &str| {
            let buttons = items.iter().map(|&item| {
                Button::new(SharedString::from(format!("{id}-{item}")))
                    .ghost()
                    .xsmall()
                    .label(tr(&format!("results.chart.{id}.{item}")))
                    .selected(item == chosen)
                    .on_click(cx.listener(move |_, _, _, cx| {
                        choose(cx, |choice| match id {
                            "kind" => choice.kind = item.to_owned(),
                            _ => choice.aggregate = item.to_owned(),
                        })
                    }))
            });
            h_flex().flex_wrap().children(buttons)
        };
        let kinds = pick("kind", &KINDS, &choice.kind);
        let aggregates = pick("aggregate", &AGGREGATES, &choice.aggregate);
        let labels = names.iter().enumerate().map(|(at, name)| {
            let on = choice.x.as_ref() == Some(name);
            let name = name.clone();
            Button::new(("chart-x", at))
                .ghost()
                .xsmall()
                .label(name.clone())
                .selected(on)
                .on_click(cx.listener(move |_, _, _, cx| {
                    let name = (!on).then(|| name.clone());
                    choose(cx, |choice| choice.x = name)
                }))
        });
        let values = names.iter().enumerate().map(|(at, name)| {
            let on = data.series.contains(name);
            let (name, series) = (name.clone(), data.series.clone());
            Button::new(("chart-y", at))
                .ghost()
                .xsmall()
                .label(name.clone())
                .selected(on)
                .on_click(cx.listener(move |_, _, _, cx| {
                    // the drawn columns become the chosen ones, then this one is switched
                    let mut y = series.clone();
                    match on {
                        true => y.retain(|n| *n != name),
                        false => y.push(name.clone()),
                    }
                    choose(cx, |choice| choice.y = y)
                }))
        });
        let caption = |key| div().text_color(cx.theme().muted_foreground).child(tr(key));
        let columns = v_flex()
            .child(
                h_flex()
                    .flex_wrap()
                    .child(caption("results.chart.x"))
                    .children(labels),
            )
            .child(
                h_flex()
                    .flex_wrap()
                    .child(caption("results.chart.y"))
                    .children(values),
            );

        // what the drawing is of, so that a part is not taken for the whole
        let mut source = match data.selected {
            Some(rows) => format!("{}: {rows}", tr("results.chart.selected")),
            None => format!("{}: {}", tr("results.chart.loaded"), data.loaded),
        };
        if data.more {
            source.push_str(&format!(" · {}", tr("results.chart.partial")));
        }
        if data.points.len() > MAX_POINTS && choice.kind != "histogram" {
            source.push_str(&format!(" · {} {MAX_POINTS}", tr("results.chart.first")));
        }

        let charts: Vec<_> = data
            .series
            .iter()
            .enumerate()
            .filter_map(|(at, name)| {
                let numbers = data.points.iter().filter_map(|p| p.values[at]);
                let drawn: Vec<(SharedString, f64)> = if choice.kind == "histogram" {
                    let numbers: Vec<_> = numbers.collect();
                    let ranges = distribution(&numbers).into_iter();
                    ranges.map(|(label, n)| (label.into(), n)).collect()
                } else {
                    let points = data.points.iter().take(MAX_POINTS);
                    points
                        .filter_map(|p| Some((p.label.clone().into(), p.values[at]?)))
                        .collect()
                };
                (!drawn.is_empty()).then(|| {
                    v_flex()
                        .h(px(220.))
                        .flex_shrink_0()
                        .child(name.clone())
                        .child(
                            div()
                                .flex_1()
                                .min_h_0()
                                .child(draw(&choice.kind, at, drawn, cx)),
                        )
                })
            })
            .collect();
        let empty = charts.is_empty();

        let table = Button::new("chart-values")
            .ghost()
            .xsmall()
            .label(tr("results.chart.values"))
            .selected(self.values.is_some())
            .on_click(cx.listener(|this, _, _, cx| {
                this.values = match this.values {
                    Some(_) => None,
                    None => Some(None),
                };
                cx.notify();
            }));
        let body = if empty {
            message(tr("results.chart.none"), cx)
        } else if let Some(shown) = &mut self.values {
            let grid = shown.get_or_insert_with(|| {
                let x = choice.x.clone().unwrap_or_else(|| "#".to_owned());
                let rows = data.points.iter().map(|point| {
                    let values = point.values.iter();
                    let values = values.map(|v| v.map_or(Value::Null, Value::Double));
                    std::iter::once(Value::Text(point.label.clone()))
                        .chain(values)
                        .collect()
                });
                Rows {
                    columns: std::iter::once(x).chain(data.series.clone()).collect(),
                    rows: rows.collect(),
                }
                .grid(window, cx)
            });
            div().size_full().child(grid.clone()).into_any_element()
        } else {
            v_flex()
                .id("charts")
                .size_full()
                .overflow_y_scroll()
                .gap_2()
                .children(charts)
                .into_any_element()
        };
        v_flex()
            .size_full()
            .p_1()
            .gap_1()
            .child(kinds)
            .child(aggregates)
            .child(columns)
            .child(h_flex().gap_2().child(table).child(source))
            .child(div().flex_1().min_h_0().child(body))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use bobr_data::Value;

    use super::{Point, distribution, points};

    fn rows() -> Vec<(String, Vec<Value>)> {
        [("a", Some(1)), ("b", Some(5)), ("a", Some(3)), ("b", None)]
            .into_iter()
            .map(|(l, n)| (l.to_owned(), vec![n.map_or(Value::Null, Value::Int)]))
            .collect()
    }

    fn point(label: &str, value: f64) -> Point {
        Point {
            label: label.to_owned(),
            values: vec![Some(value)],
        }
    }

    #[test]
    fn rows_of_one_label_become_one_point() {
        assert_eq!(points("sum", rows()), [point("a", 4.), point("b", 5.)]);
        assert_eq!(points("avg", rows()), [point("a", 2.), point("b", 5.)]);
        assert_eq!(points("count", rows()), [point("a", 2.), point("b", 1.)]);
        assert_eq!(points("max", rows()), [point("a", 3.), point("b", 5.)]);
        let plain = points("none", rows());
        assert_eq!(plain.len(), 4);
        assert_eq!(plain[3].values, [None]);
    }

    #[test]
    fn numbers_are_counted_by_range() {
        assert!(distribution(&[]).is_empty());
        assert_eq!(distribution(&[2., 2.]), [("2".to_owned(), 2.)]);
        let ranges = distribution(&[0., 1., 2., 3.]);
        let counts: Vec<_> = ranges.iter().map(|(_, n)| *n).collect();
        assert_eq!(counts, [1., 1., 2.]);
        assert_eq!(counts.iter().sum::<f64>(), 4.);
        assert_eq!(ranges[0].0, "≥ 0");
    }
}
