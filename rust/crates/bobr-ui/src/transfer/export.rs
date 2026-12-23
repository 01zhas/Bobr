//! Export of the rows of a result: the loaded or the selected ones as they are on the screen, or
//! all of them by running the query again.

use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

use bobr_core::{Error, ErrorCode};
use bobr_data::{LobSource, Value};
use bobr_jdbc::execution::{Event, Execution};
use bobr_jdbc::script::{Connection, next_page};
use bobr_sql::analysis::{Grammar, parse};
use bobr_sql::ast::{SetExpr, Statement};
use bobr_sql::script::Outcome;
use bobr_transfer::csv::{CsvExport, ExportOptions, HeaderPosition, bom};
use bobr_transfer::{Column, Destination, Options, Source, run};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{ActiveTheme as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{Context, Entity, EventEmitter, Window, div};
use serde_json::json;

use super::{ENCODINGS, Job, Progress, State, choice, encoding, keep, load, row, running_text};
use crate::grid::Grid;
use crate::i18n::tr;

/// Rows of the preview.
const PREVIEW: usize = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    Selection,
    Loaded,
    /// The statement runs again and all of its rows are written.
    Query,
}

impl Scope {
    fn key(self) -> &'static str {
        match self {
            Scope::Selection => "transfer.selection",
            Scope::Loaded => "transfer.loaded",
            Scope::Query => "transfer.query",
        }
    }
}

/// Whether running `sql` again only reads. A function which it calls may still write, so the
/// dialog shows the statement.
pub fn repeatable(sql: &str) -> bool {
    let Ok(Some(statements)) = parse(Grammar::PostgreSql, sql) else {
        return false;
    };
    let [Statement::Query(query)] = statements.as_slice() else {
        return false;
    };
    query.with.is_none()
        && matches!(
            query.body.as_ref(),
            SetExpr::Select(_) | SetExpr::SetOperation { .. }
        )
}

/// Rows which are copied from the screen.
pub struct Snapshot {
    columns: Vec<Column>,
    rows: std::vec::IntoIter<Vec<Value>>,
}

/// The visible columns of all loaded rows, or the selected part of them. The error is the key of
/// a message.
pub fn snapshot(grid: &Grid, selection_only: bool) -> Result<Snapshot, &'static str> {
    let mut columns = grid.columns.visible();
    let ids: Vec<_> = match &grid.selection {
        Some(selection) if selection_only => {
            columns.retain(|c| selection.columns().contains(c));
            selection.row_ids(&grid.table).collect()
        }
        _ if selection_only => return Err("transfer.no_selection"),
        _ => grid.table.order().to_vec(),
    };
    let rows: Vec<Vec<Value>> = ids
        .into_iter()
        .map(|id| {
            let row = grid.table.row(id).ok_or("console.export_partial")?;
            Ok(columns.iter().map(|&c| row[c].clone()).collect())
        })
        .collect::<Result<_, &'static str>>()?;
    Ok(Snapshot {
        columns: columns
            .iter()
            .map(|&c| Column {
                name: grid.columns.names[c].clone(),
            })
            .collect(),
        rows: rows.into_iter(),
    })
}

/// A large value of which only the beginning is here cannot be read.
fn no_lob() -> Result<usize, Error> {
    Ok(0)
}

impl LobSource for Snapshot {
    fn read(&mut self, _: u64, _: u64, _: &mut [u8]) -> Result<usize, Error> {
        no_lob()
    }
}

impl Source for Snapshot {
    fn columns(&self) -> &[Column] {
        &self.columns
    }

    fn next_rows(&mut self) -> Result<Option<Vec<Vec<Value>>>, Error> {
        let batch: Vec<_> = self.rows.by_ref().take(500).collect();
        Ok((!batch.is_empty()).then_some(batch))
    }
}

fn failed(outcome: Outcome) -> Option<Error> {
    let message = match outcome {
        Outcome::Completed { .. } => return None,
        Outcome::Failed(failure) => failure.message,
        Outcome::Canceled => tr("console.canceled"),
        Outcome::Unknown(message) => message,
    };
    Some(Error::new(ErrorCode::Database, message))
}

/// The pages of a statement which is run for the export.
pub struct Query<'a> {
    sql: String,
    columns: Vec<Column>,
    page: Option<Vec<Vec<Value>>>,
    open: Option<Execution>,
    canceled: &'a dyn Fn() -> bool,
}

