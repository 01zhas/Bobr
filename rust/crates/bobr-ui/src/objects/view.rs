//! The properties window of one object: a tab for each page, read when first shown.

use std::collections::HashMap;
use std::sync::Arc;

use gpui_kit::component::{
    ActiveTheme as _, Sizable as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Editor, EditorState},
    tab::{Tab, TabBar},
    table::{Column, DataTable, TableDelegate, TableState},
    v_flex,
};
use gpui_kit::prelude::*;
use gpui_kit::{App, Context, Entity, Global, Window, div, px};

use super::{Content, ObjectRef, Page, Sheet, Source, key_columns};
use crate::components::icon;
use crate::i18n::tr;

/// The page each object was left on, until the program ends.
#[derive(Default)]
struct LastPage(HashMap<ObjectRef, Page>);

impl Global for LastPage {}

struct Rows {
    sheet: Sheet,
    /// Names which get the key icon: the columns of the primary key.
    keys: Vec<String>,
}

impl TableDelegate for Rows {
    fn columns_count(&self, _: &App) -> usize {
        self.sheet.columns.len()
    }

    fn rows_count(&self, _: &App) -> usize {
        self.sheet.rows.len()
    }

    fn column(&self, col_ix: usize, _: &App) -> Column {
        let name = &self.sheet.columns[col_ix];
        let width = match name.as_str() {
            "definition" | "value" => 480.,
            _ => 160.,
        };
        Column::new(name.clone(), property(name)).width(px(width))
    }

    fn render_td(
        &mut self,
        row_ix: usize,
        col_ix: usize,
        _: &mut Window,
        _: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        let text = self.sheet.rows[row_ix][col_ix].clone();
        let text = match self.sheet.columns[col_ix].as_str() {
            // the form names its rows the way the headers of a list are named
            "property" => property(&text),
            _ => text,
        };
        let key = col_ix == 0 && self.keys.contains(&text);
        h_flex()
            .gap_1()
            .when(key, |cell| cell.child(icon("key")))
            .child(text)
    }
}

/// The catalog name of a property, or the name itself when the catalog has none.
fn property(name: &str) -> String {
    let key = format!("objects.property.{name}");
    let text = tr(&key);
    if text.ends_with(&key) {
        name.to_owned()
    } else {
        text
    }
}

enum Shown {
    Table(Entity<TableState<Rows>>),
    Script(Entity<EditorState>),
}

pub struct ObjectView {
    object: ObjectRef,
    source: Arc<dyn Source>,
    page: Page,
    /// The pages read since the last refresh.
    pages: HashMap<Page, Content>,
    shown: Option<Shown>,
    /// Answers of reads which began before a refresh are dropped.
    generation: u64,
}

impl ObjectView {
    pub fn new(
        object: ObjectRef,
        source: Arc<dyn Source>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let pages = Page::of(object.kind);
        let page = cx
            .default_global::<LastPage>()
            .0
            .get(&object)
            .copied()
            .filter(|page| pages.contains(page))
            .unwrap_or(Page::Properties);
        let mut view = Self {
            object,
            source,
            page,
            pages: HashMap::new(),
            shown: None,
            generation: 0,
        };
        view.show(page, window, cx);
        view
    }

    pub fn object(&self) -> &ObjectRef {
        &self.object
    }

    pub fn page(&self) -> Page {
        self.page
    }

    /// What the page on screen holds.
    pub fn content(&self) -> &Content {
        self.pages.get(&self.page).unwrap_or(&Content::Loading)
    }

    pub fn show(&mut self, page: Page, window: &mut Window, cx: &mut Context<Self>) {
        self.page = page;
        cx.default_global::<LastPage>()
            .0
            .insert(self.object.clone(), page);
        if self.pages.contains_key(&page) {
            self.build(window, cx);
        } else {
            self.load(page, window, cx);
        }
        cx.notify();
    }

    /// Reads everything anew.
    pub fn refresh(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.generation += 1;
        self.pages.clear();
        self.show(self.page, window, cx);
    }

