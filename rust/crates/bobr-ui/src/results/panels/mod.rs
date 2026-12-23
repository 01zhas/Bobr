//! The panels on the right of a result: Value, Calc, Metadata, References and Grouping, as in the
//! result viewer of DBeaver CE.
//!
//! A panel is a view which reads its [`ResultsView`] when it is drawn, so only an open panel of the
//! result on screen does any work. What needs the database is asked with [`SideQuery`].
//! Which panels are open and how wide the area is are one setting for all results.
//! [`register`] adds a panel of an extension.

mod calc;
pub mod chart;
mod dictionary;
mod grouping;
mod metadata;
mod profile;
mod references;

use bobr_data::{Table, Value};
use gpui_kit::component::{
    ActiveTheme as _, IconName, Selectable as _, Sizable as _,
    button::{Button, ButtonVariants as _},
    h_flex, v_flex,
};
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, AnyView, App, Context, Entity, Global, SharedString, Window, div};
use serde_json::{Value as Json, json};

use super::ResultsView;
use crate::components::icon;
use crate::gis::panel::SpatialPanel;
use crate::grid::{Grid, GridView};
use crate::i18n::tr;
use crate::layout::value::ValuePanel;

pub const DEFAULT_WIDTH: f32 = 320.;

pub struct Spec {
    /// Written into the layout file.
    pub id: &'static str,
    /// Key of the string catalog.
    pub title: &'static str,
    pub icon: &'static str,
    pub new: fn(Entity<ResultsView>, &mut Window, &mut App) -> AnyView,
}

struct Registry(Vec<Spec>);

impl Global for Registry {}

impl Default for Registry {
    fn default() -> Self {
        let spec = |id, title, icon, new| Spec {
            id,
            title,
            icon,
            new,
        };
        Self(vec![
            spec("value", "panel.value", "panel_value", |_, window, cx| {
                cx.new(|cx| ValuePanel::new(window, cx)).into()
            }),
            spec(
                "calc",
                "results.panel.calc",
                "panel_aggregate",
                |view, _, cx| cx.new(|_| calc::CalcPanel::new(view)).into(),
            ),
            spec(
                "metadata",
                "results.panel.metadata",
                "panel_metadata",
                |view, window, cx| {
                    cx.new(|cx| metadata::MetadataPanel::new(view, window, cx))
                        .into()
                },
            ),
            spec(
                "references",
                "results.panel.references",
                "panel_references",
                |view, _, cx| cx.new(|_| references::ReferencesPanel::new(view)).into(),
            ),
            spec(
                "dictionary",
                "results.panel.dictionary",
                "panel_references",
                |view, window, cx| {
                    cx.new(|cx| dictionary::DictionaryPanel::new(view, window, cx))
                        .into()
                },
            ),
            spec(
                "grouping",
                "results.panel.grouping",
                "panel_grouping",
                |view, window, cx| {
                    cx.new(|cx| grouping::GroupingPanel::new(view, window, cx))
                        .into()
                },
            ),
            spec(
                "profile",
                "results.panel.profile",
                "panel_profile",
                |view, _, cx| cx.new(|_| profile::ProfilePanel::new(view)).into(),
            ),
            spec(
                "chart",
                "results.panel.chart",
                "panel_chart",
                |view, _, cx| cx.new(|_| chart::ChartPanel::new(view)).into(),
            ),
            spec(
                "spatial",
                "results.panel.spatial",
                "panel_spatial",
                |view, window, cx| cx.new(|cx| SpatialPanel::new(view, window, cx)).into(),
            ),
        ])
    }
}

pub fn register(spec: Spec, cx: &mut App) {
    cx.default_global::<Registry>().0.push(spec);
}

/// What is kept between starts.
#[derive(Debug, Clone, PartialEq)]
pub struct Area {
    /// Ids of the panels which have a tab, in the order they were opened.
    pub open: Vec<String>,
    pub active: Option<String>,
    pub width: f32,
    /// Ids of the functions of the Calc panel.
    pub functions: Vec<String>,
    pub by_columns: bool,
    /// Ids of the metrics of the Profile panel.
    pub metrics: Vec<String>,
    pub chart: chart::Choice,
    pub spatial: crate::gis::panel::Choice,
}

impl Global for Area {}

impl Default for Area {
    fn default() -> Self {
        Self {
            open: Vec::new(),
            active: None,
            width: DEFAULT_WIDTH,
            functions: calc::DEFAULT.iter().map(|id| (*id).to_owned()).collect(),
            by_columns: false,
            metrics: profile::METRICS
                .iter()
                .map(|(id, _)| (*id).to_owned())
                .collect(),
            chart: chart::Choice::default(),
            spatial: Default::default(),
        }
    }
}

impl Area {
    pub fn get(cx: &App) -> Self {
        cx.try_global::<Self>().cloned().unwrap_or_default()
    }

    /// Opens a panel and shows it, or closes it when it is the one shown.
    pub fn toggle(id: &str, cx: &mut App) {
        let area = cx.default_global::<Self>();
        if area.active.as_deref() == Some(id) {
            return Self::close(id, cx);
        }
        if !area.open.iter().any(|open| open == id) {
            area.open.push(id.to_owned());
        }
        area.active = Some(id.to_owned());
    }

    pub fn close(id: &str, cx: &mut App) {
        let area = cx.default_global::<Self>();
        area.open.retain(|open| open != id);
        if area.active.as_deref() == Some(id) {
            area.active = area.open.last().cloned();
        }
    }

