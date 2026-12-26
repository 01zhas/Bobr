//! The properties window of one object: a tab for each page, read when first shown.

use std::collections::HashMap;
use std::sync::Arc;

use bobr_catalog::Request;
use bobr_catalog::compare::{Name, Schema};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Sizable as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Editor, EditorState, Input, InputEvent, InputState},
    tab::{Tab, TabBar},
    table::{Column, DataTable, TableDelegate, TableState},
    v_flex,
};
use gpui_kit::prelude::*;
use gpui_kit::{App, Context, Entity, Global, Subscription, Window, div, px};

use super::{
    Action, Content, Matrix, ObjectRef, Page, Sheet, Source, compare, key_columns, source_text,
    statement,
};
use crate::components::icon;
use crate::i18n::tr;
use crate::layout::panels::Shared;
use crate::settings::model::{NAVIGATOR_SQL_PREVIEW, NAVIGATOR_TABLE_GRID, Scope};

/// The page each object was left on, until the program ends.
#[derive(Default)]
struct LastPage(HashMap<ObjectRef, Page>);

impl Global for LastPage {}

struct Rows {
    sheet: Sheet,
    /// Names which get the key icon: the columns of the primary key.
    keys: Vec<String>,
    /// Lines between the columns.
    grid: bool,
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
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        let text = self.sheet.rows[row_ix][col_ix].clone();
        let text = match self.sheet.columns[col_ix].as_str() {
            // the form names its rows the way the headers of a list are named
            "property" => property(&text),
            _ => text,
        };
        let key = col_ix == 0 && self.keys.contains(&text);
        let line = cx.theme().table_row_border;
        h_flex()
            .gap_1()
            .when(self.grid, |cell| {
                cell.size_full().border_r_1().border_color(line)
            })
            .when(key, |cell| cell.child(icon("key")))
            .child(text)
    }
}