    fn load(&mut self, page: Page, window: &mut Window, cx: &mut Context<Self>) {
        let first = match page {
            Page::Dependencies => Some(Content::Unsupported),
            _ => None,
        };
        self.pages
            .insert(page, first.clone().unwrap_or(Content::Loading));
        self.build(window, cx);
        if first.is_some() {
            return;
        }
        let (object, source) = (self.object.clone(), self.source.clone());
        let read = cx.background_spawn(async move {
            let content = match page.request(&object) {
                Some((path, request)) => Content::of(page, source.load(path, request)),
                None => match source.ddl(&object) {
                    Ok(script) => Content::Script(script),
                    Err(error) => Content::Failed(error.to_string()),
                },
            };
            // the key icons of the columns
            let keys = match (page, Page::Keys.request(&object)) {
                (Page::Columns, Some((path, request)))
                    if object.kind == bobr_catalog::ObjectKind::Table =>
                {
                    primary_key(&Content::of(Page::Keys, source.load(path, request)))
                }
                _ => Vec::new(),
            };
            (content, keys)
        });
        let generation = self.generation;
        cx.spawn_in(window, async move |this, cx| {
            let (content, keys) = read.await;
            _ = this.update_in(cx, |this, window, cx| {
                if this.generation != generation {
                    return;
                }
                this.pages.insert(page, content);
                if this.page == page {
                    this.build(window, cx);
                    if let Some(Shown::Table(table)) = &this.shown {
                        table.update(cx, |table, _| table.delegate_mut().keys = keys);
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// The table or the editor of the page on screen.
    fn build(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.shown = match self.pages.get(&self.page) {
            Some(Content::Rows { sheet, .. }) => {
                let rows = Rows {
                    sheet: sheet.clone(),
                    keys: Vec::new(),
                };
                Some(Shown::Table(cx.new(|cx| {
                    TableState::new(rows, window, cx).col_selectable(false)
                })))
            }
            Some(Content::Script(script)) => {
                let script = script.clone();
                Some(Shown::Script(cx.new(|cx| {
                    EditorState::new(window, cx)
                        .language("sql")
                        .line_number(true)
                        .searchable(true)
                        .soft_wrap(false)
                        .default_value(script)
                })))
            }
            _ => None,
        };
    }

    fn body(&self, cx: &App) -> gpui_kit::AnyElement {
        let message = |text: String| {
            div()
                .p_2()
                .text_color(cx.theme().muted_foreground)
                .child(text)
                .into_any_element()
        };
        match (self.content(), &self.shown) {
            (Content::Loading, _) => message(tr("objects.loading")),
            (Content::Empty, _) => message(tr("objects.empty")),
            (Content::Unsupported, _) => message(tr("objects.unsupported")),
            (Content::Denied(error), _) => message(format!("{}: {error}", tr("objects.denied"))),
            (Content::Failed(error), _) => message(format!("{}: {error}", tr("objects.failed"))),
            (Content::Rows { partial, .. }, Some(Shown::Table(table))) => v_flex()
                .size_full()
                .when(*partial, |body| body.child(message(tr("objects.partial"))))
                .child(div().flex_1().min_h_0().child(DataTable::new(table)))
                .into_any_element(),
            (Content::Script(_), Some(Shown::Script(state))) => div()
                .size_full()
                .font_family(cx.theme().mono_font_family.clone())
                .child(Editor::new(state).h_full().bordered(false).readonly(true))
                .into_any_element(),
            _ => div().into_any_element(),
        }
    }
}

/// The columns of the primary key among the rows of the Keys page.
fn primary_key(keys: &Content) -> Vec<String> {
    let Content::Rows { sheet, .. } = keys else {
        return Vec::new();
    };
    let Some(at) = sheet.columns.iter().position(|c| c == "definition") else {
        return Vec::new();
    };
    sheet
        .rows
        .iter()
        .flat_map(|row| key_columns(&row[at]))
        .collect()
}

impl Render for ObjectView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let pages = Page::of(self.object.kind);
        let selected = pages.iter().position(|page| *page == self.page);
        let tabs = TabBar::new("pages")
            .selected_index(selected.unwrap_or_default())
            .children(pages.iter().map(|page| Tab::new().label(tr(page.title()))))
            .on_click(cx.listener(|this, index: &usize, window, cx| {
                if let Some(page) = Page::of(this.object.kind).get(*index) {
                    this.show(*page, window, cx);
                }
            }));
        let name = format!("{}.{}", self.object.schema, self.object.name);
        v_flex()
            .size_full()
            .child(
                h_flex()
                    .px_2()
                    .py_1()
                    .gap_2()
                    .child(icon(match self.object.kind {
                        bobr_catalog::ObjectKind::View => "view",
                        bobr_catalog::ObjectKind::Procedure => "script",
                        bobr_catalog::ObjectKind::Schema => "folder",
                        _ => "table",
                    }))
                    .child(div().flex_1().child(name))
                    .child(
                        Button::new("refresh")
                            .small()
                            .ghost()
                            .label(tr("objects.refresh"))
                            .on_click(cx.listener(|this, _, window, cx| this.refresh(window, cx))),
                    ),
            )
            .child(tabs)
            .child(div().flex_1().min_h_0().child(self.body(cx)))
    }
}
