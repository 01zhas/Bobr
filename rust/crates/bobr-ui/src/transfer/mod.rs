//! The dialogs of export and import. The files are read and written by `bobr-transfer`; here are
//! the settings, the steps of the dialogs, the progress and the report.
//!
//! The settings of the last run and the named templates are kept in `transfer.json`. They hold no
//! connection, no password and no file path.

pub mod export;
pub mod import;
pub mod pragma;

use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use bobr_transfer::csv::{Encoding, UTF_8, UTF_16LE};
use bobr_transfer::database::Duplicates;
use gpui_kit::component::button::Button;
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::h_flex;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::prelude::*;
use gpui_kit::{Context, Div, Entity, SharedString, div, px};
use serde_json::Value;

use crate::i18n::tr;

const FILE: &str = "transfer.json";

impl Progress {
    /// What only the window can do after an export.
    pub(crate) fn hand_over(&self, cx: &mut gpui_kit::App) {
        let file = self
            .reveal
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(file) = file {
            cx.reveal_path(&file);
        }
        let file = self
            .open
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(file) = file {
            cx.open_with_system(&file);
        }
        let text = self
            .clipboard
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(text) = text {
            cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(text));
        }
    }
}

/// What a load does with the rows which the table already has.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Load {
    pub truncate: bool,
    pub duplicates: Duplicates,
}

const DUPLICATES: [(Duplicates, &str); 3] = [
    (Duplicates::Fail, "transfer.duplicates.fail"),
    (Duplicates::Skip, "transfer.duplicates.skip"),
    (Duplicates::Update, "transfer.duplicates.update"),
];

/// The controls of a [`Load`], which `of` finds in the form.
fn load_controls<T: 'static>(
    load: Load,
    this: Entity<T>,
    of: fn(&mut T) -> &mut Load,
) -> [gpui_kit::AnyElement; 2] {
    let form = this.clone();
    let truncate = Checkbox::new("truncate")
        .label(tr("transfer.truncate"))
        .checked(load.truncate)
        .on_click(move |checked: &bool, _, cx| {
            form.update(cx, |form, cx| {
                of(form).truncate = *checked;
                cx.notify();
            });
        });
    let at = DUPLICATES.iter().position(|d| d.0 == load.duplicates);
    let duplicates = choice(
        "duplicates",
        DUPLICATES.iter().map(|d| tr(d.1)).collect(),
        at.unwrap_or(0),
        this,
        move |form, at, _| of(form).duplicates = DUPLICATES[at].0,
    );
    [
        truncate.into_any_element(),
        row(tr("transfer.duplicates.label"), duplicates).into_any_element(),
    ]
}

/// What a running job and its dialog share.
#[derive(Debug, Clone, Default)]
pub struct Progress {
    pub rows: Arc<AtomicU64>,
    pub cancel: Arc<AtomicBool>,
    /// The text of an export to the clipboard, which the window puts there.
    pub clipboard: Arc<Mutex<Option<String>>>,
    /// The written file whose folder the window shows.
    pub reveal: Arc<Mutex<Option<std::path::PathBuf>>>,
    /// The written file which the program of the system opens.
    pub open: Arc<Mutex<Option<std::path::PathBuf>>>,
}

#[derive(Debug, Clone, Default)]
pub enum State {
    #[default]
    Editing,
    Running(Progress),
    /// The report of the run.
    Done(String),
}

/// A form whose job reports to it.
pub trait Job: 'static + Sized {
    fn state(&mut self) -> &mut State;

    fn started(&mut self, progress: Progress, cx: &mut Context<Self>) {
        *self.state() = State::Running(progress);
        // the count of rows changes without an event
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(200))
                    .await;
                let running = this.update(cx, |this, cx| {
                    cx.notify();
                    matches!(this.state(), State::Running(_))
                });
                if !matches!(running, Ok(true)) {
                    break;
                }
            }
        })
        .detach();
        cx.notify();
    }

    fn finished(&mut self, report: String, cx: &mut Context<Self>) {
        *self.state() = State::Done(report);
        cx.notify();
    }
}

