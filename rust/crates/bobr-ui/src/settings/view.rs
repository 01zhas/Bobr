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

//! The preferences dialog. Changes are kept in a draft until "Apply"; "Cancel" forgets them.

use std::collections::HashMap;
use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{ActiveTheme as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    App, Context, Entity, EventEmitter, FontWeight, SharedString, Subscription, Window, div, px,
};
use serde_json::Value;

use super::model::{Kind, PARAMS, Param, Scope, Values};
use crate::i18n::tr;
use crate::layout::data::Data;

/// The draft was written to disk.
pub struct Applied;

pub struct SettingsView {
    data: Rc<Data>,
    draft: Values,
    search: Entity<InputState>,
    /// The scopes which can be chosen, with their names, and the chosen one.
    scopes: Vec<(Scope, String)>,
    scope: usize,
    numbers: HashMap<&'static str, Entity<InputState>>,
    error: Option<String>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<Applied> for SettingsView {}

impl SettingsView {
    /// The preferences of `data`; `scopes` are those besides the global one.
    pub fn new(
        data: Rc<Data>,
        scopes: Vec<(Scope, String)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder(tr("settings.search")));
        let mut subscriptions = vec![cx.observe(&search, |_, _, cx| cx.notify())];
        let mut numbers = HashMap::new();
        for param in PARAMS {
            if matches!(param.kind, Kind::Number { .. } | Kind::Text) {
                let input = cx.new(|cx| InputState::new(window, cx));
                subscriptions.push(cx.subscribe(
                    &input,
                    move |this: &mut Self, input, event, cx| {
                        if matches!(event, InputEvent::Change) {
                            this.typed(param, &input.read(cx).value(), cx);
                        }
                    },
                ));
                numbers.insert(param.key, input);
            }
        }
        let mut all = vec![(Scope::Global, tr("settings.global"))];
        all.extend(scopes);
        let mut this = Self {
            draft: data.values(),
            data,
            search,
            scopes: all,
            scope: 0,
            numbers,
            error: None,
            _subscriptions: subscriptions,
        };
        this.show_numbers(window, cx);
        this
    }

    fn current(&self) -> Scope {
        self.scopes[self.scope].0.clone()
    }

    pub fn choose_scope(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.scope = index.min(self.scopes.len() - 1);
        self.show_numbers(window, cx);
        cx.notify();
    }

    fn show_numbers(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let scope = self.current();
        for (key, input) in &self.numbers {
            let value = match self.draft.effective(&scope, key) {
                Value::String(text) => text,
                value => value.to_string(),
            };
            input.update(cx, |input, cx| input.set_value(value, window, cx));
        }
    }

    fn typed(&mut self, param: &'static Param, text: &str, cx: &mut Context<Self>) {
        let scope = self.current();
        let value = match param.kind {
            Kind::Text => Some(Value::from(text)),
            _ => text.trim().parse::<u64>().ok().map(Value::from),
        };
        match value.filter(|value| param.accepts(value)) {
            // Showing the inherited value in the field does not set it
            Some(value) if value != self.draft.effective(&scope, param.key) => {
                self.draft.set(&scope, param.key, Some(value));
                self.error = None;
            }
            Some(_) => self.error = None,
            None => self.error = Some(format!("{}: {}", tr(param.title), tr("settings.invalid"))),
        }
        cx.notify();
    }

    pub fn set(&mut self, key: &str, value: Value, cx: &mut Context<Self>) {
        let scope = self.current();
        self.draft.set(&scope, key, Some(value));
        cx.notify();
    }

    /// Removes the value of the chosen scope, so that the wider one holds again.
    pub fn reset(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        let scope = self.current();
        self.draft.set(&scope, key, None);
        self.error = None;
        self.show_numbers(window, cx);
        cx.notify();
    }

    pub fn value(&self, key: &str) -> Value {
        self.draft.effective(&self.current(), key)
    }

