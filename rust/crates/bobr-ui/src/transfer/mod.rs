//! The dialogs of CSV and TSV export and import. The files are read and written by
//! `bobr-transfer`; here are the settings, the progress and the report.
//!
//! The settings of the last run are kept in `transfer.json`. They hold no connection and no
//! password.

pub mod export;
pub mod import;

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use bobr_transfer::csv::{Encoding, UTF_8, UTF_16LE};
use gpui_kit::component::button::Button;
use gpui_kit::component::h_flex;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::prelude::*;
use gpui_kit::{Context, Div, Entity, SharedString, div, px};
use serde_json::Value;

use crate::i18n::tr;

const FILE: &str = "transfer.json";

/// What a running job and its dialog share.
#[derive(Debug, Clone, Default)]
pub struct Progress {
    pub rows: Arc<AtomicU64>,
    pub cancel: Arc<AtomicBool>,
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