    pub fn to_json(&self) -> Json {
        json!({
            "open": self.open,
            "active": self.active,
            "width": self.width,
            "functions": self.functions,
            "byColumns": self.by_columns,
            "metrics": self.metrics,
            "spatial": {
                "tiles": self.spatial.tiles,
                "srid": self.spatial.srid,
                "flip": self.spatial.flip,
                "labels": self.spatial.labels,
            },
            "chart": {
                "kind": self.chart.kind,
                "aggregate": self.chart.aggregate,
                "x": self.chart.x,
                "y": self.chart.y,
            },
        })
    }

    pub fn from_json(value: &Json) -> Self {
        let default = Self::default();
        let texts = |value: &Json| {
            value.as_array().map(|items| {
                let texts = items.iter().filter_map(Json::as_str);
                texts.map(str::to_owned).collect::<Vec<_>>()
            })
        };
        let open = texts(&value["open"]).unwrap_or_default();
        let active = value["active"].as_str().map(str::to_owned);
        Self {
            active: active.filter(|id| open.contains(id)),
            open,
            width: value["width"]
                .as_f64()
                .filter(|width| (100.0..=4000.0).contains(width))
                .map_or(default.width, |width| width as f32),
            functions: texts(&value["functions"]).unwrap_or(default.functions),
            by_columns: value["byColumns"].as_bool().unwrap_or(false),
            metrics: texts(&value["metrics"]).unwrap_or(default.metrics),
            spatial: {
                let spatial = &value["spatial"];
                let text = |key: &str| spatial[key].as_str().map(str::to_owned);
                crate::gis::panel::Choice {
                    tiles: text("tiles"),
                    srid: spatial["srid"].as_i64().and_then(|s| i32::try_from(s).ok()),
                    flip: spatial["flip"].as_bool().unwrap_or(false),
                    labels: text("labels"),
                }
            },
            chart: {
                let chart = &value["chart"];
                let known = |key: &str, known: &[&str], default: String| {
                    let value = chart[key].as_str().filter(|v| known.contains(v));
                    value.map_or(default, str::to_owned)
                };
                chart::Choice {
                    kind: known("kind", &chart::KINDS, default.chart.kind),
                    aggregate: known("aggregate", &chart::AGGREGATES, default.chart.aggregate),
                    x: chart["x"].as_str().map(str::to_owned),
                    y: texts(&chart["y"]).unwrap_or_default(),
                }
            },
        }
    }
}

/// The rows which a query of a panel brought.
#[derive(Debug, Clone, Default)]
pub struct Rows {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<Value>>,
}

impl Rows {
    /// A grid of them which is only read.
    fn grid(&self, window: &mut Window, cx: &mut App) -> Entity<GridView> {
        let mut table = Table::new(self.columns.len(), usize::MAX);
        // the rows have the columns of their query
        _ = table.append(self.rows.clone());
        table.finish();
        let grid = Grid::new(table, self.columns.clone());
        cx.new(|cx| GridView::new(grid, window, cx))
    }
}

/// A query of a panel and, once it came, its answer.
#[derive(Debug, Clone)]
pub struct SideQuery {
    pub sql: String,
    pub answer: Option<Result<Rows, String>>,
}

pub(crate) fn message(text: String, cx: &App) -> AnyElement {
    div()
        .p_2()
        .text_color(cx.theme().muted_foreground)
        .child(text)
        .into_any_element()
}

/// The buttons which open the panels, down the right edge of the result.
pub(super) fn strip(cx: &mut Context<ResultsView>) -> impl IntoElement + use<> {
    let area = Area::get(cx);
    let buttons: Vec<_> = cx
        .default_global::<Registry>()
        .0
        .iter()
        .map(|spec| (spec.id, spec.title, spec.icon))
        .collect();
    let buttons = buttons.into_iter().map(|(id, title, image)| {
        Button::new(id)
            .ghost()
            .xsmall()
            .child(icon(image))
            .tooltip(tr(title))
            .selected(area.open.iter().any(|open| open == id))
            .on_click(cx.listener(move |_, _, _, cx| Area::toggle(id, cx)))
    });
    v_flex()
        .p_1()
        .gap_1()
        .border_l_1()
        .border_color(cx.theme().border)
        .children(buttons)
}

/// The tabs of the open panels and the one which is shown. `None` when no panel is open.
pub(super) fn area(
    view: &mut ResultsView,
    window: &mut Window,
    cx: &mut Context<ResultsView>,
) -> Option<AnyElement> {
    let area = Area::get(cx);
    let active = area.active.clone()?;
    let this = cx.entity();
    let registry = cx.default_global::<Registry>();
    let specs: Vec<_> = area
        .open
        .iter()
        .filter_map(|id| registry.0.iter().find(|spec| spec.id == id))
        .map(|spec| (spec.id, spec.title, spec.new))
        .collect();
    let (id, _, new) = *specs.iter().find(|(id, ..)| *id == active)?;
    let shown = view
        .panels
        .entry(id)
        .or_insert_with(|| new(this, window, cx))
        .clone();
    let tabs = specs.iter().map(|&(id, title, _)| {
        h_flex()
            .child(
                Button::new(SharedString::from(format!("tab-{id}")))
                    .ghost()
                    .xsmall()
                    .label(tr(title))
                    .selected(id == active)
                    .on_click(cx.listener(move |_, _, _, cx| {
                        cx.default_global::<Area>().active = Some(id.to_owned());
                    })),
            )
            .child(
                Button::new(SharedString::from(format!("close-{id}")))
                    .ghost()
                    .xsmall()
                    .icon(IconName::Close)
                    .tooltip(tr("results.panel.close"))
                    .on_click(cx.listener(move |_, _, _, cx| Area::close(id, cx))),
            )
    });
    Some(
        v_flex()
            .size_full()
            .child(h_flex().id("panel-tabs").flex_wrap().p_1().children(tabs))
            .child(div().flex_1().min_h_0().child(shown))
            .into_any_element(),
    )
}