impl<'a> Query<'a> {
    /// Runs the statement up to its first page.
    pub fn start(
        connection: &mut Connection<'_>,
        sql: String,
        canceled: &'a dyn Fn() -> bool,
    ) -> Result<Self, Error> {
        let mut columns = Vec::new();
        let mut rows = Vec::new();
        let (outcome, open) = connection.execute_open(&sql, canceled, &mut |event| match event {
            Event::Columns(found) => {
                columns = found.into_iter().map(|c| Column { name: c.name }).collect();
            }
            Event::Rows(page) => rows.extend(page),
            _ => {}
        });
        if let Some(error) = failed(outcome) {
            return Err(error);
        }
        Ok(Self {
            sql,
            columns,
            page: Some(rows),
            open,
            canceled,
        })
    }

    /// Closes a result which was not read to its end.
    pub fn close(&mut self) {
        if let Some(mut open) = self.open.take() {
            open.close();
        }
    }
}

impl LobSource for Query<'_> {
    fn read(&mut self, _: u64, _: u64, _: &mut [u8]) -> Result<usize, Error> {
        no_lob()
    }
}

impl Source for Query<'_> {
    fn columns(&self) -> &[Column] {
        &self.columns
    }

    fn next_rows(&mut self) -> Result<Option<Vec<Vec<Value>>>, Error> {
        if let Some(page) = self.page.take() {
            return Ok(Some(page));
        }
        let Some(open) = self.open.take() else {
            return Ok(None);
        };
        let mut rows = Vec::new();
        let (outcome, open) = next_page(&self.sql, open, self.canceled, &mut |event| {
            if let Event::Rows(page) = event {
                rows.extend(page);
            }
        });
        self.open = open;
        match failed(outcome) {
            Some(error) => Err(error),
            None => Ok(Some(rows)),
        }
    }
}

/// What the dialog asks for.
#[derive(Debug, Clone)]
pub struct ExportJob {
    pub scope: Scope,
    pub path: PathBuf,
    pub csv: ExportOptions,
    pub files: Options,
}

/// Writes the rows of `source` and says what was written, or why nothing was.
pub fn write(job: &ExportJob, source: &mut dyn Source, progress: &Progress) -> String {
    let mut format = match CsvExport::new(job.csv.clone()) {
        Ok(format) => format,
        Err(error) => return error.to_string(),
    };
    let written = run(
        source,
        &mut format,
        Destination::File(job.path.clone()),
        &job.files,
        &|| progress.cancel.load(Ordering::Relaxed),
        &mut |rows| progress.rows.store(rows, Ordering::Relaxed),
    );
    match written {
        Ok(report) => {
            let files: Vec<_> = report
                .files
                .iter()
                .map(|file| file.display().to_string())
                .collect();
            format!(
                "{} {}. {} {}",
                tr("transfer.written"),
                report.rows,
                tr("console.exported"),
                files.join(", ")
            )
        }
        Err(failed) if failed.canceled => tr("transfer.export_canceled"),
        Err(failed) => format!("{}: {}", job.path.display(), failed.error),
    }
}

#[derive(Debug, Clone)]
pub struct ExportRequested(pub ExportJob);

pub struct ExportForm {
    root: PathBuf,
    /// The rows of the screen, when the export comes from a result.
    grid: Option<Entity<crate::grid::GridView>>,
    /// The statement which can run again.
    sql: Option<String>,
    scopes: Vec<Scope>,
    scope: Scope,
    /// The result has rows which are not loaded.
    more: bool,
    tsv: bool,
    header: bool,
    bom: bool,
    zip: bool,
    overwrite: bool,
    encoding: usize,
    path: Entity<InputState>,
    null: Entity<InputState>,
    split: Entity<InputState>,
    state: State,
}

impl EventEmitter<ExportRequested> for ExportForm {}

impl Job for ExportForm {
    fn state(&mut self) -> &mut State {
        &mut self.state
    }
}

/// Where the rows of an export come from.
pub struct ExportFrom {
    pub grid: Option<Entity<crate::grid::GridView>>,
    pub sql: Option<String>,
    pub more: bool,
    /// The suggested name of the file, without its extension.
    pub name: String,
}

