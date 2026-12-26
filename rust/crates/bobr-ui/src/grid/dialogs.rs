//! The dialogs "Advanced Copy" and "Advanced Paste". What was asked is kept until Bobr closes.

use gpui_kit::base::actions::Confirm;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{App, Context, Entity, Global, SharedString, Window, div};

use super::{CopySettings, GridView, PasteSettings};
use crate::i18n::tr;

#[derive(Default)]
struct Remembered {
    copy: CopySettings,
    paste: PasteSettings,
}

impl Global for Remembered {}

/// The switches and the text fields of one of the dialogs.
struct Form {
    switches: Vec<(&'static str, bool)>,
    fields: Vec<(&'static str, Entity<InputState>)>,
}

impl Form {
    fn new(
        switches: Vec<(&'static str, bool)>,
        fields: Vec<(&'static str, String)>,
        window: &mut Window,
        cx: &mut App,
    ) -> Entity<Self> {
        // a line feed or a tab cannot be typed into a field, so they are written with a backslash
        let shown = |text: String| {
            text.replace('\n', "\\n")
                .replace('\r', "\\r")
                .replace('\t', "\\t")
        };
        let fields = fields
            .into_iter()
            .map(|(label, text)| {
                let input = cx.new(|cx| InputState::new(window, cx).default_value(shown(text)));
                (label, input)
            })
            .collect();
        cx.new(|_| Self { switches, fields })
    }

    fn on(&self, at: usize) -> bool {
        self.switches[at].1
    }

    fn text(&self, at: usize, cx: &App) -> String {
        let typed = self.fields[at].1.read(cx).value();
        typed
            .replace("\\n", "\n")
            .replace("\\r", "\r")
            .replace("\\t", "\t")
    }
}

impl Render for Form {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut form = v_flex().gap_2();
        for (at, &(label, on)) in self.switches.iter().enumerate() {
            form = form.child(Checkbox::new(label).label(tr(label)).checked(on).on_click(
                cx.listener(move |this, on: &bool, _, cx| {
                    this.switches[at].1 = *on;
                    cx.notify();
                }),
            ));
        }
        for (label, input) in &self.fields {
            form = form.child(
                v_flex()
                    .gap_1()
                    .child(div().child(tr(label)))
                    .child(Input::new(input)),
            );
        }
        form
    }
}

fn open(
    title: &'static str,
    form: Entity<Form>,
    window: &mut Window,
    cx: &mut App,
    done: impl Fn(&Form, &mut App) + Clone + 'static,
) {
    window.open_dialog(cx, move |dialog, _, _| {
        let (input, done) = (form.clone(), done.clone());
        let ok = Button::new("grid-dialog-ok")
            .label(tr("button.ok"))
            .primary()
            .on_click(|_, window, cx| {
                window.dispatch_action(Box::new(Confirm { secondary: false }), cx)
            });
        dialog
            .title(SharedString::from(tr(title)))
            .child(form.clone())
            .on_ok(move |_, _, cx| {
                // the grid must not be borrowed from inside the form
                let form = input.clone();
                let done = done.clone();
                cx.defer(move |cx| form.update(cx, |form, cx| done(form, cx)));
                true
            })
            .footer(h_flex().justify_end().child(ok))
    });
}

impl GridView {
    pub fn advanced_copy(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let last = cx.default_global::<Remembered>().copy.clone();
        let form = Form::new(
            vec![
                ("copy.header", last.header),
                ("copy.row_numbers", last.row_numbers),
                ("copy.quote_cells", last.quote_cells),
                ("copy.force_quotes", last.force_quotes),
                ("copy.html", last.html),
                ("copy.editable_format", last.editable_format),
            ],
            vec![
                ("copy.column_delimiter", last.column_delimiter),
                ("copy.row_delimiter", last.row_delimiter),
                ("copy.quote", last.quote),
            ],
            window,
            cx,
        );
        let grid = cx.weak_entity();
        open("copy.title", form, window, cx, move |form, cx| {
            let settings = CopySettings {
                header: form.on(0),
                row_numbers: form.on(1),
                quote_cells: form.on(2),
                force_quotes: form.on(3),
                html: form.on(4),
                editable_format: form.on(5),
                column_delimiter: form.text(0, cx),
                row_delimiter: form.text(1, cx),
                quote: form.text(2, cx),
            };
            cx.default_global::<Remembered>().copy = settings.clone();
            _ = grid.update(cx, |grid, cx| grid.copy_with(&settings, cx));
        });
    }

    pub fn advanced_paste(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let last = cx.default_global::<Remembered>().paste.clone();
        let form = Form::new(
            vec![
                ("paste.multiple_rows", last.multiple_rows),
                ("paste.new_rows", last.new_rows),
                ("paste.ignore_quotes", last.ignore_quotes),
                ("paste.nulls", last.nulls),
            ],
            vec![("paste.null_mark", last.null_mark)],
            window,
            cx,
        );
        let grid = cx.weak_entity();
        open("paste.title", form, window, cx, move |form, cx| {
            let settings = PasteSettings {
                multiple_rows: form.on(0),
                new_rows: form.on(1),
                ignore_quotes: form.on(2),
                nulls: form.on(3),
                null_mark: form.text(0, cx),
            };
            cx.default_global::<Remembered>().paste = settings.clone();
            _ = grid.update(cx, |grid, cx| grid.paste_with(&settings, cx));
        });
    }
}
