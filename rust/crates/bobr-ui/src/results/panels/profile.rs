//! The Profile panel: what each column holds, over the selected or the loaded rows, and on
//! request over everything the query returns.

use bobr_data::{DISTINCT_LIMIT, Distinct, Metric, Profile, Profiler, RowId, Value};
use gpui_kit::component::{
    Disableable as _, Selectable as _, Sizable as _,
    button::{Button, ButtonVariants as _},
    h_flex, v_flex,
};
use gpui_kit::prelude::*;
use gpui_kit::{Context, Entity, EntityId, Window, div};

use super::{Area, Rows, chart::rows_of, message};
use crate::grid::{Grid, GridView};
use crate::i18n::tr;
use crate::results::ResultsView;

const ROWS: &str = "profile";

pub const METRICS: [(&str, Metric); 5] = [
    ("distinct", Metric::Distinct),
    ("min", Metric::Min),
    ("max", Metric::Max),
    ("sum", Metric::Sum),
    ("avg", Metric::Average),
];

fn heading(name: &str) -> String {
    tr(&format!("results.profile.{name}"))
}

fn headings(metrics: &[String]) -> Vec<String> {
    let mut names = vec![heading("column"), heading("rows"), heading("nulls")];
    let chosen = METRICS
        .iter()
        .filter(|(id, _)| metrics.iter().any(|m| m == id));
    names.extend(chosen.map(|(id, _)| heading(id)));
    names
}

fn cell(id: &str, profile: &Profile) -> Value {
    let text = |value: Option<String>| value.map_or(Value::Null, Value::Text);
    match id {
        "distinct" => text(profile.distinct.map(|distinct| match distinct {
            Distinct::Exact(n) => n.to_string(),
            Distinct::AtLeast(n) => format!("≥ {n}"),
            Distinct::Unknown => "?".to_owned(),
        })),
        "min" => text(profile.min.as_ref().and_then(Value::text)),
        "max" => text(profile.max.as_ref().and_then(Value::text)),
        "sum" => profile.sum.clone().unwrap_or(Value::Null),
        "avg" => profile.average.map_or(Value::Null, Value::Double),
        _ => Value::Null,
    }
}

/// A row for each of the columns over `rows` of the grid.
fn local(
    grid: &Grid,
    columns: &[usize],
    rows: &[RowId],
    metrics: &[String],
) -> Result<Vec<Vec<Value>>, String> {
    let chosen: Vec<_> = METRICS
        .iter()
        .filter(|(id, _)| metrics.iter().any(|m| m == id))
        .collect();
    let asked: Vec<Metric> = chosen.iter().map(|(_, metric)| *metric).collect();
    let mut profilers: Vec<_> = columns
        .iter()
        .map(|_| Profiler::new(&asked, DISTINCT_LIMIT / columns.len().max(1)))
        .collect();
    for &id in rows {
        let row = grid
            .table
            .row(id)
            .ok_or_else(|| tr("results.calc.unloaded"))?;
        for (profiler, &column) in profilers.iter_mut().zip(columns) {
            profiler.add(&row[column]).map_err(|e| e.to_string())?;
        }
    }
    let rows = profilers
        .into_iter()
        .zip(columns)
        .map(|(profiler, &column)| {
            let profile = profiler.finish();
            let mut row = vec![
                Value::Text(grid.columns.names[column].clone()),
                Value::Text(profile.rows.to_string()),
                Value::Text(profile.nulls.to_string()),
            ];
            row.extend(chosen.iter().map(|(id, _)| cell(id, &profile)));
            row
        });
    Ok(rows.collect())
}

fn quoted(name: &str, quote: char) -> String {
    format!(
        "{quote}{}{quote}",
        name.replace(quote, &quote.to_string().repeat(2))
    )
}

/// The query which profiles everything `sql` returns, for columns of a name and a type of
/// PostgreSQL. A metric which the type does not have is NULL. `headings` as of [`headings`].
pub(super) fn query(
    sql: &str,
    columns: &[(String, String)],
    metrics: &[String],
    headings: &[String],
) -> String {
    let selects: Vec<String> = columns
        .iter()
        .map(|(name, kind)| {
            let column = quoted(name, '"');
            let number = matches!(
                kind.as_str(),
                "int2" | "int4" | "int8" | "numeric" | "float4" | "float8" | "money" | "oid"
            );
            let ordered = number
                || kind.starts_with("time")
                || matches!(
                    kind.as_str(),
                    "text" | "varchar" | "bpchar" | "date" | "interval"
                );
            let mut select = vec![
                format!("{}::text", quoted(name, '\'')),
                "count(*)".to_owned(),
                format!("count(*) - count({column})"),
            ];
            let chosen = METRICS
                .iter()
                .filter(|(id, _)| metrics.iter().any(|m| m == id));
            select.extend(chosen.map(|(id, metric)| match metric {
                // every type has a text form, not every type can be compared
                Metric::Distinct => format!("count(DISTINCT {column}::text)"),
                Metric::Min | Metric::Max if ordered => format!("{id}({column})::text"),
                Metric::Sum | Metric::Average if number => format!("{id}({column})::text"),
                _ => "NULL::text".to_owned(),
            }));
            let select: Vec<_> = select
                .into_iter()
                .zip(headings)
                .map(|(value, heading)| format!("{value} AS {}", quoted(heading, '"')))
                .collect();
            format!("SELECT {}\nFROM bobr_profile", select.join(", "))
        })
        .collect();
    // read once, however many columns; the bracket on its own line keeps a final comment off it
    format!(
        "WITH bobr_profile AS MATERIALIZED (\n{}\n)\n{}",
        sql.trim_end().trim_end_matches(';'),
        selects.join("\nUNION ALL\n")
    )
}