const ENCODINGS: [&str; 3] = ["UTF-8", "UTF-16LE", "windows-1251"];

fn encoding(name: &str) -> &'static Encoding {
    match name {
        "UTF-16LE" => UTF_16LE,
        name => Encoding::for_label(name.as_bytes()).unwrap_or(UTF_8),
    }
}

/// The kept settings of one kind of transfer.
fn load(root: &Path, kind: &str) -> Value {
    let text = std::fs::read(root.join(FILE)).unwrap_or_default();
    let mut all: Value = serde_json::from_slice(&text).unwrap_or_default();
    all[kind].take()
}

fn keep(root: &Path, kind: &str, settings: Value) {
    let text = std::fs::read(root.join(FILE)).unwrap_or_default();
    let mut all: Value = serde_json::from_slice(&text).unwrap_or_default();
    if !all.is_object() {
        all = Value::Object(Default::default());
    }
    all[kind] = settings;
    // a lost template is no reason to stop a transfer
    let _ = std::fs::write(root.join(FILE), all.to_string());
}

/// The named settings of one kind of transfer.
fn templates(root: &Path, kind: &str) -> Vec<(String, Value)> {
    match load(root, &format!("{kind}_templates")) {
        Value::Object(all) => all.into_iter().collect(),
        _ => Vec::new(),
    }
}

/// Saves `settings` as `name`; a template of this name is replaced.
fn keep_template(root: &Path, kind: &str, name: &str, settings: Value) {
    let mut all: serde_json::Map<_, _> = templates(root, kind).into_iter().collect();
    all.insert(name.to_owned(), settings);
    keep(root, &format!("{kind}_templates"), Value::Object(all));
}

/// Back and next of a dialog of `steps` steps, with the number of the current one.
fn steps<T: 'static>(
    step: usize,
    steps: usize,
    this: Entity<T>,
    go: impl Fn(&mut T, usize, &mut Context<T>) + Clone + 'static,
) -> Vec<gpui_kit::AnyElement> {
    let button = |id: &'static str, key: &str, to: usize| {
        let (this, go) = (this.clone(), go.clone());
        Button::new(id)
            .label(tr(key))
            .on_click(move |_, _, cx| {
                this.update(cx, |this, cx| {
                    go(this, to, cx);
                    cx.notify();
                });
            })
            .into_any_element()
    };
    let mut found = vec![
        div()
            .flex_1()
            .child(format!("{} {}/{steps}", tr("transfer.step"), step + 1))
            .into_any_element(),
    ];
    if step > 0 {
        found.push(button("back", "transfer.back", step - 1));
    }
    if step + 1 < steps {
        found.push(button("next", "transfer.next", step + 1));
    }
    found
}

fn row(label: String, control: impl IntoElement) -> Div {
    h_flex()
        .gap_2()
        .items_center()
        .child(div().w(px(170.)).flex_none().child(label))
        .child(div().flex_1().min_w_0().child(control))
}

/// A button which offers `options` and shows the current one.
fn choice<T: 'static>(
    id: impl Into<SharedString>,
    options: Vec<String>,
    current: usize,
    this: Entity<T>,
    pick: impl Fn(&mut T, usize, &mut Context<T>) + Clone + 'static,
) -> impl IntoElement {
    let label = options.get(current).cloned().unwrap_or_default();
    Button::new(id.into())
        .label(label)
        .dropdown_menu(move |mut menu, _, _| {
            for (at, option) in options.iter().enumerate() {
                let (this, pick) = (this.clone(), pick.clone());
                menu = menu.item(
                    PopupMenuItem::new(option.clone())
                        .checked(at == current)
                        .on_click(move |_, _, cx| {
                            this.update(cx, |this, cx| {
                                pick(this, at, cx);
                                cx.notify();
                            });
                        }),
                );
            }
            menu
        })
}

fn running_text(progress: &Progress) -> String {
    format!(
        "{} {}",
        tr("transfer.rows"),
        progress.rows.load(Ordering::Relaxed)
    )
}
