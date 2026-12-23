//! The Calc panel: functions of the selected cells, `AggregateColumnsPanel` of DBeaver. No query
//! is run.

use std::collections::HashMap;

use bobr_data::{DISTINCT_LIMIT, Distinct, Held, Metric, Profile, Profiler};
use gpui_kit::component::{
    Selectable as _, Sizable as _,
    button::{Button, ButtonVariants as _},
    h_flex, v_flex,
};
use gpui_kit::prelude::*;
use gpui_kit::{ClipboardItem, Context, Entity, EntityId, Window, div, px};

use super::{Area, message};
use crate::grid::{Grid, Place};
use crate::i18n::tr;
use crate::results::ResultsView;

/// Id and key of the label, in the order of DBeaver's `plugin.xml`.
const FUNCTIONS: [(&str, &str); 9] = [
    ("count", "results.calc.count"),
    ("countDistinct", "results.calc.distinct"),
    ("countNulls", "results.calc.nulls"),
    ("sum", "results.calc.sum"),
    ("avg", "results.calc.avg"),
    ("min", "results.calc.min"),
    ("max", "results.calc.max"),
    ("median", "results.calc.median"),
    ("mode", "results.calc.mode"),
];
/// The functions DBeaver starts with.
pub(super) const DEFAULT: [&str; 2] = ["count", "countDistinct"];

/// The results of some cells: a title, empty without grouping by columns, and label with value.
type Groups = Vec<(String, Vec<(String, String)>)>;

/// What the results were computed from.
#[derive(PartialEq)]
struct Key {
    grid: EntityId,
    revision: u64,
    selection: Option<(Place, Place, Vec<usize>)>,
    functions: Vec<String>,
    by_columns: bool,
}

pub struct CalcPanel {
    view: Entity<ResultsView>,
    computed: Option<(Key, Result<Groups, String>)>,
}

impl CalcPanel {
    pub fn new(view: Entity<ResultsView>) -> Self {
        Self {
            view,
            computed: None,
        }
    }
}

fn compute(grid: &Grid, functions: &[String], by_columns: bool) -> Result<Groups, String> {
    let cells = grid.selected_cells();
    let mut groups: Vec<(String, Vec<_>)> = Vec::new();
    let mut at = HashMap::new();
    for cell in cells {
        let title = if by_columns {
            grid.columns.names[cell.1].clone()
        } else {
            String::new()
        };
        let group = *at.entry(by_columns.then_some(cell.1)).or_insert_with(|| {
            groups.push((title, Vec::new()));
            groups.len() - 1
        });
        groups[group].1.push(cell);
    }
    groups
        .into_iter()
        .map(|(title, cells)| {
            // the median and the mode hold values, so they are found only when asked for
            let mut metrics = vec![
                Metric::Distinct,
                Metric::Min,
                Metric::Max,
                Metric::Sum,
                Metric::Average,
            ];
            let asked = |id: &str| functions.iter().any(|function| function == id);
            metrics.extend(asked("median").then_some(Metric::Median));
            metrics.extend(asked("mode").then_some(Metric::Mode));
            let mut profiler = Profiler::new(&metrics, DISTINCT_LIMIT);
            for (row, column) in cells {
                let value = grid
                    .table
                    .row(row)
                    .ok_or_else(|| tr("results.calc.unloaded"))?
                    .swap_remove(column);
                profiler.add(&value).map_err(|error| error.to_string())?;
            }
            let profile = profiler.finish();
            let lines = functions.iter().filter_map(|id| {
                let (_, label) = FUNCTIONS.iter().find(|(known, _)| known == id)?;
                Some((tr(label), result(id, &profile)?))
            });
            Ok((title, lines.collect()))
        })
        .collect()
}