/// What the local results were computed from.
#[derive(PartialEq)]
struct Key {
    grid: EntityId,
    revision: u64,
    selection: Option<(usize, usize, Vec<usize>)>,
    metrics: Vec<String>,
}

pub struct ProfilePanel {
    view: Entity<ResultsView>,
    computed: Option<(Key, Result<Entity<GridView>, String>)>,
    /// The query over the whole source and the result it was made from.
    asked: Option<(u64, String)>,
    shown: Option<(String, Entity<GridView>)>,
}

impl ProfilePanel {
    pub fn new(view: Entity<ResultsView>) -> Self {
        Self {
            view,
            computed: None,
            asked: None,
            shown: None,
        }
    }
}

impl Render for ProfilePanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let metrics = Area::get(cx).metrics;
        let results = self.view.read(cx);
        let (serial, source) = (results.serial(), results.source().map(str::to_owned));
        let types = results.types().to_vec();
        let Some(view) = results.grid().cloned() else {
            return message(tr("results.empty"), cx);
        };
        let delegate = view.read(cx).state.read(cx).delegate();
        let grid = &delegate.grid;
        let more = delegate.more;
        let mut columns = grid.selected_columns();
        if columns.is_empty() {
            columns = (0..grid.columns.names.len()).collect();
        }
        let (rows, selection) = rows_of(grid);
        let key = Key {
            grid: view.entity_id(),
            revision: delegate.revision,
            selection: grid
                .selection
                .as_ref()
                .map(|s| (s.anchor().row, s.cursor.row, grid.selected_columns())),
            metrics: metrics.clone(),
        };
        let named: Vec<(String, String)> = columns
            .iter()
            .map(|&at| {
                let kind = types.get(at).cloned().unwrap_or_default();
                (grid.columns.names[at].clone(), kind)
            })
            .collect();
        let headings = headings(&metrics);
        if self.computed.as_ref().is_none_or(|(of, _)| *of != key) {
            let computed = local(grid, &columns, &rows, &metrics).map(|values| {
                let answer = Rows {
                    columns: headings.clone(),
                    rows: values,
                };
                answer.grid(window, cx)
            });
            self.computed = Some((key, computed));
        }
        let mut of = match selection {
            true => format!("{}: {}", tr("results.chart.selected"), rows.len()),
            false => format!("{}: {}", tr("results.chart.loaded"), rows.len()),
        };
        if more {
            of.push_str(&format!(" · {}", tr("results.chart.partial")));
        }

        let choices = METRICS.map(|(id, _)| {
            let on = metrics.iter().any(|m| m == id);
            Button::new(id)
                .ghost()
                .xsmall()
                .label(heading(id))
                .selected(on)
                .on_click(cx.listener(move |_, _, _, cx| {
                    let metrics = &mut cx.default_global::<Area>().metrics;
                    match on {
                        true => metrics.retain(|m| m != id),
                        false => metrics.push(id.to_owned()),
                    }
                }))
        });
        let asked = metrics.clone();
        let run = Button::new("profile-source")
            .xsmall()
            .label(tr("results.profile.run"))
            .disabled(source.is_none())
            .on_click(cx.listener(move |this, _, _, cx| {
                if let Some(sql) = &source {
                    let text = query(sql, &named, &asked, &headings);
                    this.view.update(cx, |view, _| view.forget_side(ROWS));
                    this.asked = Some((serial, text));
                    cx.notify();
                }
            }));
        let table = match &self.computed.as_ref().expect("computed above").1 {
            Ok(grid) => div().size_full().child(grid.clone()).into_any_element(),
            Err(error) => message(error.clone(), cx),
        };
        let whole = self.asked.clone().filter(|(of, _)| *of == serial);
        let whole = whole.map(|(_, sql)| {
            let answer = self
                .view
                .update(cx, |view, cx| view.side(ROWS, sql.clone(), cx));
            let body = match answer {
                None => message(tr("results.panel.reading"), cx),
                Some(Err(error)) => message(error, cx),
                Some(Ok(rows)) => {
                    if self.shown.as_ref().is_none_or(|(of, _)| *of != sql) {
                        self.shown = Some((sql, rows.grid(window, cx)));
                    }
                    let shown = self.shown.as_ref().expect("made above").1.clone();
                    div().size_full().child(shown).into_any_element()
                }
            };
            v_flex()
                .flex_1()
                .min_h_0()
                .child(tr("results.profile.whole"))
                .child(div().flex_1().min_h_0().child(body))
        });
        v_flex()
            .size_full()
            .p_1()
            .gap_1()
            .child(h_flex().flex_wrap().children(choices))
            .child(h_flex().gap_2().child(run).child(of))
            .child(div().flex_1().min_h_0().child(table))
            .children(whole)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_query_over_the_whole_source() {
        let columns = [
            ("n".to_owned(), "int4".to_owned()),
            ("o'j".to_owned(), "json".to_owned()),
        ];
        let metrics = ["min".to_owned(), "sum".to_owned()];
        let headings = ["c", "r", "u", "min", "sum"].map(str::to_owned);
        assert_eq!(
            super::query("select * from t;", &columns, &metrics, &headings),
            "WITH bobr_profile AS MATERIALIZED (\nselect * from t\n)\n\
             SELECT 'n'::text AS \"c\", count(*) AS \"r\", count(*) - count(\"n\") AS \"u\", \
             min(\"n\")::text AS \"min\", sum(\"n\")::text AS \"sum\"\nFROM bobr_profile\n\
             UNION ALL\n\
             SELECT 'o''j'::text AS \"c\", count(*) AS \"r\", count(*) - count(\"o'j\") AS \"u\", \
             NULL::text AS \"min\", NULL::text AS \"sum\"\nFROM bobr_profile"
        );
    }
}
