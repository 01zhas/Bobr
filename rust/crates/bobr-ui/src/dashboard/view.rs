//! The tab of the dashboards of a connection. It reads while it is open, no longer.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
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

use super::{Choice, EXTENSION, Item, KINDS, PERIODS, POINTS, Series, Sets, UNITS, written};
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
    rows: bool,
    unit: usize,
}

/// Where the set of a tab is kept.
#[derive(Debug, Clone, PartialEq)]
pub enum Place {
    /// The set of a connection, `project/connection`, in the layout file.
    Connection(String),
    /// A saved set, written back on each change.
    File(PathBuf),
}

/// The text of a saved set: the connection it is of and the choice.
pub fn file_text(connection: &str, choice: &Choice) -> String {
    let mut value = choice.to_json();
    value["connection"] = connection.into();
    format!("{value:#}\n")
}

/// The connection and the set of a saved file.
pub fn read_file(path: &Path) -> Result<(String, Choice), String> {
    let text = std::fs::read_to_string(path).map_err(|error| error.to_string())?;
    let value: serde_json::Value =
        serde_json::from_str(&text).map_err(|error| error.to_string())?;
    let connection = value["connection"]
        .as_str()
        .ok_or_else(|| tr("dashboard.no_connection"))?;
    Ok((connection.to_owned(), Choice::from_json(&value)))
}

