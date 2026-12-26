//! "Customize colors": the color rules of a table, as `ColorSettingsDialog` edits them.

use bobr_workspace::virtual_model::{Color, Rgb};
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::color_picker::{ColorPicker, ColorPickerState};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::menu::{DropdownMenu, PopupMenuItem};
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::{Sizable, WindowExt, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{Context, Entity, Hsla, Rgba, SharedString, WeakEntity, Window, div, px};

use super::{ResultsEvent, ResultsView, VirtualAction};
use crate::i18n::tr;

/// The tests a rule can make. A range does not use them: it paints what is between its ends.
const OPERATORS: [(&str, &str); 14] = [
    ("EQUALS", "="),
    ("NOT_EQUALS", "<>"),
    ("GREATER", ">"),
    ("GREATER_EQUALS", ">="),
    ("LESS", "<"),
    ("LESS_EQUALS", "<="),
    ("ILIKE", "ILIKE"),
    ("LIKE", "LIKE"),
    ("NOT_LIKE", "NOT LIKE"),
    ("REGEX", "REGEX"),
    ("BETWEEN", "BETWEEN"),
    ("IN", "IN"),
    ("IS_NULL", "IS NULL"),
    ("IS_NOT_NULL", "IS NOT NULL"),
];

/// What the colors of a rule are, in the order of their pickers.
const PICKERS: [&str; 4] = [
    "results.colors.background",
    "results.colors.foreground",
    "results.colors.background2",
    "results.colors.foreground2",
];

struct Rule {
    column: String,
    operator: String,
    value: Entity<InputState>,
    value2: Entity<InputState>,
    /// The values beyond the second of an `IN` list, kept as they were.
    more: Vec<String>,
    single_column: bool,
    range: bool,
    colors: [Entity<ColorPickerState>; 4],
}

pub struct ColorRules {
    columns: Vec<String>,
    rules: Vec<Rule>,
}

fn hsla((r, g, b): Rgb) -> Hsla {
    gpui_kit::rgb(u32::from_be_bytes([0, r, g, b])).into()
}

fn rgb(color: Hsla) -> Rgb {
    let color = Rgba::from(color);
    let byte = |share: f32| (share * 255.).round() as u8;
    (byte(color.r), byte(color.g), byte(color.b))
}

impl ColorRules {
    pub fn new(
        columns: Vec<String>,
        colors: &[Color],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut view = Self {
            columns,
            rules: Vec::new(),
        };
        for color in colors {
            let rule = view.rule(color, window, cx);
            view.rules.push(rule);
        }
        view
    }

    fn rule(&self, color: &Color, window: &mut Window, cx: &mut Context<Self>) -> Rule {
        let mut input = |at: usize| {
            let text = color.values.get(at).cloned().unwrap_or_default();
            cx.new(|cx| InputState::new(window, cx).default_value(text))
        };
        let (value, value2) = (input(0), input(1));
        let colors = [
            color.background,
            color.foreground,
            color.background2,
            color.foreground2,
        ]
        .map(|set| {
            cx.new(|cx| {
                let state = ColorPickerState::new(window, cx);
                match set {
                    Some(set) => state.default_value(hsla(set)),
                    None => state,
                }
            })
        });
        Rule {
            column: color.column.clone(),
            operator: color.operator.clone(),
            value,
            value2,
            more: color.values.iter().skip(2).cloned().collect(),
            single_column: color.single_column,
            range: color.range,
            colors,
        }
    }

    /// Adds a rule for the first column, yellow when it is equal to the value typed.
    pub fn add(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let color = Color {
            column: self.columns.first().cloned().unwrap_or_default(),
            operator: "EQUALS".into(),
            values: Vec::new(),
            single_column: false,
            background: Some((240, 190, 60)),
            foreground: None,
            range: false,
            background2: None,
            foreground2: None,
        };
        let rule = self.rule(&color, window, cx);
        self.rules.push(rule);
        cx.notify();
    }

    /// The rules as the dialog shows them.
    pub fn colors(&self, cx: &gpui_kit::App) -> Vec<Color> {
        let color = |rule: &Rule| {
            let text = |input: &Entity<InputState>| input.read(cx).value().to_string();
            let mut values = vec![text(&rule.value), text(&rule.value2)];
            values.extend(rule.more.iter().cloned());
            let kept = match rule.operator.as_str() {
                _ if rule.range => 2,
                "IS_NULL" | "IS_NOT_NULL" => 0,
                "BETWEEN" => 2,
                "IN" => values.len(),
                _ => 1,
            };
            values.truncate(kept);
            // an empty box is no value, not the empty text
            while values.last().is_some_and(String::is_empty) {
                values.pop();
            }
            let [background, foreground, background2, foreground2] = rule
                .colors
                .each_ref()
                .map(|picker| picker.read(cx).value().map(rgb));
            Color {
                column: rule.column.clone(),
                operator: rule.operator.clone(),
                values,
                single_column: rule.single_column,
                background,
                foreground,
                range: rule.range,
                background2: background2.filter(|_| rule.range),
                foreground2: foreground2.filter(|_| rule.range),
            }
        };
        self.rules.iter().map(color).collect()
    }

    fn rule_view(&self, at: usize, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let rule = &self.rules[at];
        let view = cx.entity();
        let columns = self.columns.clone();
        let column = Button::new(("column", at))
            .small()
            .label(SharedString::from(rule.column.clone()))
            .dropdown_menu({
                let view = view.clone();
                move |mut menu, _, _| {
                    for name in &columns {
                        let (view, name) = (view.clone(), name.clone());
                        menu = menu.item(
                            PopupMenuItem::new(SharedString::from(name.clone())).on_click(
                                move |_, _, cx| {
                                    view.update(cx, |view, cx| {
                                        view.rules[at].column = name.clone();
                                        cx.notify();
                                    })
                                },
                            ),
                        );
                    }
                    menu
                }
            });
        let sign = OPERATORS.iter().find(|(id, _)| *id == rule.operator);
        let sign = sign.map_or(rule.operator.clone(), |(_, sign)| (*sign).to_owned());
        let operator = Button::new(("operator", at))
            .small()
            .label(SharedString::from(sign))
            .dropdown_menu({
                let view = view.clone();
                move |mut menu, _, _| {
                    for (id, sign) in OPERATORS {
                        let view = view.clone();
                        menu = menu.item(PopupMenuItem::new(sign).on_click(move |_, _, cx| {
                            view.update(cx, |view, cx| {
                                view.rules[at].operator = id.to_owned();
                                cx.notify();
                            })
                        }));
                    }
                    menu
                }
            });
        let second = rule.range || rule.operator == "BETWEEN" || rule.operator == "IN";
        let test = h_flex()
            .gap_2()
            .child(column)
            .child(operator)
            .child(div().flex_1().child(Input::new(&rule.value).small()))
            .when(second, |row| {
                row.child(div().flex_1().child(Input::new(&rule.value2).small()))
            })
            .child(
                Button::new(("delete", at))
                    .ghost()
                    .small()
                    .label(tr("results.colors.delete"))
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.rules.remove(at);
                        cx.notify();
                    })),
            )
            .child(
                Button::new(("up", at))
                    .ghost()
                    .small()
                    .label("↑")
                    .on_click(cx.listener(move |view, _, _, cx| {
                        if at > 0 {
                            view.rules.swap(at, at - 1);
                            cx.notify();
                        }
                    })),
            );
        let shown = if rule.range { 4 } else { 2 };
        let pickers = (0..shown).map(|n| {
            h_flex()
                .gap_1()
                .child(ColorPicker::new(&rule.colors[n]).small())
                .child(SharedString::from(tr(PICKERS[n])))
        });
        let looks = h_flex()
            .gap_3()
            .children(pickers)
            .child(
                Checkbox::new(("single", at))
                    .label(tr("results.colors.single"))
                    .checked(rule.single_column)
                    .on_click(cx.listener(move |view, on: &bool, _, cx| {
                        view.rules[at].single_column = *on;
                        cx.notify();
                    })),
            )
            .child(
                Checkbox::new(("range", at))
                    .label(tr("results.colors.range"))
                    .checked(rule.range)
                    .on_click(cx.listener(move |view, on: &bool, _, cx| {
                        view.rules[at].range = *on;
                        cx.notify();
                    })),
            );
        v_flex().gap_1().pb_2().child(test).child(looks)
    }
}