    /// The parameters which the search and the scope leave.
    pub fn shown(&self, cx: &App) -> Vec<&'static Param> {
        let query = self.search.read(cx).value().to_lowercase();
        let global = self.current() == Scope::Global;
        PARAMS
            .iter()
            .filter(|param| global || param.scoped)
            .filter(|param| {
                [param.title, param.group]
                    .iter()
                    .any(|key| tr(key).to_lowercase().contains(query.trim()))
            })
            .collect()
    }

    pub fn search(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.search
            .update(cx, |input, cx| input.set_value(text.to_owned(), window, cx));
        cx.notify();
    }

    pub fn apply(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.error.is_some() {
            return;
        }
        match self.data.save_values(self.draft.clone()) {
            Ok(()) => {
                cx.emit(Applied);
                window.close_dialog(cx);
            }
            Err(error) => {
                self.error = Some(error.to_string());
                cx.notify();
            }
        }
    }

    fn control(&self, param: &'static Param, cx: &mut Context<Self>) -> gpui_kit::AnyElement {
        let value = self.value(param.key);
        let choice = |label: String, chosen: bool, new: Value, cx: &mut Context<Self>| {
            Button::new(SharedString::from(format!("{}-{new}", param.key)))
                .label(label)
                .map(|button| if chosen { button.primary() } else { button })
                .on_click(cx.listener(move |this, _, _, cx| this.set(param.key, new.clone(), cx)))
        };
        match param.kind {
            Kind::Switch(_) => {
                let on = value.as_bool() == Some(true);
                h_flex()
                    .gap_1()
                    .child(choice(tr("settings.on"), on, true.into(), cx))
                    .child(choice(tr("settings.off"), !on, false.into(), cx))
                    .into_any_element()
            }
            Kind::Choice(values) => h_flex()
                .gap_1()
                .children(
                    values
                        .iter()
                        .map(|(v, label)| choice(tr(label), value == *v, Value::from(*v), cx)),
                )
                .into_any_element(),
            Kind::Number { .. } | Kind::Text => div()
                .w(px(if param.kind == Kind::Text { 360. } else { 120. }))
                .children(self.numbers.get(param.key).map(Input::new))
                .into_any_element(),
        }
    }
}

impl Render for SettingsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let scope = self.current();
        let scopes = self.scopes.iter().enumerate().map(|(index, (_, name))| {
            Button::new(("scope", index))
                .label(name.clone())
                .map(|button| {
                    if index == self.scope {
                        button.primary()
                    } else {
                        button
                    }
                })
                .on_click(
                    cx.listener(move |this, _, window, cx| this.choose_scope(index, window, cx)),
                )
        });
        let scopes = h_flex().gap_1().flex_wrap().children(scopes);
        let mut rows = v_flex().gap_2();
        let mut group = "";
        for param in self.shown(cx) {
            if param.group != group {
                group = param.group;
                rows = rows.child(div().font_weight(FontWeight::SEMIBOLD).child(tr(group)));
            }
            let own = self.draft.own(&scope, param.key).is_some();
            let reset = Button::new(SharedString::from(format!("reset-{}", param.key)))
                .label(tr("settings.reset"))
                .ghost()
                .map(|button| {
                    button.when(!own, |button| button.invisible()).on_click(
                        cx.listener(move |this, _, window, cx| this.reset(param.key, window, cx)),
                    )
                });
            rows = rows.child(
                h_flex()
                    .gap_2()
                    .child(div().w(px(220.)).child(tr(param.title)))
                    .child(self.control(param, cx))
                    .child(reset),
            );
        }
        v_flex()
            .gap_3()
            .child(Input::new(&self.search))
            .child(scopes)
            .child(rows)
            .children(
                self.error
                    .clone()
                    .map(|error| div().text_color(cx.theme().danger).child(error)),
            )
            .child(
                h_flex()
                    .gap_2()
                    .justify_end()
                    .child(
                        Button::new("settings-apply")
                            .label(tr("settings.apply"))
                            .primary()
                            .on_click(cx.listener(|this, _, window, cx| this.apply(window, cx))),
                    )
                    .child(
                        Button::new("settings-cancel")
                            .label(tr("button.cancel"))
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    ),
            )
    }
}
