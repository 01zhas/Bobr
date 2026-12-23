//! The tab of the dashboards of a connection. It reads while it is open, no longer.

use std::collections::HashMap;
use std::time::Instant;

use gpui_kit::component::{
    ActiveTheme as _, Selectable as _, Sizable as _,
    button::{Button, ButtonVariants as _},
    chart::{AreaChart, BarChart, PieChart},
    dock::{BasePanel, Panel, PanelEvent, panel_handle, register_panel},
    h_flex,
    input::{Input, InputState},
    v_flex,
};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Context, Entity, EventEmitter, FocusHandle, Focusable, SharedString, Task,
    Window, div, px,
};

use super::{Choice, Item, KINDS, PERIOD, Series, pairs_query};
use crate::erd::view::Load;
use crate::i18n::tr;

/// Written into the layout file. A restored tab is empty: there is no connection yet.
pub const PANEL: &str = "dashboard";

pub(crate) fn register(cx: &mut App) {
    register_panel(cx, PANEL, |_, _, cx| {
        panel_handle(cx.new(DashboardPanel::empty))
    });
}

struct Form {
    title: Entity<InputState>,
    sql: Entity<InputState>,
    delta: bool,
}

pub struct DashboardPanel {
    /// The connection the tab is of, `None` for a restored one.
    generation: Option<u64>,
    series: HashMap<String, Series>,
    paused: bool,
    form: Option<Form>,
    focus: FocusHandle,
    /// Reads until the tab is dropped.
    _reading: Option<Task<()>>,
}

impl DashboardPanel {
    fn empty(cx: &mut Context<Self>) -> Self {
        Self {
            generation: None,
            series: HashMap::new(),
            paused: false,
            form: None,
            focus: cx.focus_handle(),
            _reading: None,
        }
    }

    pub fn new(load: Load, generation: u64, cx: &mut Context<Self>) -> Self {
        let start = Instant::now();
        let reading = cx.spawn(async move |this, cx| {
            loop {
                let Ok(items) = this.update(cx, |this, cx| match this.paused {
                    true => Vec::new(),
                    false => Choice::get(cx).shown(),
                }) else {
                    return;
                };
                // one after another, so that a slow server is not asked again before it answered
                for item in items {
                    let (load, sql) = (load.clone(), pairs_query(&item.sql));
                    let answer = cx.background_spawn(async move { load(&sql) }).await;
                    let at = start.elapsed();
                    let taken = this.update(cx, |this, cx| {
                        let series = this.series.entry(item.id.clone()).or_default();
                        series.take(item.delta, at, answer);
                        cx.notify();
                    });
                    if taken.is_err() {
                        return;
                    }
                }
                cx.background_executor().timer(PERIOD).await;
            }
        });
        Self {
            generation: Some(generation),
            _reading: Some(reading),
            ..Self::empty(cx)
        }
    }

    pub fn generation(&self) -> Option<u64> {
        self.generation
    }

    pub fn series(&self, id: &str) -> Option<&Series> {
        self.series.get(id)
    }

    /// Adds a dashboard of the user, in place of one of the same title.
    pub fn add(&mut self, item: Item, cx: &mut Context<Self>) {
        if item.id.is_empty() || item.sql.trim().is_empty() {
            return;
        }
        let choice = cx.default_global::<Choice>();
        choice.custom.retain(|other| other.id != item.id);
        self.series.remove(&item.id);
        choice.custom.push(item);
        self.form = None;
        cx.notify();
    }

    fn card(&self, item: &Item, standard: bool, cx: &mut Context<Self>) -> AnyElement {
        let choice = Choice::get(cx);
        let kind = choice.kind(&item.id).to_owned();
        let title = match standard {
            true => tr(&item.id),
            false => item.id.clone(),
        };
        let series = self.series.get(&item.id).cloned().unwrap_or_default();
        let kinds = KINDS.iter().map(|&other| {
            let id = item.id.clone();
            Button::new(SharedString::from(format!("{id}-{other}")))
                .ghost()
                .xsmall()
                .label(tr(&format!("results.chart.kind.{other}")))
                .selected(other == kind)
                .on_click(cx.listener(move |_, _, _, cx| {
                    cx.default_global::<Choice>().set_kind(&id, other);
                    cx.notify();
                }))
        });
        let id = item.id.clone();
        let close = Button::new(SharedString::from(format!("{id}-remove")))
            .ghost()
            .xsmall()
            .label(tr(match standard {
                true => "dashboard.hide",
                false => "dashboard.remove",
            }))
            .on_click(cx.listener(move |_, _, _, cx| {
                let choice = cx.default_global::<Choice>();
                match standard {
                    true => choice.hidden.push(id.clone()),
                    false => choice.custom.retain(|item| item.id != id),
                }
                cx.notify();
            }));
        let theme = cx.theme();
        // the series of one drawing are told apart by hue, not by shade
        let colors = [
            theme.blue,
            theme.green,
            theme.red,
            theme.yellow,
            theme.magenta,
        ];
        let latest = series.points.back().map(|(_, values)| values.clone());
        let legend = series.names.iter().enumerate().map(|(at, name)| {
            let value = latest.as_ref().map(|values| values[at]);
            let value =
                value.map_or_else(String::new, |v| format!("{}", (v * 100.).round() / 100.));
            h_flex()
                .gap_1()
                .child(div().size(px(8.)).bg(colors[at % colors.len()]))
                .child(format!("{name}: {value}"))
        });
        let legend = h_flex().flex_wrap().gap_2().children(legend);
        let note = match &series.error {
            // the drawing is of what was read before
            Some(error) => Some(format!("{}: {error}", tr("dashboard.stale"))),
            None if self.paused => Some(tr("dashboard.paused")),
            None if series.points.is_empty() => Some(tr("results.panel.reading")),
            None => None,
        };
        let data: Vec<(SharedString, Vec<f64>)> = series
            .points
            .iter()
            .map(|(second, values)| (format!("{second}s").into(), values.clone()))
            .collect();
        let step = data.len().div_ceil(6).max(1);
        let lines = 0..series.names.len();
        let chart = match (data.is_empty(), kind.as_str()) {
            (true, _) => div().into_any_element(),
            (false, "bar" | "pie") => {
                let now: Vec<(SharedString, f64, usize)> = series
                    .names
                    .iter()
                    .zip(latest.clone().unwrap_or_default())
                    .enumerate()
                    .map(|(at, (name, value))| (name.clone().into(), value, at))
                    .collect();
                match kind.as_str() {
                    "bar" => BarChart::new(now)
                        .band(|bar| bar.0.clone())
                        .value(|bar| bar.1)
                        .fill(move |bar, _, _, _| colors[bar.2 % colors.len()])
                        .value_axis(true)
                        .into_any_element(),
                    _ => PieChart::new(now)
                        .value(|part| part.1 as f32)
                        .color(move |part| colors[part.2 % colors.len()])
                        .into_any_element(),
                }
            }
            // lines and areas: a `LineChart` draws one series only
            (false, kind) => {
                let filled = if kind == "area" { 0.2 } else { 0. };
                let chart = AreaChart::new(data)
                    .id(SharedString::from(item.id.clone()))
                    .x(|point| point.0.clone())
                    .y_axis(true)
                    .tick_margin(step);
                lines
                    .fold(chart, |chart, at| {
                        let color = colors[at % colors.len()];
                        chart
                            .y(move |point| point.1[at])
                            .stroke(color)
                            .fill(color.opacity(filled))
                            .linear()
                    })
                    .into_any_element()
            }
        };
        v_flex()
            .w(px(460.))
            .h(px(280.))
            .p_2()
            .gap_1()
            .border_1()
            .border_color(cx.theme().border)
            .child(h_flex().gap_2().child(title).children(kinds).child(close))
            .children(note.map(|note| div().text_color(cx.theme().muted_foreground).child(note)))
            .child(div().flex_1().min_h_0().child(chart))
            .child(legend)
            .into_any_element()
    }
}