/// A switch of the preferences, off when the window has no settings.
fn switched_on(key: &str, cx: &App) -> bool {
    cx.try_global::<Shared>()
        .is_some_and(|shared| shared.data.values().effective(&Scope::Global, key) == true)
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

/// A change the user is filling in. Nothing is sent until it is confirmed.
struct Form {
    action: Action,
    fields: Vec<Entity<InputState>>,
    /// The text being edited, for [`Action::Source`].
    editor: Option<Entity<EditorState>>,
    /// The statement is at the database.
    running: bool,
    /// What the database said about the last try.
    error: Option<String>,
    _subscriptions: Vec<Subscription>,
}

enum Shown {
    Table(Entity<TableState<Rows>>),
    Script(Entity<EditorState>),
}

/// The tools which DBeaver keeps as tasks.
fn maintenance(action: Action) -> bool {
    matches!(
        action,
        Action::Truncate
            | Action::Vacuum
            | Action::Analyze
            | Action::Refresh
            | Action::Enable
            | Action::Disable
    )
}

/// Keeps a statement as a task: its name and the statement.
pub type KeepTask = Arc<dyn Fn(&str, &str) -> Result<(), String>>;

pub struct ObjectView {
    keep: Option<KeepTask>,
    object: ObjectRef,
    source: Arc<dyn Source>,
    page: Page,
    /// The pages read since the last refresh.
    pages: HashMap<Page, Content>,
    /// The roles of the server, for the rows of the matrix of rights.
    roles: Vec<String>,
    shown: Option<Shown>,
    /// Answers of reads which began before a refresh are dropped.
    generation: u64,
    form: Option<Form>,
    dropped: bool,
    /// The schema to compare with, on the page of a schema.
    other: Entity<InputState>,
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
            keep: None,
            object,
            source,
            page,
            pages: HashMap::new(),
            roles: Vec::new(),
            shown: None,
            generation: 0,
            form: None,
            dropped: false,
            other: cx.new(|cx| {
                InputState::new(window, cx).placeholder(tr("objects.field.other_schema"))
            }),
        };
        // the changes need the type of the object, which is among its properties
        if page != Page::Properties {
            view.load(Page::Properties, window, cx);
        }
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

    /// Opens the form of a change.
    pub fn begin(&mut self, action: Action, window: &mut Window, cx: &mut Context<Self>) {
        let mut subscriptions = Vec::new();
        let fields = action
            .fields()
            .iter()
            .map(|label| {
                let input = cx.new(|cx| InputState::new(window, cx).placeholder(tr(label)));
                if matches!(
                    *label,
                    "objects.field.password" | "objects.field.mapping_options"
                ) {
                    input.update(cx, |input, cx| input.set_masked(true, window, cx));
                }
                subscriptions.push(cx.subscribe(&input, |_, _, event: &InputEvent, cx| {
                    if matches!(event, InputEvent::Change) {
                        cx.notify();
                    }
                }));
                input
            })
            .collect();
        let editor = (action == Action::Source).then(|| {
            let text = match self.pages.get(&Page::Properties) {
                Some(Content::Rows { sheet, .. }) => source_text(&self.object, sheet),
                _ => String::new(),
            };
            cx.new(|cx| {
                EditorState::new(window, cx)
                    .language("sql")
                    .line_number(true)
                    .soft_wrap(false)
                    .default_value(text)
            })
        });
        self.form = Some(Form {
            action,
            fields,
            editor,
            running: false,
            error: None,
            _subscriptions: subscriptions,
        });
        cx.notify();
    }

    pub fn fill(&mut self, field: usize, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(editor) = self.form.as_ref().and_then(|form| form.editor.as_ref()) {
            editor.update(cx, |editor, cx| {
                editor.set_value(text.to_owned(), window, cx)
            });
            cx.notify();
        } else if let Some(input) = self.form.as_ref().and_then(|form| form.fields.get(field)) {
            input.update(cx, |input, cx| input.set_value(text.to_owned(), window, cx));
            cx.notify();
        }
    }

    fn texts(&self, cx: &App) -> Vec<String> {
        if let Some(editor) = self.form.as_ref().and_then(|form| form.editor.as_ref()) {
            return vec![editor.read(cx).value().to_string()];
        }
        let fields = self.form.iter().flat_map(|form| &form.fields);
        fields
            .map(|field| field.read(cx).value().to_string())
            .collect()
    }

    fn type_name(&self) -> &str {
        let Some(Content::Rows { sheet, .. }) = self.pages.get(&Page::Properties) else {
            return "";
        };
        let row = sheet.rows.iter().find(|row| row[0] == "type");
        row.map_or("", |row| row[1].as_str())
    }

    /// The statement the open form would run, or why there is none. A password is not shown.
    pub fn preview(&self, cx: &App) -> Option<Result<String, String>> {
        let form = self.form.as_ref()?;
        let mut texts = self.texts(cx);
        let secret = match form.action {
            Action::Password => Some(0),
            Action::UserMapping => Some(1),
            _ => None,
        };
        if let Some(text) = secret
            .and_then(|at| texts.get_mut(at))
            .filter(|t| !t.is_empty())
        {
            *text = "***".to_owned();
        }
        let sql = statement(&self.object, self.type_name(), form.action, &texts);
        Some(sql.map_err(tr))
    }

    /// What the database said about the last try.
    pub fn problem(&self) -> Option<&str> {
        self.form.as_ref()?.error.as_deref()
    }

    /// Closes the form. Nothing was sent.
    pub fn cancel(&mut self, cx: &mut Context<Self>) {
        // a statement which is on its way cannot be taken back by closing the form
        if self.form.as_ref().is_some_and(|form| !form.running) {
            self.form = None;
            cx.notify();
        }
    }

    /// Runs the statement of the preview.
    /// The rights of the object by role, on the page of the privileges.
    pub fn matrix(&self) -> Option<Matrix> {
        match self.pages.get(&self.page) {
            Some(Content::Rows { sheet, .. }) if self.page == Page::Privileges => {
                Matrix::new(self.object.kind, sheet, &self.roles)
            }
            _ => None,
        }
    }

    /// A click in the matrix: the form which gives the right, or takes it away, filled in.
    pub fn toggle(&mut self, role: &str, right: &str, window: &mut Window, cx: &mut Context<Self>) {
        let matrix = self.matrix();
        let held = matrix.is_some_and(|matrix| {
            let at = matrix.rights.iter().position(|one| *one == right);
            let row = matrix.roles.iter().find(|(name, _)| name == role);
            at.zip(row)
                .is_some_and(|(at, (_, cells))| cells[at].is_some())
        });
        let action = if held { Action::Revoke } else { Action::Grant };
        self.begin(action, window, cx);
        self.fill(0, right, window, cx);
        self.fill(1, role, window, cx);
    }

    fn matrix_view(&self, matrix: Matrix, cx: &mut Context<Self>) -> gpui_kit::AnyElement {
        let cell = |text: String| div().w(px(96.)).child(text);
        let head = h_flex()
            .child(div().w(px(160.)))
            .children(matrix.rights.iter().map(|right| cell((*right).to_owned())));
        let rows = matrix
            .roles
            .into_iter()
            .enumerate()
            .map(|(row, (role, cells))| {
                let buttons = matrix.rights.iter().zip(cells).enumerate();
                h_flex()
                    .child(div().w(px(160.)).child(role.clone()))
                    .children(buttons.map(|(at, (right, held))| {
                        let role = role.clone();
                        let label = match held {
                            None => "·",
                            Some(false) => "✓",
                            Some(true) => "✓+",
                        };
                        div().w(px(96.)).child(
                            Button::new(("right", row * matrix.rights.len() + at))
                                .xsmall()
                                .ghost()
                                .label(label)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.toggle(&role, right, window, cx);
                                })),
                        )
                    }))
            });
        v_flex()
            .id("matrix")
            .max_h(px(260.))
            .overflow_y_scroll()
            .p_2()
            .text_xs()
            .child(head)
            .children(rows)
            .into_any_element()
    }

    pub fn set_keep(&mut self, keep: KeepTask) {
        self.keep = Some(keep);
    }

    /// Saves the statement of the open form as a task, when it is one of the maintenance tools.
    pub fn save_task(&mut self, cx: &mut Context<Self>) {
        let (Some(keep), Some(action)) = (
            self.keep.clone(),
            self.form.as_ref().map(|form| form.action),
        ) else {
            return;
        };
        if !maintenance(action) {
            return;
        }
        let texts = self.texts(cx);
        let Ok(sql) = statement(&self.object, self.type_name(), action, &texts) else {
            return;
        };
        let name = format!(
            "{} {}.{}",
            tr(action.title()),
            self.object.schema,
            self.object.name
        );
        let saved = keep(&name, &sql);
        if let Some(form) = &mut self.form {
            form.error = Some(saved.err().unwrap_or_else(|| tr("tasks.saved")));
        }
        cx.notify();
    }

    pub fn confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(action) = self.form.as_ref().map(|form| form.action) else {
            return;
        };
        let texts = self.texts(cx);
        let Ok(sql) = statement(&self.object, self.type_name(), action, &texts) else {
            return;
        };
        let Some(form) = self.form.as_mut().filter(|form| !form.running) else {
            return;
        };
        form.running = true;
        form.error = None;
        cx.notify();
        let source = self.source.clone();
        let run = cx.background_spawn(async move { source.apply(&sql) });
        cx.spawn_in(window, async move |this, cx| {
            let result = run.await;
            _ = this.update_in(cx, |this, window, cx| match result {
                Ok(()) => {
                    this.form = None;
                    match action {
                        Action::Drop => {
                            this.dropped = true;
                            cx.notify();
                        }
                        Action::Rename => {
                            this.object.name = texts[0].clone();
                            this.refresh(window, cx);
                        }
                        _ => this.refresh(window, cx),
                    }
                }
                Err(error) => {
                    if let Some(form) = &mut this.form {
                        form.running = false;
                        form.error = Some(error.to_string());
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Whether the object was dropped here.
    pub fn is_dropped(&self) -> bool {
        self.dropped
    }

    fn actions(&self, cx: &mut Context<Self>) -> gpui_kit::AnyElement {
        let buttons = Action::of(&self.object, self.type_name())
            .iter()
            .map(|action| {
                let action = *action;
                Button::new(action.title())
                    .xsmall()
                    .ghost()
                    .label(tr(action.title()))
                    .on_click(
                        cx.listener(move |this, _, window, cx| this.begin(action, window, cx)),
                    )
            });
        h_flex()
            .px_2()
            .gap_1()
            .flex_wrap()
            .children(buttons)
            .into_any_element()
    }

    fn form_view(&self, form: &Form, cx: &mut Context<Self>) -> gpui_kit::AnyElement {
        let preview = self.preview(cx);
        // an editor shows its own text, and does not tell of each change
        let ready = (form.editor.is_some() || matches!(preview, Some(Ok(_)))) && !form.running;
        let text = match preview {
            _ if form.editor.is_some() => String::new(),
            Some(Ok(_)) if !switched_on(NAVIGATOR_SQL_PREVIEW, cx) => String::new(),
            Some(Ok(sql)) => sql,
            Some(Err(why)) => why,
            None => String::new(),
        };
        let fields = form
            .fields
            .iter()
            .map(|field| div().w(px(240.)).child(Input::new(field).small()));
        v_flex()
            .p_2()
            .gap_2()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(
                h_flex()
                    .gap_2()
                    .child(tr(form.action.title()))
                    .children(fields),
            )
            .when_some(form.editor.as_ref(), |view, editor| {
                view.child(
                    div()
                        .h(px(320.))
                        .font_family(cx.theme().mono_font_family.clone())
                        .child(Editor::new(editor).h_full()),
                )
            })
            .child(
                div()
                    .font_family(cx.theme().mono_font_family.clone())
                    .child(text),
            )
            .when(form.action.irreversible(), |view| {
                view.child(
                    div()
                        .text_color(cx.theme().danger)
                        .child(tr("objects.irreversible")),
                )
            })
            .when_some(form.error.clone(), |view, error| {
                view.child(div().text_color(cx.theme().danger).child(error))
            })
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("execute")
                            .small()
                            .primary()
                            .disabled(!ready)
                            .label(tr("objects.execute"))
                            .on_click(cx.listener(|this, _, window, cx| this.confirm(window, cx))),
                    )
                    .when(self.keep.is_some() && maintenance(form.action), |row| {
                        row.child(
                            Button::new("save-task")
                                .small()
                                .disabled(!ready)
                                .label(tr("tasks.save"))
                                .on_click(cx.listener(|this, _, _, cx| this.save_task(cx))),
                        )
                    })
                    .child(
                        Button::new("cancel")
                            .small()
                            .disabled(form.running)
                            .label(tr("button.cancel"))
                            .on_click(cx.listener(|this, _, _, cx| this.cancel(cx))),
                    ),
            )
            .into_any_element()
    }

    /// Compares the schema of the window with the one called `name`.
    pub fn compare_with(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.other
            .update(cx, |input, cx| input.set_value(name.to_owned(), window, cx));
        self.pages.remove(&Page::Compare);
        self.show(Page::Compare, window, cx);
    }

    fn load(&mut self, page: Page, window: &mut Window, cx: &mut Context<Self>) {
        let first = match page {
            // only the dependents of a table or a view are known
            Page::Dependencies
                if matches!(
                    self.object.kind,
                    bobr_catalog::ObjectKind::Procedure | bobr_catalog::ObjectKind::Aggregate
                ) =>
            {
                Some(Content::Unsupported)
            }
            Page::Compare if self.other.read(cx).value().trim().is_empty() => Some(Content::Empty),
            _ => None,
        };
        self.pages
            .insert(page, first.clone().unwrap_or(Content::Loading));
        self.build(window, cx);
        if first.is_some() {
            return;
        }
        let (object, source) = (self.object.clone(), self.source.clone());
        let other = self.other.read(cx).value().trim().to_string();
        let read = cx.background_spawn(async move {
            let script = |script: Result<String, bobr_core::Error>| match script {
                Ok(script) => Content::Script(script),
                Err(error) => Content::Failed(error.to_string()),
            };
            let content = match (page, page.request(&object)) {
                (_, Some((path, request))) => Content::of(page, source.load(path, request)),
                (Page::Compare, None) => script(schemas(&*source, &object.name, &other)),
                (Page::Dependencies, None) => match source.snapshot(&object.schema) {
                    Ok(snapshot) => dependents(&snapshot, &object),
                    Err(error) => Content::Failed(error.to_string()),
                },
                _ => script(source.ddl(&object)),
            };
            // the key icons of the columns
            let keys = match (page, Page::Keys.request(&object)) {
                (Page::Columns, Some((path, request)))
                    if matches!(
                        object.kind,
                        bobr_catalog::ObjectKind::Table | bobr_catalog::ObjectKind::ForeignTable
                    ) =>
                {
                    primary_key(&Content::of(Page::Keys, source.load(path, request)))
                }
                _ => Vec::new(),
            };
            let roles = match page {
                Page::Privileges if object.kind != bobr_catalog::ObjectKind::Role => {
                    let request = Request::List(bobr_catalog::ObjectKind::Role);
                    match Content::of(Page::Properties, source.load(Vec::new(), request)) {
                        Content::Rows { sheet, .. } => {
                            sheet.rows.into_iter().map(|row| row[0].clone()).collect()
                        }
                        _ => Vec::new(),
                    }
                }
                _ => Vec::new(),
            };
            (content, keys, roles)
        });
        let generation = self.generation;
        cx.spawn_in(window, async move |this, cx| {
            let (content, keys, roles) = read.await;
            _ = this.update_in(cx, |this, window, cx| {
                if this.generation != generation {
                    return;
                }
                this.pages.insert(page, content);
                if page == Page::Privileges {
                    this.roles = roles;
                }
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
                    grid: switched_on(NAVIGATOR_TABLE_GRID, cx),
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
            _ if self.dropped => message(tr("objects.dropped")),
            (Content::Loading, _) => message(tr("objects.loading")),
            (Content::Empty, _) if self.page == Page::Compare => {
                message(tr("objects.compare.hint"))
            }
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

/// The tables with a foreign key to the object and the views which read it. Marked as partial:
/// functions, triggers and policies which use it are not found.
fn dependents(snapshot: &Schema, object: &ObjectRef) -> Content {
    let name = Name::new(&*object.schema, &*object.name);
    let rows = snapshot
        .dependents(&name)
        .into_iter()
        .map(|found| vec![found.name.clone(), found.schema.clone()])
        .collect();
    Content::Rows {
        sheet: Sheet {
            columns: vec!["name".to_owned(), "schema".to_owned()],
            rows,
        },
        partial: true,
    }
}

/// The script between two schemas of the same database.
fn schemas(source: &dyn Source, this: &str, other: &str) -> Result<String, bobr_core::Error> {
    let mine = source.snapshot(this)?;
    let theirs = source.snapshot(other)?;
    if !theirs.namespaces.contains(other) {
        return Err(bobr_core::Error::new(
            bobr_core::ErrorCode::InvalidArgument,
            format!("There is no schema {other}"),
        ));
    }
    Ok(compare(mine, this, theirs, other))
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
        let name = match self.object.kind {
            bobr_catalog::ObjectKind::Schema => self.object.name.clone(),
            // a foreign server has its wrapper there, which is not a part of its name
            _ if self.object.schema.is_empty()
                || self.object.kind == bobr_catalog::ObjectKind::ForeignServer =>
            {
                self.object.name.clone()
            }
            _ => format!("{}.{}", self.object.schema, self.object.name),
        };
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
            .when(!self.dropped, |view| view.child(self.actions(cx)))
            .when_some(self.form.as_ref(), |view, form| {
                view.child(self.form_view(form, cx))
            })
            .child(tabs)
            .when(self.page == Page::Compare, |view| {
                view.child(
                    h_flex()
                        .p_2()
                        .gap_2()
                        .child(div().w(px(240.)).child(Input::new(&self.other).small()))
                        .child(
                            Button::new("compare")
                                .small()
                                .primary()
                                .label(tr("objects.page.compare"))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    let name = this.other.read(cx).value().to_string();
                                    this.compare_with(&name, window, cx);
                                })),
                        ),
                )
            })
            .when_some(self.matrix(), |view, matrix| {
                view.child(self.matrix_view(matrix, cx))
            })
            .child(div().flex_1().min_h_0().child(self.body(cx)))
    }
}