impl ExportForm {
    pub fn new(root: &Path, from: ExportFrom, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let kept = load(root, "export");
        let flag = |name: &str, default| kept[name].as_bool().unwrap_or(default);
        let selected = from.grid.as_ref().is_some_and(|grid| {
            let grid = &grid.read(cx).state.read(cx).delegate().grid;
            // one cell is where the cursor is, not a choice of rows
            grid.selection
                .as_ref()
                .is_some_and(|s| s.columns().len() > 1 || s.row_ids(&grid.table).nth(1).is_some())
        });
        let mut scopes = Vec::new();
        if from.grid.is_some() {
            scopes.extend([Scope::Loaded, Scope::Selection]);
        }
        if from.sql.is_some() {
            scopes.push(Scope::Query);
        }
        let scope = match scopes.first() {
            _ if selected => Scope::Selection,
            Some(&first) => first,
            None => Scope::Loaded,
        };
        let tsv = flag("tsv", false);
        let folder = std::env::home_dir().unwrap_or_default();
        let extension = if tsv { "tsv" } else { "csv" };
        let suggested = folder.join(format!("{}.{extension}", from.name));
        let mut input =
            |value: String| cx.new(|cx| InputState::new(window, cx).default_value(value));
        let path = input(suggested.to_string_lossy().into_owned());
        let null = input(kept["null"].as_str().unwrap_or_default().to_owned());
        let split = input(kept["split_mb"].as_str().unwrap_or_default().to_owned());
        let name = kept["encoding"].as_str().unwrap_or_default();
        Self {
            root: root.to_owned(),
            grid: from.grid,
            sql: from.sql,
            scopes,
            scope,
            more: from.more,
            tsv,
            header: flag("header", true),
            bom: flag("bom", false),
            zip: flag("zip", false),
            overwrite: false,
            encoding: ENCODINGS.iter().position(|e| *e == name).unwrap_or(0),
            path,
            null,
            split,
            state: State::Editing,
        }
    }

    pub fn set_scope(&mut self, scope: Scope, cx: &mut Context<Self>) {
        if self.scopes.contains(&scope) {
            self.scope = scope;
            cx.notify();
        }
    }

    pub fn scope(&self) -> Scope {
        self.scope
    }

    pub fn set_path(&mut self, path: &str, window: &mut Window, cx: &mut Context<Self>) {
        let path = path.to_owned();
        self.path
            .update(cx, |input, cx| input.set_value(path, window, cx));
    }

    /// The report, when the run has ended.
    pub fn report(&self) -> Option<&str> {
        match &self.state {
            State::Done(report) => Some(report),
            _ => None,
        }
    }

    fn options(&self, cx: &gpui_kit::App) -> ExportOptions {
        let mut options = ExportOptions {
            encoding: encoding(ENCODINGS[self.encoding]),
            null_string: self.null.read(cx).value().to_string(),
            ..ExportOptions::default()
        };
        if self.tsv {
            options.delimiter = "\t".to_owned();
        }
        if !self.header {
            options.header = HeaderPosition::None;
        }
        options
    }

    /// Checks the settings and asks the window to run them.
    pub fn start(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.state, State::Editing) {
            return;
        }
        let csv = self.options(cx);
        let split = self.split.read(cx).value().trim().to_owned();
        let split_bytes = match split.parse::<u64>() {
            Ok(megabytes) if megabytes > 0 => Some(megabytes.saturating_mul(1 << 20)),
            _ if split.is_empty() => None,
            _ => return self.finished(tr("transfer.bad_number"), cx),
        };
        let files = Options {
            split_bytes,
            zip: self.zip,
            prefix: if self.bom {
                bom(csv.encoding).to_vec()
            } else {
                Vec::new()
            },
            replace: self.overwrite,
        };
        let path = PathBuf::from(self.path.read(cx).value().as_ref());
        keep(
            &self.root,
            "export",
            json!({
                "tsv": self.tsv,
                "header": self.header,
                "bom": self.bom,
                "zip": self.zip,
                "null": csv.null_string,
                "split_mb": split,
                "encoding": ENCODINGS[self.encoding],
            }),
        );
        cx.emit(ExportRequested(ExportJob {
            scope: self.scope,
            path,
            csv,
            files,
        }));
    }

    /// The first lines of the file, of the rows which are loaded.
    fn preview(&self, cx: &gpui_kit::App) -> Option<String> {
        let grid = self.grid.as_ref()?;
        let grid = &grid.read(cx).state.read(cx).delegate().grid;
        let mut rows = snapshot(grid, self.scope == Scope::Selection).ok()?;
        rows.rows = rows.rows.take(PREVIEW).collect::<Vec<_>>().into_iter();
        // the preview is shown as UTF-8 whatever the file will be
        let mut format = CsvExport::new(ExportOptions {
            encoding: bobr_transfer::csv::UTF_8,
            ..self.options(cx)
        })
        .ok()?;
        let mut out = Vec::new();
        let options = Options::default();
        run(
            &mut rows,
            &mut format,
            Destination::Stream(&mut out),
            &options,
            &|| false,
            &mut |_| {},
        )
        .ok()?;
        Some(String::from_utf8_lossy(&out).into_owned())
    }
}