impl BasePanel for DashboardPanel {
    fn panel_name(&self) -> &'static str {
        PANEL
    }
}

impl Panel for DashboardPanel {
    fn title(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        tr("dashboard.title")
    }
}

impl EventEmitter<PanelEvent> for DashboardPanel {}

impl Focusable for DashboardPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for DashboardPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let root = div().track_focus(&self.focus).size_full();
        if self.generation.is_none() {
            return root.p_2().child(tr("objects.disconnected"));
        }
        let choice = Choice::get(cx);
        let pause = Button::new("dashboard-pause")
            .xsmall()
            .label(tr("dashboard.pause"))
            .selected(self.paused)
            .on_click(cx.listener(|this, _, _, cx| {
                this.paused = !this.paused;
                cx.notify();
            }));
        let new = Button::new("dashboard-new")
            .xsmall()
            .label(tr("dashboard.new"))
            .selected(self.form.is_some())
            .on_click(cx.listener(|this, _, window, cx| {
                let mut field = |key: &str| {
                    let hint = tr(key);
                    cx.new(|cx| InputState::new(window, cx).placeholder(hint))
                };
                this.form = match this.form {
                    Some(_) => None,
                    None => Some(Form {
                        title: field("dashboard.name"),
                        sql: field("dashboard.query"),
                        delta: false,
                    }),
                };
                cx.notify();
            }));
        // the standard ones which were hidden can be shown again
        let hidden = choice.hidden.iter().map(|id| {
            let id = id.clone();
            Button::new(SharedString::from(format!("show-{id}")))
                .ghost()
                .xsmall()
                .label(format!("+ {}", tr(&id)))
                .on_click(cx.listener(move |_, _, _, cx| {
                    cx.default_global::<Choice>().hidden.retain(|h| *h != id);
                    cx.notify();
                }))
        });
        let tools = h_flex()
            .flex_wrap()
            .gap_2()
            .child(pause)
            .child(new)
            .children(hidden);
        let form = self.form.as_ref().map(|form| {
            let delta = Button::new("dashboard-delta")
                .xsmall()
                .label(tr("dashboard.delta"))
                .selected(form.delta)
                .on_click(cx.listener(|this, _, _, cx| {
                    if let Some(form) = &mut this.form {
                        form.delta = !form.delta;
                        cx.notify();
                    }
                }));
            let add = Button::new("dashboard-add")
                .xsmall()
                .primary()
                .label(tr("dashboard.add"))
                .on_click(cx.listener(|this, _, _, cx| {
                    if let Some(form) = &this.form {
                        let item = Item {
                            id: form.title.read(cx).value().trim().to_owned(),
                            sql: form.sql.read(cx).value().to_string(),
                            delta: form.delta,
                        };
                        this.add(item, cx);
                    }
                }));
            h_flex()
                .gap_2()
                .child(div().w(px(180.)).child(Input::new(&form.title).xsmall()))
                .child(div().flex_1().child(Input::new(&form.sql).xsmall()))
                .child(delta)
                .child(add)
        });
        let standard = super::standard().map(|item| item.id);
        let cards: Vec<_> = choice
            .shown()
            .iter()
            .map(|item| self.card(item, standard.contains(&item.id), cx))
            .collect();
        root.child(
            v_flex()
                .size_full()
                .p_2()
                .gap_2()
                .child(tools)
                .children(form)
                .child(
                    div()
                        .id("dashboard-cards")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .child(h_flex().flex_wrap().items_start().gap_2().children(cards)),
                ),
        )
    }
}