impl Render for ColorRules {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let rules: Vec<_> = (0..self.rules.len())
            .map(|at| self.rule_view(at, cx))
            .collect();
        v_flex()
            .gap_2()
            .child(
                v_flex()
                    .max_h(px(360.))
                    .overflow_y_scrollbar()
                    .children(rules),
            )
            .child(
                h_flex().child(
                    Button::new("add")
                        .small()
                        .label(tr("results.colors.add"))
                        .on_click(cx.listener(|view, _, window, cx| view.add(window, cx))),
                ),
            )
    }
}

/// Opens the dialog; OK hands the rules back to the result, which keeps them.
pub fn open(
    view: WeakEntity<ResultsView>,
    columns: Vec<String>,
    colors: &[Color],
    window: &mut Window,
    cx: &mut gpui_kit::App,
) -> Entity<ColorRules> {
    let rules = cx.new(|cx| ColorRules::new(columns, colors, window, cx));
    let shown = rules.clone();
    window.open_dialog(cx, move |dialog, _, _| {
        let (view, rules) = (view.clone(), shown.clone());
        dialog
            .title(SharedString::from(tr("results.colors.title")))
            .w(px(640.))
            .child(shown.clone())
            .footer(h_flex().justify_end().child(
                Button::new("ok").label(tr("button.ok")).primary().on_click(
                    move |_, window, cx| {
                        let colors = rules.read(cx).colors(cx);
                        window.close_dialog(cx);
                        _ = view.update(cx, |_, cx| {
                            cx.emit(ResultsEvent::Virtual(VirtualAction::Colors(colors)))
                        });
                    },
                ),
            ))
    });
    rules
}
