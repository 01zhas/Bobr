//! The other presentations of a result, record and plain text, going to a row or a column,
//! finding a text, and what the menu offers for columns, rows and copying.

use std::collections::BTreeMap;
use std::rc::Rc;

use bobr_data::Filter;
use bobr_transfer::formats::{self, Kind};
use bobr_transfer::{Destination, Options};
use gpui_kit::component::button::Button;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::component::{ActiveTheme as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    Action, AnyElement, App, ClipboardItem, Context, Entity, Focusable as _, KeyBinding,
    SharedString, Subscription, WeakEntity, Window, actions, div, px, uniform_list,
};

use super::{ResultsEvent, ResultsView};
use crate::grid::{self, CopyFormat, Grid, GridEvent, GridView, NULL_LABEL, Place};
use crate::i18n::tr;
use crate::policy::Policy;
use crate::primary;

actions!(
    results,
    [
        ToggleRecord,
        ToggleText,
        GotoRow,
        GotoColumn,
        FindText,
        CloseBar,
        FirstRow,
        PreviousRow,
        NextRow,
        LastRow,
        PreviousField,
        NextField,
        CopyShown
    ]
);

/// Key context of the record and the text view.
const CONTEXT: &str = "ResultView";

pub fn init(cx: &mut App) {
    for context in ["Grid > DataTable", CONTEXT] {
        let context = Some(context);
        cx.bind_keys([
            KeyBinding::new("tab", ToggleRecord, context),
            KeyBinding::new("ctrl-`", ToggleText, context),
            KeyBinding::new(primary!("g"), GotoRow, context),
            KeyBinding::new(primary!("shift-g"), GotoColumn, context),
            KeyBinding::new(primary!("f"), FindText, context),
            KeyBinding::new("ctrl-alt-shift-left", FirstRow, context),
            KeyBinding::new("ctrl-alt-left", PreviousRow, context),
            KeyBinding::new("ctrl-alt-right", NextRow, context),
            KeyBinding::new("ctrl-alt-shift-right", LastRow, context),
        ]);
    }
    let context = Some(CONTEXT);
    cx.bind_keys([
        KeyBinding::new("up", PreviousField, context),
        KeyBinding::new("down", NextField, context),
        KeyBinding::new("left", PreviousRow, context),
        KeyBinding::new("right", NextRow, context),
        KeyBinding::new(primary!("c"), CopyShown, context),
        KeyBinding::new("escape", CloseBar, Some("ResultBar > Input")),
    ]);
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Presentation {
    #[default]
    Grid,
    Record,
    Text,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Ask {
    Row,
    Column,
    Find,
}

/// The one field over the result.
pub(super) struct Bar {
    ask: Ask,
    input: Entity<InputState>,
    /// What "Find" replaces with.
    replacement: Option<Entity<InputState>>,
    _subscription: Subscription,
}

/// The lines of the text view, and the result and revision they were made of.
type Lines = ((u64, u64), Rc<Vec<SharedString>>);

#[derive(Default)]
pub(super) struct Modes {
    pub presentation: Presentation,
    bar: Option<Bar>,
    text: Option<Lines>,
}

/// The place which a row number or a column name of the user names.
pub fn destination(grid: &Grid, ask: Ask, text: &str) -> Option<Place> {
    let cursor = grid.selection.as_ref().map(|s| s.cursor);
    let cursor = cursor.unwrap_or(Place { row: 0, column: 0 });
    let text = text.trim();
    match ask {
        Ask::Row => {
            let row: usize = text.parse().ok()?;
            let row = row.clamp(1, grid.rows().max(1)) - 1;
            Some(Place { row, ..cursor })
        }
        Ask::Column => {
            let wanted = text.to_lowercase();
            let names: Vec<String> = grid
                .columns
                .visible()
                .into_iter()
                .map(|c| grid.columns.names[c].to_lowercase())
                .collect();
            // the whole name before a part of one
            let column = names
                .iter()
                .position(|name| *name == wanted)
                .or_else(|| names.iter().position(|name| name.contains(&wanted)))?;
            Some(Place { column, ..cursor })
        }
        Ask::Find => {
            let filter = Filter::new(text, false, false, false).ok()?;
            grid.find(&filter)
        }
    }
}

/// The selected cells, or all loaded rows, in a format of the export.
pub fn copy_as(grid: &Grid, kind: Kind) -> Result<String, SharedString> {
    let selected = grid.selection.is_some();
    let mut source = crate::transfer::export::snapshot(grid, selected).map_err(tr)?;
    let failed = |error: bobr_core::Error| SharedString::from(error.to_string());
    let mut format =
        formats::create(kind, &BTreeMap::new(), formats::Context::default()).map_err(failed)?;
    let mut bytes = Vec::new();
    bobr_transfer::run(
        &mut source,
        format.as_mut(),
        Destination::Stream(&mut bytes),
        &Options::default(),
        &|| false,
        &mut |_| {},
    )
    .map_err(|stopped| failed(stopped.error))?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

impl ResultsView {
    fn shown_grid(&self) -> Option<Entity<GridView>> {
        self.grid.clone()
    }

    pub fn presentation(&self) -> Presentation {
        self.modes.presentation
    }

    /// Shows the result as `to`, or as the grid when it is shown that way already.
    pub fn switch(&mut self, to: Presentation, window: &mut Window, cx: &mut Context<Self>) {
        let Some(grid) = self.shown_grid() else {
            return;
        };
        self.modes.presentation = match self.modes.presentation == to {
            true => Presentation::Grid,
            false => to,
        };
        if self.modes.presentation == Presentation::Grid {
            grid.update(cx, |view, cx| {
                view.state.update(cx, |state, cx| {
                    state.focus_handle(cx).focus(window, cx);
                });
            });
        } else {
            grid.update(cx, |view, cx| {
                view.finish_edit(true, cx);
                // the record is that of a row, so there has to be one
                let grid = &view.state.read(cx).delegate().grid;
                if grid.selection.is_none() {
                    view.go_to(Place { row: 0, column: 0 }, cx);
                }
            });
            self.focus.focus(window, cx);
        }
        cx.notify();
    }

    /// Asks for a row, a column or a text.
    pub fn ask_for(&mut self, ask: Ask, window: &mut Window, cx: &mut Context<Self>) {
        if self.grid.is_none() {
            return;
        }
        let hint = tr(match ask {
            Ask::Row => "results.goto_row",
            Ask::Column => "results.goto_column",
            Ask::Find => "results.find",
        });
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(hint));
        let subscription = cx.subscribe_in(&input, window, |this, input, event, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                let text = input.read(cx).value().to_string();
                this.answer_bar(&text, window, cx);
            }
        });
        input.update(cx, |input, cx| input.focus(window, cx));
        let replacement = (ask == Ask::Find && !self.read_only).then(|| {
            cx.new(|cx| InputState::new(window, cx).placeholder(tr("results.replace_with")))
        });
        self.modes.bar = Some(Bar {
            ask,
            input,
            replacement,
            _subscription: subscription,
        });
        cx.notify();
    }

    fn close_bar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.modes.bar = None;
        match (&self.grid, self.modes.presentation) {
            (Some(grid), Presentation::Grid) => {
                let grid = grid.clone();
                grid.update(cx, |view, cx| {
                    view.state.update(cx, |state, cx| {
                        state.focus_handle(cx).focus(window, cx);
                    });
                });
            }
            _ => self.focus.focus(window, cx),
        }
        cx.notify();
    }

    /// Goes where the text of the field names. Finding stays open for the next match.
    pub fn answer_bar(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(bar), Some(grid)) = (&self.modes.bar, self.shown_grid()) else {
            return;
        };
        let ask = bar.ask;
        let found = destination(&grid.read(cx).state.read(cx).delegate().grid, ask, text);
        let Some(place) = found else {
            return;
        };
        grid.update(cx, |view, cx| {
            view.go_to(place, cx);
            view.state.update(cx, |state, cx| {
                state.scroll_to_col(place.column + 1, cx);
            });
        });
        if ask != Ask::Find {
            self.close_bar(window, cx);
        }
    }

    /// Replaces the text of "Find" in the cell under the cursor, or in every loaded cell.
    pub fn replace_found(&mut self, all: bool, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(bar), Some(grid)) = (&self.modes.bar, self.shown_grid()) else {
            return;
        };
        let Some(replacement) = &bar.replacement else {
            return;
        };
        let text = bar.input.read(cx).value().to_string();
        let with = replacement.read(cx).value().to_string();
        if text.is_empty() || Policy::of(cx).edit {
            return;
        }
        grid.update(cx, |view, cx| {
            view.change(cx, |grid| _ = grid.replace(&text, &with, all));
        });
        if !all {
            self.answer_bar(&text, window, cx);
        }
    }

    fn field(&mut self, by: isize, cx: &mut Context<Self>) {
        if let Some(grid) = self.shown_grid() {
            grid.update(cx, |view, cx| view.step(0, by, false, cx));
        }
    }

    fn row(&mut self, to: impl FnOnce(usize, usize) -> usize, cx: &mut Context<Self>) {
        self.go(to, cx);
    }

    /// Ctrl+C outside the grid: the value of the record, or the whole text.
    fn copy_shown(&mut self, cx: &mut Context<Self>) {
        let Some(grid) = self.shown_grid() else {
            return;
        };
        if Policy::of(cx).copy {
            return;
        }
        let text = match self.modes.presentation {
            Presentation::Text => {
                let grid = &grid.read(cx).state.read(cx).delegate().grid;
                Some(grid.text_view(0..grid.rows()))
            }
            _ => {
                let grid = &grid.read(cx).state.read(cx).delegate().grid;
                grid.copy(CopyFormat::Tabs, false).ok()
            }
        };
        if let Some(text) = text {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    pub fn copy_to_clipboard_as(&mut self, kind: Kind, cx: &mut Context<Self>) {
        let Some(grid) = self.shown_grid() else {
            return;
        };
        if Policy::of(cx).copy {
            return;
        }
        match copy_as(&grid.read(cx).state.read(cx).delegate().grid, kind) {
            Ok(text) => cx.write_to_clipboard(ClipboardItem::new_string(text)),
            Err(message) => cx.emit(ResultsEvent::Grid(GridEvent::EditRefused(
                message.to_string(),
            ))),
        }
    }

    /// The keys of the presentations, for the element around the result.
    pub(super) fn mode_actions<E: InteractiveElement>(element: E, cx: &mut Context<Self>) -> E {
        element
            .on_action(cx.listener(|this, _: &ToggleRecord, window, cx| {
                this.switch(Presentation::Record, window, cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleText, window, cx| {
                this.switch(Presentation::Text, window, cx);
            }))
            .on_action(cx.listener(|this, _: &GotoRow, window, cx| {
                this.ask_for(Ask::Row, window, cx);
            }))
            .on_action(cx.listener(|this, _: &GotoColumn, window, cx| {
                this.ask_for(Ask::Column, window, cx);
            }))
            .on_action(cx.listener(|this, _: &FindText, window, cx| {
                this.ask_for(Ask::Find, window, cx);
            }))
            .on_action(cx.listener(|this, _: &CloseBar, window, cx| this.close_bar(window, cx)))
            .on_action(cx.listener(|this, _: &FirstRow, _, cx| this.row(|_, _| 0, cx)))
            .on_action(cx.listener(|this, _: &PreviousRow, _, cx| {
                this.row(|row, _| row.saturating_sub(1), cx);
            }))
            .on_action(cx.listener(|this, _: &NextRow, _, cx| {
                this.row(|row, last| (row + 1).min(last), cx);
            }))
            .on_action(cx.listener(|this, _: &LastRow, _, cx| this.row(|_, last| last, cx)))
            .on_action(cx.listener(|this, _: &PreviousField, _, cx| this.field(-1, cx)))
            .on_action(cx.listener(|this, _: &NextField, _, cx| this.field(1, cx)))
            .on_action(cx.listener(|this, _: &CopyShown, _, cx| this.copy_shown(cx)))
    }

    pub(super) fn bar_view(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let bar = self.modes.bar.as_ref()?;
        Some(
            h_flex()
                .key_context("ResultBar")
                .p_1()
                .border_b_1()
                .border_color(cx.theme().border)
                .gap_1()
                .child(div().w(px(280.)).child(Input::new(&bar.input)))
                .when_some(bar.replacement.as_ref(), |row, replacement| {
                    let replace = |id: &'static str, all: bool, cx: &mut Context<Self>| {
                        Button::new(id).small().label(tr(id)).on_click(cx.listener(
                            move |this, _, window, cx| this.replace_found(all, window, cx),
                        ))
                    };
                    row.child(div().w(px(200.)).child(Input::new(replacement)))
                        .child(replace("results.replace", false, cx))
                        .child(replace("results.replace_all", true, cx))
                })
                .into_any_element(),
        )
    }

    /// The record or the text view, `None` while the grid is shown.
    pub(super) fn mode_view(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let grid = self.shown_grid()?;
        let inner = match self.modes.presentation {
            Presentation::Grid => return None,
            Presentation::Record => self.record_view(&grid, cx),
            Presentation::Text => self.text_lines(&grid, cx),
        };
        Some(
            div()
                .id("result-view")
                .key_context(CONTEXT)
                .track_focus(&self.focus)
                .flex_1()
                .min_h_0()
                .child(inner)
                .into_any_element(),
        )
    }

    fn record_view(&self, grid: &Entity<GridView>, cx: &mut Context<Self>) -> AnyElement {
        let data = &grid.read(cx).state.read(cx).delegate().grid;
        let cursor = data.selection.as_ref().map(|s| s.cursor);
        let cursor = cursor.unwrap_or(Place { row: 0, column: 0 });
        let fields: Vec<(SharedString, Option<SharedString>)> = data
            .record(cursor.row)
            .into_iter()
            .map(|(name, value)| {
                let name = SharedString::from(name.to_owned());
                (name, value.map(SharedString::from))
            })
            .collect();
        let rows = fields.into_iter().enumerate().map(|(at, (name, value))| {
            let grid = grid.clone();
            let row = cursor.row;
            h_flex()
                .id(("field", at))
                .items_start()
                .gap_2()
                .px_2()
                .when(at == cursor.column, |line| line.bg(cx.theme().table_active))
                .child(
                    div()
                        .w(px(220.))
                        .flex_shrink_0()
                        .text_color(cx.theme().muted_foreground)
                        .child(name),
                )
                .child(match value {
                    Some(value) => div().flex_1().child(value),
                    None => div()
                        .flex_1()
                        .text_color(cx.theme().muted_foreground)
                        .child(NULL_LABEL),
                })
                .on_click(move |_, _, cx| {
                    grid.update(cx, |view, cx| view.go_to(Place { row, column: at }, cx));
                })
        });
        v_flex()
            .id("record")
            .size_full()
            .overflow_y_scroll()
            .text_sm()
            .children(rows)
            .into_any_element()
    }

    fn text_lines(&mut self, grid: &Entity<GridView>, cx: &mut Context<Self>) -> AnyElement {
        let delegate = grid.read(cx).state.read(cx).delegate();
        let made = (self.serial, delegate.revision);
        let lines = match &self.modes.text {
            Some((of, lines)) if *of == made => lines.clone(),
            _ => {
                let text = delegate.grid.text_view(0..delegate.grid.rows());
                let lines: Rc<Vec<SharedString>> = Rc::new(
                    text.lines()
                        .map(|line| SharedString::from(line.to_owned()))
                        .collect(),
                );
                self.modes.text = Some((made, lines.clone()));
                lines
            }
        };
        uniform_list("result-text", lines.len(), move |range, _, _| {
            range
                .map(|at| div().whitespace_nowrap().px_2().child(lines[at].clone()))
                .collect()
        })
        .size_full()
        .text_sm()
        .font_family(cx.theme().mono_font_family.clone())
        .into_any_element()
    }
}

/// "View", "Columns", "Rows" and "Copy as" of the menu of the result.
pub(super) fn menu(
    menu: PopupMenu,
    view: WeakEntity<ResultsView>,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    type Entry = (&'static str, fn() -> Box<dyn Action>);
    const VIEW: [Entry; 5] = [
        ("results.record", || Box::new(ToggleRecord)),
        ("results.text", || Box::new(ToggleText)),
        ("results.goto_row", || Box::new(GotoRow)),
        ("results.goto_column", || Box::new(GotoColumn)),
        ("results.find", || Box::new(FindText)),
    ];
    const COLUMNS: [Entry; 12] = [
        ("results.select_column", || Box::new(grid::SelectColumns)),
        ("results.move_left", || Box::new(grid::MoveColumnLeft)),
        ("results.move_right", || Box::new(grid::MoveColumnRight)),
        ("results.pin", || Box::new(grid::PinColumns)),
        ("results.unpin", || Box::new(grid::UnpinColumns)),
        ("results.hide_columns", || Box::new(grid::HideColumns)),
        ("results.hide_empty", || Box::new(grid::HideEmptyColumns)),
        ("results.show_columns", || Box::new(grid::ShowColumns)),
        ("results.toggle_nested", || Box::new(grid::ToggleNested)),
        ("results.fit_columns", || Box::new(grid::FitColumns)),
        ("results.fit_screen", || Box::new(grid::FitScreen)),
        ("results.copy_names", || Box::new(grid::CopyColumnNames)),
    ];
    const ROWS: [Entry; 9] = [
        ("results.select_row", || Box::new(grid::SelectRows)),
        ("results.add_before", || Box::new(grid::AddRowBefore)),
        ("results.duplicate_before", || {
            Box::new(grid::DuplicateRowBefore)
        }),
        ("results.copy_above", || Box::new(grid::CopyFromAbove)),
        ("results.copy_below", || Box::new(grid::CopyFromBelow)),
        ("results.paste", || Box::new(grid::Paste)),
        ("results.set_default", || Box::new(grid::SetDefault)),
        ("results.generate_uuid", || Box::new(grid::GenerateUuid)),
        ("results.copy_numbers", || Box::new(grid::CopyRowNumbers)),
    ];
    let Some(grid) = view.upgrade().and_then(|view| view.read(cx).grid.clone()) else {
        return menu;
    };
    // the actions of the entries go to the grid, not to the menu which has the focus
    let menu = menu.action_context(grid.focus_handle(cx));
    let submenu = |menu: PopupMenu,
                   title: &str,
                   entries: &'static [Entry],
                   window: &mut Window,
                   cx: &mut Context<PopupMenu>| {
        menu.submenu(tr(title), window, cx, move |mut menu, _, _| {
            for (key, action) in entries {
                menu = menu.menu(tr(key), action());
            }
            menu
        })
    };
    let menu = submenu(menu, "results.view_menu", &VIEW, window, cx);
    let menu = submenu(menu, "results.columns_menu", &COLUMNS, window, cx);
    let menu = submenu(menu, "results.rows_menu", &ROWS, window, cx);
    let menu = menu
        .menu(tr("copy.title"), Box::new(grid::AdvancedCopy))
        .menu(tr("paste.title"), Box::new(grid::AdvancedPaste));
    menu.submenu(tr("results.copy_as"), window, cx, move |mut menu, _, _| {
        const KINDS: [(&str, Kind); 6] = [
            ("SQL", Kind::Sql),
            ("JSON", Kind::Json),
            ("XML", Kind::Xml),
            ("HTML", Kind::Html),
            ("Markdown", Kind::Markdown),
            ("TXT", Kind::Txt),
        ];
        for (label, kind) in KINDS {
            let view = view.clone();
            menu = menu.item(PopupMenuItem::new(label).on_click(move |_, _, cx| {
                _ = view.update(cx, |view, cx| view.copy_to_clipboard_as(kind, cx));
            }));
        }
        menu
    })
}