impl Render for ExportForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let close = Button::new("close")
            .label(tr("transfer.close"))
            .on_click(|_, window, cx| window.close_dialog(cx));
        let buttons = h_flex().gap_2().justify_end();
        let form = v_flex().gap_2();
        match &self.state {
            State::Done(report) => return form.child(report.clone()).child(buttons.child(close)),
            State::Running(progress) => {
                let cancel = progress.cancel.clone();
                return form.child(running_text(progress)).child(
                    buttons.child(
                        Button::new("stop")
                            .label(tr("button.cancel"))
                            .on_click(move |_, _, _| cancel.store(true, Ordering::Relaxed)),
                    ),
                );
            }
            State::Editing => {}
        }
        let this = cx.entity();
        let flag = |id: &'static str, key: &str, on: bool, set: fn(&mut Self, bool)| {
            Checkbox::new(id)
                .label(tr(key))
                .checked(on)
                .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                    set(this, *checked);
                    cx.notify();
                }))
        };
        let scopes = self.scopes.iter().map(|s| tr(s.key())).collect();
        let current = self.scopes.iter().position(|s| *s == self.scope);
        let scope = choice(
            "scope",
            scopes,
            current.unwrap_or(0),
            this.clone(),
            |this: &mut Self, at, cx| this.set_scope(this.scopes[at], cx),
        );
        let format = choice(
            "format",
            vec!["CSV".to_owned(), "TSV".to_owned()],
            usize::from(self.tsv),
            this.clone(),
            |this: &mut Self, at, _| this.tsv = at == 1,
        );
        let encodings = ENCODINGS.map(str::to_owned).to_vec();
        let encoding = choice(
            "encoding",
            encodings,
            self.encoding,
            this,
            |this: &mut Self, at, _| this.encoding = at,
        );
        let note = match self.scope {
            Scope::Query => self.sql.clone(),
            Scope::Loaded if self.more => Some(tr("transfer.more_rows")),
            _ => None,
        };
        let muted = cx.theme().muted_foreground;
        let preview = (self.scope != Scope::Query)
            .then(|| self.preview(cx))
            .flatten();
        form.child(row(tr("transfer.source"), scope))
            .children(note.map(|note| div().text_xs().text_color(muted).child(note)))
            .child(row(tr("transfer.format"), format))
            .child(row(tr("transfer.encoding"), encoding))
            .child(row(tr("transfer.null"), Input::new(&self.null)))
            .child(row(tr("transfer.split"), Input::new(&self.split)))
            .child(
                h_flex()
                    .gap_3()
                    .child(flag("header", "transfer.header", self.header, |t, on| {
                        t.header = on
                    }))
                    .child(flag("bom", "transfer.bom", self.bom, |t, on| t.bom = on))
                    .child(flag("zip", "transfer.zip", self.zip, |t, on| t.zip = on)),
            )
            .child(row(tr("console.export_path"), Input::new(&self.path)))
            .child(flag(
                "overwrite",
                "transfer.overwrite",
                self.overwrite,
                |t, on| t.overwrite = on,
            ))
            .children(preview.map(|text| {
                div()
                    .text_xs()
                    .text_color(muted)
                    .max_h(gpui_kit::px(120.))
                    .overflow_hidden()
                    .child(text)
            }))
            .child(
                buttons
                    .child(
                        Button::new("export")
                            .label(tr("results.export"))
                            .primary()
                            .on_click(cx.listener(|this, _, _, cx| this.start(cx))),
                    )
                    .child(close),
            )
    }
}

#[cfg(test)]
mod tests {
    use bobr_data::Table;

    use super::*;

    #[test]
    fn only_a_reading_statement_runs_again() {
        for sql in ["select * from t", "select 1 union select 2"] {
            assert!(repeatable(sql), "{sql}");
        }
        for sql in [
            "update t set v = 1 returning *",
            "with x as (delete from t returning *) select * from x",
            "select 1; select 2",
            "not sql",
        ] {
            assert!(!repeatable(sql), "{sql}");
        }
    }

    #[test]
    fn the_rows_of_the_screen_are_copied_as_they_are_shown() {
        let mut table = Table::new(2, 1 << 20);
        let text = |t: &str| Value::Text(t.into());
        let rows = vec![
            vec![Value::Int(1), Value::Null],
            vec![Value::Int(2), text("=1+1")],
        ];
        table.append(rows).expect("the rows fit");
        let mut grid = Grid::new(table, vec!["id".into(), "txt".into()]);
        assert_eq!(
            snapshot(&grid, true).err(),
            Some("transfer.no_selection"),
            "nothing is selected"
        );
        grid.columns.hide(0);
        let mut all = snapshot(&grid, false).expect("loaded rows");
        assert_eq!(all.columns()[0].name, "txt");
        assert_eq!(
            all.next_rows().unwrap(),
            Some(vec![vec![Value::Null], vec![text("=1+1")]])
        );
        assert_eq!(all.next_rows().unwrap(), None);
    }
}