pub struct DashboardPanel {
    /// The connection the tab is of, `None` for a restored one.
    generation: Option<u64>,
    series: HashMap<String, Series>,
    paused: bool,
    form: Option<Form>,
    place: Place,
    /// The set of [`Place::File`].
    saved: Choice,
    /// The folder of the project for saved sets and the id of the connection.
    folder: Option<(PathBuf, String)>,
    /// The name of the set which is being saved.
    name: Option<Entity<InputState>>,
    /// The only card shown, over the whole tab.
    full: Option<String>,
    error: Option<String>,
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
            place: Place::Connection(String::new()),
            saved: Choice::default(),
            folder: None,
            name: None,
            full: None,
            error: None,
            focus: cx.focus_handle(),
            _reading: None,
        }
    }

    pub fn new(load: Load, generation: u64, place: Place, cx: &mut Context<Self>) -> Self {
        let start = Instant::now();
        let reading = cx.spawn(async move |this, cx| {
            loop {
                let Ok((items, period, points)) = this.update(cx, |this, cx| {
                    let choice = this.choice(cx);
                    let items = match this.paused {
                        true => Vec::new(),
                        false => choice.shown(),
                    };
                    (items, choice.period(), choice.points())
                }) else {
                    return;
                };
                // one after another, so that a slow server is not asked again before it answered
                for item in items {
                    let (load, sql) = (load.clone(), item.query());
                    let answer = cx.background_spawn(async move { load(&sql) }).await;
                    let at = start.elapsed();
                    let taken = this.update(cx, |this, cx| {
                        let series = this.series.entry(item.id.clone()).or_default();
                        series.take(item.delta, points, at, answer);
                        cx.notify();
                    });
                    if taken.is_err() {
                        return;
                    }
                }
                cx.background_executor().timer(period).await;
            }
        });
        let (saved, error) = match &place {
            Place::File(path) => match read_file(path) {
                Ok((_, choice)) => (choice, None),
                Err(error) => (Choice::default(), Some(error)),
            },
            Place::Connection(_) => (Choice::default(), None),
        };
        Self {
            generation: Some(generation),
            _reading: Some(reading),
            place,
            saved,
            error,
            ..Self::empty(cx)
        }
    }

    pub fn place(&self) -> &Place {
        &self.place
    }

    /// The set the tab shows.
    pub fn choice(&self, cx: &App) -> Choice {
        match &self.place {
            Place::Connection(connection) => Sets::get(cx).of(connection).clone(),
            Place::File(_) => self.saved.clone(),
        }
    }

    /// Changes the set and keeps it.
    pub fn change(&mut self, cx: &mut Context<Self>, change: impl FnOnce(&mut Choice)) {
        match &self.place {
            Place::Connection(connection) => change(cx.default_global::<Sets>().of_mut(connection)),
            Place::File(path) => {
                change(&mut self.saved);
                let connection = read_file(path).map(|(connection, _)| connection);
                self.error = connection
                    .and_then(|connection| {
                        let text = file_text(&connection, &self.saved);
                        std::fs::write(path, text).map_err(|error| error.to_string())
                    })
                    .err();
            }
        }
        cx.notify();
    }

    /// Lets the set be saved into `folder` for the connection `connection`.
    pub fn saves_to(&mut self, folder: PathBuf, connection: String) {
        self.folder = Some((folder, connection));
    }

    /// Writes the set of the tab as a new file of the project, which the tab then is of.
    pub fn save_as(&mut self, name: &str, cx: &mut Context<Self>) {
        let Some((folder, connection)) = self.folder.clone() else {
            return;
        };
        let name = crate::erd::model::safe(name.trim());
        let file = folder.join(format!("{name}.{EXTENSION}"));
        let choice = self.choice(cx);
        let written = match name.is_empty() || file.exists() {
            true => Err(tr("dashboard.name_taken")),
            false => std::fs::create_dir_all(&folder)
                .and_then(|()| std::fs::write(&file, file_text(&connection, &choice)))
                .map_err(|error| error.to_string()),
        };
        self.error = written.err();
        if self.error.is_none() {
            self.saved = choice;
            self.place = Place::File(file);
            self.name = None;
            // the files tree reads the disk when it is drawn
            cx.refresh_windows();
        }
        cx.notify();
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
        self.series.remove(&item.id);
        self.form = None;
        self.change(cx, |choice| {
            choice.custom.retain(|other| other.id != item.id);
            choice.custom.push(item);
        });
    }

    fn card(&self, item: &Item, standard: bool, cx: &mut Context<Self>) -> AnyElement {
        let choice = self.choice(cx);
        let kind = choice.kind(&item.id).to_owned();
        let full = self.full.as_deref() == Some(&*item.id);
        let wide = choice.wide.contains(&item.id);
        let title = match standard {
            true => tr(&item.id),
            false => item.id.clone(),
        };
        let series = self.series.get(&item.id).cloned().unwrap_or_default();
        let kinds: Vec<_> = KINDS
            .iter()
            .map(|&other| {
                let id = item.id.clone();
                Button::new(SharedString::from(format!("{id}-{other}")))
                    .ghost()
                    .xsmall()
                    .label(tr(&format!("results.chart.kind.{other}")))
                    .selected(other == kind)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.change(cx, |choice| choice.set_kind(&id, other));
                    }))
            })
            .collect();
        let id = item.id.clone();
        let close = Button::new(SharedString::from(format!("{id}-remove")))
            .ghost()
            .xsmall()
            .label(tr(match standard {
                true => "dashboard.hide",
                false => "dashboard.remove",
            }))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.full = None;
                this.change(cx, |choice| match standard {
                    true => choice.hidden.push(id.clone()),
                    false => choice.custom.retain(|item| item.id != id),
                });
            }));
        let tool = |name: &str, label: String| {
            Button::new(SharedString::from(format!("{}-{name}", item.id)))
                .ghost()
                .xsmall()
                .label(label)
        };
        let moved = |name: &str, label: &str, forward: bool, cx: &mut Context<Self>| {
            let id = item.id.clone();
            tool(name, label.to_owned()).on_click(cx.listener(move |this, _, _, cx| {
                this.change(cx, |choice| choice.move_card(&id, forward));
            }))
        };
        let earlier = moved("earlier", "◀", true, cx);
        let later = moved("later", "▶", false, cx);
        let id = item.id.clone();
        let widen = tool("wide", tr("dashboard.wide"))
            .selected(wide)
            .on_click(cx.listener(move |this, _, _, cx| {
                this.change(cx, |choice| choice.toggle_wide(&id));
            }));
        let id = item.id.clone();
        let expand = tool("full", tr("dashboard.full"))
            .selected(full)
            .on_click(cx.listener(move |this, _, _, cx| {
                this.full = (this.full.as_deref() != Some(&*id)).then(|| id.clone());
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
            let value = value.map_or_else(String::new, |v| written(&item.unit, v));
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
            .map(|card| match (full, wide) {
                (true, _) => card.size_full(),
                (false, true) => card.w_full().h(px(280.)),
                (false, false) => card.w(px(460.)).h(px(280.)),
            })
            .p_2()
            .gap_1()
            .border_1()
            .border_color(cx.theme().border)
            .child(
                h_flex()
                    .flex_wrap()
                    .gap_2()
                    .child(title)
                    .children(kinds)
                    .child(earlier)
                    .child(later)
                    .child(widen)
                    .child(expand)
                    .child(close),
            )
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
        let choice = self.choice(cx);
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
                        rows: false,
                        unit: 0,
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
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.change(cx, |choice| choice.hidden.retain(|h| *h != id));
                }))
        });
        // each click takes the next of the values offered
        let next = |values: &[u64], now: u64| {
            let after = values.iter().position(|&v| v == now).map_or(0, |at| at + 1);
            values[after % values.len()]
        };
        let seconds = choice.period().as_secs();
        let period = Button::new("dashboard-period")
            .xsmall()
            .label(format!("{}: {seconds} s", tr("dashboard.period")))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.change(cx, |choice| choice.period = next(&PERIODS, seconds));
            }));
        let count = choice.points();
        let points = Button::new("dashboard-points")
            .xsmall()
            .label(format!("{}: {count}", tr("dashboard.points")))
            .on_click(cx.listener(move |this, _, _, cx| {
                let values = POINTS.map(|p| p as u64);
                this.change(cx, |choice| {
                    choice.points = next(&values, count as u64) as usize
                });
            }));
        let save = self.folder.is_some().then(|| {
            Button::new("dashboard-save")
                .xsmall()
                .label(tr("dashboard.save_as"))
                .selected(self.name.is_some())
                .on_click(cx.listener(|this, _, window, cx| {
                    this.name = match this.name {
                        Some(_) => None,
                        None => Some(cx.new(|cx| {
                            InputState::new(window, cx).placeholder(tr("dashboard.name"))
                        })),
                    };
                    cx.notify();
                }))
        });
        let saving = self.name.as_ref().map(|name| {
            let ok = Button::new("dashboard-save-ok")
                .xsmall()
                .primary()
                .label(tr("dashboard.save"))
                .on_click(cx.listener(|this, _, _, cx| {
                    if let Some(name) = &this.name {
                        let name = name.read(cx).value().to_string();
                        this.save_as(&name, cx);
                    }
                }));
            h_flex()
                .gap_2()
                .child(div().w(px(240.)).child(Input::new(name).xsmall()))
                .child(ok)
        });
        let of_file = match &self.place {
            Place::File(path) => path.file_stem().map(|n| n.to_string_lossy().into_owned()),
            Place::Connection(_) => None,
        };
        let tools = h_flex()
            .flex_wrap()
            .gap_2()
            .child(pause)
            .child(new)
            .child(period)
            .child(points)
            .children(save)
            .children(of_file)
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
            let rows = Button::new("dashboard-rows")
                .xsmall()
                .label(tr("dashboard.rows"))
                .selected(form.rows)
                .on_click(cx.listener(|this, _, _, cx| {
                    if let Some(form) = &mut this.form {
                        form.rows = !form.rows;
                        cx.notify();
                    }
                }));
            let unit = Button::new("dashboard-unit")
                .xsmall()
                .label(tr(&format!("dashboard.unit.{}", UNITS[form.unit])))
                .on_click(cx.listener(|this, _, _, cx| {
                    if let Some(form) = &mut this.form {
                        form.unit = (form.unit + 1) % UNITS.len();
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
                            rows: form.rows,
                            unit: UNITS[form.unit].to_owned(),
                        };
                        this.add(item, cx);
                    }
                }));
            h_flex()
                .gap_2()
                .child(div().w(px(180.)).child(Input::new(&form.title).xsmall()))
                .child(div().flex_1().child(Input::new(&form.sql).xsmall()))
                .child(delta)
                .child(rows)
                .child(unit)
                .child(add)
        });
        let standard = super::standard().map(|item| item.id);
        let cards: Vec<_> = choice
            .shown()
            .iter()
            .filter(|item| self.full.as_ref().is_none_or(|full| *full == item.id))
            .map(|item| self.card(item, standard.contains(&item.id), cx))
            .collect();
        root.child(
            v_flex()
                .size_full()
                .p_2()
                .gap_2()
                .child(tools)
                .children(form)
                .children(saving)
                .children(self.error.clone())
                .child(
                    div()
                        .id("dashboard-cards")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .child(
                            h_flex()
                                .flex_wrap()
                                .items_start()
                                .gap_2()
                                .when(self.full.is_some(), |cards| cards.size_full())
                                .children(cards),
                        ),
                ),
        )
    }
}