/// `None` when the function has no value to work on, then DBeaver does not show it.
fn result(function: &str, profile: &Profile) -> Option<String> {
    match function {
        "count" => Some(profile.rows.to_string()),
        // NULL is one value more, as in the set of DBeaver
        "countDistinct" => Some(match profile.distinct? {
            Distinct::Exact(n) => (n + u64::from(profile.nulls > 0)).to_string(),
            Distinct::AtLeast(n) => format!("≥ {n}"),
            Distinct::Unknown => "?".to_owned(),
        }),
        "countNulls" => Some(profile.nulls.to_string()),
        "sum" => profile.sum.as_ref()?.text(),
        "avg" => Some(profile.average?.to_string()),
        "min" => profile.min.as_ref()?.text(),
        "max" => profile.max.as_ref()?.text(),
        "median" => held(profile.median.as_ref()?),
        "mode" => held(profile.mode.as_ref()?),
        _ => None,
    }
}

fn held(found: &Held) -> Option<String> {
    match found {
        Held::Value(value) => value.text(),
        Held::TooLarge => Some(tr("results.calc.too_large")),
    }
}

fn copied(groups: &Groups) -> String {
    let mut lines = Vec::new();
    for (title, values) in groups {
        let indent = if title.is_empty() { "" } else { "\t" };
        if !title.is_empty() {
            lines.push(title.clone());
        }
        lines.extend(values.iter().map(|(l, v)| format!("{indent}{l}={v}")));
    }
    lines.join("\n")
}

impl Render for CalcPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let area = Area::get(cx);
        let Some(view) = self.view.read(cx).grid().cloned() else {
            return message(tr("results.empty"), cx);
        };
        let delegate = view.read(cx).state.read(cx).delegate();
        let grid = &delegate.grid;
        let key = Key {
            grid: view.entity_id(),
            revision: delegate.revision,
            selection: grid
                .selection
                .as_ref()
                .map(|s| (s.anchor(), s.cursor, grid.selected_columns())),
            functions: area.functions.clone(),
            by_columns: area.by_columns,
        };
        if self.computed.as_ref().is_none_or(|(of, _)| *of != key) {
            let groups = compute(grid, &area.functions, area.by_columns);
            self.computed = Some((key, groups));
        }
        let groups = &self.computed.as_ref().expect("computed above").1;

        let functions = FUNCTIONS.iter().map(|&(id, label)| {
            let on = area.functions.iter().any(|f| f == id);
            Button::new(id)
                .ghost()
                .xsmall()
                .label(tr(label))
                .selected(on)
                .on_click(cx.listener(move |_, _, _, cx| {
                    let functions = &mut cx.default_global::<Area>().functions;
                    if on {
                        functions.retain(|f| f != id);
                    } else {
                        functions.push(id.to_owned());
                    }
                }))
        });
        let by_columns = Button::new("calc-by-columns")
            .ghost()
            .xsmall()
            .label(tr("results.calc.by_columns"))
            .selected(area.by_columns)
            .on_click(cx.listener(|_, _, _, cx| {
                let area = cx.default_global::<Area>();
                area.by_columns = !area.by_columns;
            }));
        let reset = Button::new("calc-reset")
            .ghost()
            .xsmall()
            .label(tr("results.calc.reset"))
            .on_click(cx.listener(|_, _, _, cx| {
                cx.default_global::<Area>().functions = Area::default().functions;
            }));
        let (lines, copy) = match groups {
            Ok(groups) => {
                let lines = groups.iter().flat_map(|(title, values)| {
                    let title = (!title.is_empty()).then(|| div().child(title.clone()));
                    let values = values.iter().map(|(label, value)| {
                        h_flex()
                            .gap_2()
                            .child(div().w(px(130.)).child(label.clone()))
                            .child(value.clone())
                    });
                    title
                        .into_iter()
                        .chain(values.map(|line| div().child(line)))
                });
                (v_flex().children(lines).into_any_element(), copied(groups))
            }
            Err(error) => (message(error.clone(), cx), String::new()),
        };
        let copy = Button::new("calc-copy")
            .ghost()
            .xsmall()
            .label(tr("results.calc.copy"))
            .on_click(move |_, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(copy.clone()))
            });
        v_flex()
            .id("calc")
            .size_full()
            .overflow_y_scroll()
            .p_1()
            .gap_1()
            .child(h_flex().flex_wrap().children(functions))
            .child(h_flex().child(by_columns).child(reset).child(copy))
            .child(lines)
            .into_any_element()
    }
}
