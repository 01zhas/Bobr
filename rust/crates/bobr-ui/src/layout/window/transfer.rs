//! Opening the export and import dialogs and running what they ask for.
//!
//! A job which needs the database holds the session of the connection, like a statement of a
//! script, and the Cancel of the toolbar stops it as well.

use std::sync::Arc;

use bobr_data::Value;
use bobr_data::changes::{Dialect, literal};
use bobr_jdbc::execution::{Event, Transaction};
use bobr_jdbc::script::Connection as Statements;
use bobr_jdbc::supervisor::Session;
use bobr_sql::analysis::Grammar;
use bobr_sql::script::Outcome;
use bobr_transfer::database::{self, Plan, Settings, Target};
use gpui_kit::component::WindowExt as _;
use gpui_kit::prelude::*;
use gpui_kit::{App, Context, Entity, Window, px};

use super::console::Reserved;
use super::{Connect, ExportQuery, MainWindow, Shared};
use crate::connection;
use crate::i18n::tr;
use crate::objects::ObjectRef;
use crate::policy::Policy;
use crate::tasks::saved::{Action, Store, Task as SavedTask};
use crate::transfer::export::{
    self, ExportForm, ExportFrom, ExportJob, ExportRequested, Scope, repeatable,
};
use crate::transfer::import::{self, ImportForm, ImportJob, ImportRequested, IntoTable, loaded};
use crate::transfer::pragma::Pragma;
use crate::transfer::{Job, Load, Progress};

/// Rows of one page of a statement which is run for a transfer.
const PAGE_ROWS: u64 = 1000;

/// The session of the database, and whether it commits by itself. Another database than that of
/// the connection has a session of its own, which the user does not switch to manual commit.
fn session_of(reserved: &Reserved, database: Option<&str>) -> Result<(Session, bool), String> {
    let session = reserved.active.session_of(database)?;
    Ok((session, database.is_some() || reserved.auto_commit))
}

fn statements(reserved: &Reserved, session: Session) -> Statements<'_> {
    Statements {
        worker: &reserved.active.worker,
        session,
        generation: reserved.active.generation,
        operation: reserved.operation,
        grammar: Grammar::PostgreSql,
        page_rows: PAGE_ROWS,
    }
}

fn quoted(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

/// Name and type of each column of the table.
fn columns_of(
    connection: &mut Statements<'_>,
    table: &str,
) -> Result<Vec<(String, String)>, String> {
    let mut columns = Vec::new();
    let sql = format!("SELECT * FROM {table} LIMIT 0");
    let outcome = connection.execute(&sql, &|| false, &mut |event| {
        if let Event::Columns(found) = event {
            columns = found.into_iter().map(|c| (c.name, c.type_name)).collect();
        }
    });
    match outcome {
        Outcome::Completed { .. } if !columns.is_empty() => Ok(columns),
        Outcome::Failed(failure) => Err(failure.message),
        Outcome::Unknown(message) => Err(message),
        _ => Err(tr("transfer.no_table")),
    }
}

/// Writes the rows of `source` into the table of the connection `reserved`, into the columns
/// with the same names. Returns the report and what releases the connection.
fn copy_into(
    reserved: Reserved,
    table: &str,
    create: Option<&(String, Vec<(String, String)>)>,
    load: Load,
    renames: &[(String, String)],
    source: &mut dyn bobr_transfer::Source,
    progress: &Progress,
) -> (String, Option<(u64, u64)>) {
    let generation = reserved.active.generation;
    let mut connection = statements(&reserved, reserved.active.session);
    let canceled = || {
        progress.cancel.load(std::sync::atomic::Ordering::Relaxed)
            || reserved.cancel.load(std::sync::atomic::Ordering::Relaxed)
    };
    let (schema, name) = export::split_name(table);
    let full = match schema {
        Some(schema) => format!("{}.{}", quoted(schema), quoted(name)),
        None => quoted(name),
    };
    let found = match create {
        Some((_, columns)) => Ok(columns.clone()),
        None => columns_of(&mut connection, &full),
    };
    let plan = found.and_then(|found| {
        let columns = source
            .columns()
            .iter()
            .enumerate()
            .filter_map(|(at, column)| {
                let renamed = renames.iter().find(|(from, _)| *from == column.name);
                let name = renamed.map_or(&column.name, |(_, to)| to);
                (!name.is_empty()).then_some((at, &column.name, name))
            })
            .map(|(at, column, name)| {
                // the types of a table which is created are those of the source
                let wanted = if create.is_some() { column } else { name };
                let (_, type_name) = found
                    .iter()
                    .find(|(found, _)| found == wanted)
                    .ok_or_else(|| format!("{} {name}", tr("transfer.no_column")))?;
                Ok(database::Column {
                    name: name.clone(),
                    type_name: type_name.clone(),
                    source: at,
                })
            })
            .collect::<Result<Vec<_>, String>>()?;
        let plan = Plan::copy(schema, name, &columns).map_err(|error| error.to_string())?;
        let plan = match create {
            Some((statement, _)) => plan.creating(statement.clone()),
            None => plan,
        };
        loaded(plan, load, &mut connection)
    });
    let report = match plan {
        Ok(plan) => {
            let report = database::import(
                &mut database::Copied::new(source),
                &plan,
                &Settings::default(),
                &mut connection,
                &canceled,
                &mut |rows| {
                    progress
                        .rows
                        .store(rows, std::sync::atomic::Ordering::Relaxed)
                },
            );
            let mut report = import::said(&report);
            if !reserved.auto_commit
                && let Err(fault) = connection.transaction(Transaction::AutoCommit(false))
            {
                report = format!("{report}\n{fault:?}");
            }
            report
        }
        Err(message) => message,
    };
    (report, Some((generation, connection.operation)))
}

/// Keeps exports as tasks of the connection.
fn export_saver(active: &connection::Active, database: Option<&str>, cx: &App) -> export::Saver {
    let store = Store::new(cx.global::<Shared>().data.root());
    let (project, connection) = (active.project.clone(), active.id.clone());
    let database = database.unwrap_or_default().to_owned();
    Arc::new(move |name, kept| {
        store.save(SavedTask {
            name: name.to_owned(),
            project: project.clone(),
            connection: connection.clone(),
            database: database.clone(),
            programs: String::new(),
            folder: String::new(),
            action: Action::Export(kept),
        })
    })
}

/// Keeps imports as tasks of the connection.
fn import_saver(active: &connection::Active, database: Option<&str>, cx: &App) -> import::Saver {
    let store = Store::new(cx.global::<Shared>().data.root());
    let (project, connection) = (active.project.clone(), active.id.clone());
    let database = database.unwrap_or_default().to_owned();
    Arc::new(move |name, kept| {
        store.save(SavedTask {
            name: name.to_owned(),
            project: project.clone(),
            connection: connection.clone(),
            database: database.clone(),
            programs: String::new(),
            folder: String::new(),
            action: Action::Import(kept),
        })
    })
}

impl MainWindow {
    /// "Export data" of the tab of results.
    pub(super) fn export_rows(
        &mut self,
        number: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (Some(grid), Some((sql, generation))) = (
            self.console.grid_of(number),
            self.console.statement_of(number),
        ) else {
            return;
        };
        let more = grid.read(cx).state.read(cx).delegate().more;
        let from = ExportFrom {
            grid: Some(grid),
            sql: sql.filter(|sql| repeatable(sql)),
            more,
            schema: None,
            name: "export".to_owned(),
            targets: Vec::new(),
            columns: self.console.columns_of_tab(number),
        };
        self.open_export(from, None, generation, window, cx);
    }

    /// "Open with" of a result: the dialog runs the export at once and opens the file.
    pub(super) fn open_result_with(
        &mut self,
        number: usize,
        format: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.export_rows(number, window, cx);
        if let Some(form) = self.export_form() {
            form.update(cx, |form, cx| form.open_with(format, window, cx));
        }
    }

    /// "Export from query": the dialog for the statement at the cursor, which is not run
    /// before the export.
    pub(super) fn export_from_query(
        &mut self,
        _: &ExportQuery,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(statement) = self.statement(cx) else {
            return self.report(tr("console.one_statement"), window, cx);
        };
        if !repeatable(&statement) {
            return self.report(tr("transfer.query_only"), window, cx);
        }
        let Some(editor) = Self::active_editor(cx) else {
            return;
        };
        let Some(active) = self.open_for(Some(&editor), cx) else {
            return self.connect(&Connect, window, cx);
        };
        let from = ExportFrom {
            grid: None,
            sql: Some(statement),
            more: false,
            schema: None,
            name: "export".to_owned(),
            targets: Vec::new(),
            columns: Vec::new(),
        };
        self.open_export(from, None, active.generation, window, cx);
    }

    /// The dialog of the export which `@export` of a script has filled in.
    pub(super) fn export_pragma(
        &mut self,
        sql: String,
        pragma: &Pragma,
        generation: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let from = ExportFrom {
            grid: None,
            sql: Some(sql),
            more: false,
            schema: None,
            name: "export".to_owned(),
            targets: Vec::new(),
            columns: Vec::new(),
        };
        self.open_export(from, None, generation, window, cx);
        if let Some(form) = self.export_form() {
            form.update(cx, |form, cx| form.apply_pragma(pragma, window, cx));
        }
    }

    /// "Export data" or "Import data" of a table of the navigator.
    pub fn transfer_table(
        &mut self,
        object: ObjectRef,
        into: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(active) = connection::active(cx) else {
            return;
        };
        let generation = active.generation;
        let table = format!("{}.{}", quoted(&object.schema), quoted(&object.name));
        let select = format!("SELECT * FROM {table}");
        let (schema, name) = (object.schema.clone(), object.name.clone());
        let export = move |columns| ExportFrom {
            grid: None,
            sql: Some(select),
            more: false,
            schema: Some(schema),
            name,
            targets: Vec::new(),
            columns,
        };
        // The types are read for a table which a copy creates
        let others = connection::global(cx).read(cx).all().len() > 1;
        if !into && !others {
            let from = export(Vec::new());
            return self.open_export(from, object.database, generation, window, cx);
        }
        // Only a name which the statement can hold
        if literal(&Value::Text(table.clone()), Dialect::Postgres).is_none() {
            return;
        }
        let Some(reserved) = self.reserve(generation, window, cx) else {
            return;
        };
        let database = object.database.clone();
        let task = cx.background_spawn(async move {
            match session_of(&reserved, database.as_deref()) {
                Ok((session, _)) => {
                    let mut connection = statements(&reserved, session);
                    let columns = columns_of(&mut connection, &table);
                    (columns, connection.operation)
                }
                Err(message) => (Err(message), reserved.operation),
            }
        });
        cx.spawn_in(window, async move |this, cx| {
            let (columns, operation) = task.await;
            _ = this.update_in(cx, |this, window, cx| {
                this.release(generation, operation, cx);
                match columns {
                    Ok(columns) if !into => {
                        let from = export(columns);
                        this.open_export(from, object.database, generation, window, cx);
                    }
                    Ok(columns) => {
                        let table = IntoTable {
                            schema: object.schema,
                            name: object.name,
                            columns,
                        };
                        this.open_import(table, object.database, generation, window, cx);
                    }
                    Err(message) => this.report(message, window, cx),
                }
            });
        })
        .detach();
    }

    fn open_export(
        &mut self,
        mut from: ExportFrom,
        database: Option<String>,
        generation: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if Policy::of(cx).export {
            return self.report(tr("policy.forbidden"), window, cx);
        }
        let others = connection::global(cx);
        let others = others.read(cx).all().iter();
        from.targets = others
            .filter(|open| open.generation != generation)
            .map(|open| (open.generation, open.name.clone()))
            .collect();
        let root = Self::data(cx).root().to_owned();
        let (grid, sql) = (from.grid.clone(), from.sql.clone());
        let form = cx.new(|cx| ExportForm::new(&root, from, window, cx));
        let mut open = connection::global(cx).read(cx).all().iter();
        if let Some(active) = open.find(|open| open.generation == generation) {
            let catalog = database.clone().unwrap_or_else(|| active.database());
            let (name, project) = (active.name.clone(), active.project.clone());
            let saver = export_saver(active, database.as_deref(), cx);
            form.update(cx, |form, cx| {
                form.set_connection(&name, &catalog, &project);
                form.set_saver(saver, cx);
            });
        }
        cx.subscribe_in(&form, window, move |this, form, event, window, cx| {
            let ExportRequested(job) = event;
            match (job.scope, &sql, &grid) {
                (Scope::Query, Some(sql), _) => {
                    let target = (database.clone(), generation);
                    this.export_query(form, job.clone(), sql.clone(), target, window, cx);
                }
                (scope, _, Some(grid)) => {
                    let delegate = grid.read(cx).state.read(cx).delegate();
                    let selection = scope == Scope::Selection;
                    match export::snapshot(&delegate.grid, selection) {
                        Ok(rows) => this.export_copy(form, job.clone(), rows, window, cx),
                        Err(key) => form.update(cx, |form, cx| form.finished(tr(key), cx)),
                    }
                }
                _ => {}
            }
        })
        .detach();
        self.exporting = Some(form.downgrade());
        window.open_dialog(cx, move |dialog, _, _| {
            dialog
                .title(tr("results.export"))
                .w(px(620.))
                .child(form.clone())
        });
    }

    /// Holds the connection which gets the rows of a copy, if the job is one. `None` is a
    /// connection which cannot be written now.
    fn target_of(
        &mut self,
        job: &ExportJob,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Option<Reserved>> {
        let export::Written::Table { connection, .. } = &job.format else {
            return Some(None);
        };
        let active = connection::global(cx).read(cx).of(*connection);
        // The copy commits on its own, which would end the transaction of the user
        if self.held(active, window, cx) {
            return None;
        }
        self.reserve(*connection, window, cx).map(Some)
    }

    fn export_copy(
        &mut self,
        form: &Entity<ExportForm>,
        job: ExportJob,
        mut rows: export::Snapshot,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(target) = self.target_of(&job, window, cx) else {
            return;
        };
        let progress = Progress::default();
        form.update(cx, |form, cx| form.started(progress.clone(), cx));
        let outcome = progress.clone();
        let task = cx.background_spawn(async move {
            match (&job.format, target) {
                (
                    export::Written::Table {
                        table,
                        create,
                        load,
                        renames,
                        ..
                    },
                    Some(target),
                ) => {
                    let create = create.as_ref();
                    copy_into(target, table, create, *load, renames, &mut rows, &progress)
                }
                _ => (export::write(&job, &mut rows, &progress), None),
            }
        });
        let form = form.clone();
        cx.spawn_in(window, async move |this, cx| {
            let (report, held) = task.await;
            _ = this.update(cx, |this, cx| {
                outcome.hand_over(cx);
                if let Some((generation, operation)) = held {
                    this.release(generation, operation, cx);
                }
                this.log(report.clone(), cx);
                form.update(cx, |form, cx| form.finished(report, cx));
            });
        })
        .detach();
    }

    fn export_query(
        &mut self,
        form: &Entity<ExportForm>,
        job: ExportJob,
        sql: String,
        (database, generation): (Option<String>, u64),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(reserved) = self.reserve(generation, window, cx) else {
            return;
        };
        let Some(target) = self.target_of(&job, window, cx) else {
            self.release(generation, reserved.operation, cx);
            return;
        };
        let progress = Progress {
            cancel: reserved.cancel.clone(),
            ..Progress::default()
        };
        form.update(cx, |form, cx| form.started(progress.clone(), cx));
        let outcome = progress.clone();
        let task = cx.background_spawn(async move {
            let cancel = progress.cancel.clone();
            let canceled = move || cancel.load(std::sync::atomic::Ordering::Relaxed);
            let (session, auto_commit) = match session_of(&reserved, database.as_deref()) {
                Ok(session) => session,
                Err(message) => {
                    let held = target.map(|t| (t.active.generation, t.operation));
                    return (message, reserved.operation, held);
                }
            };
            let mut connection = statements(&reserved, session);
            // With auto commit the driver of PostgreSQL reads the whole result at once; in a
            // transaction it reads page by page.
            if auto_commit
                && let Err(fault) = connection.transaction(Transaction::AutoCommit(false))
            {
                let held = target.map(|t| (t.active.generation, t.operation));
                return (format!("{fault:?}"), connection.operation, held);
            }
            let mut held = None;
            let mut report = match export::Query::start(&mut connection, sql, &canceled) {
                Ok(mut query) => {
                    let mut job = job;
                    if let export::Written::Other { context, .. } = &mut job.format {
                        context.json_columns = query.json.clone();
                    }
                    let report = match (&job.format, target) {
                        (
                            export::Written::Table {
                                table,
                                create,
                                load,
                                renames,
                                ..
                            },
                            Some(target),
                        ) => {
                            let create = create.as_ref();
                            let (report, after) = copy_into(
                                target, table, create, *load, renames, &mut query, &progress,
                            );
                            held = after;
                            report
                        }
                        _ => export::write(&job, &mut query, &progress),
                    };
                    query.close();
                    // one table which fails does not stop the others
                    let mut report = report;
                    for also in &job.also {
                        if canceled() {
                            break;
                        }
                        let said = match export::Query::start(
                            &mut connection,
                            also.sql.clone(),
                            &canceled,
                        ) {
                            Ok(mut query) => {
                                let mut next = job.clone();
                                next.path.clone_from(&also.path);
                                if let export::Written::Other { context, .. } = &mut next.format {
                                    context.table.clone_from(&also.table);
                                    context.json_columns = query.json.clone();
                                }
                                let said = export::write(&next, &mut query, &progress);
                                query.close();
                                said
                            }
                            Err(error) => format!("{}: {error}", also.table),
                        };
                        report = format!("{report}\n{said}");
                    }
                    report
                }
                Err(error) => {
                    held = target.map(|t| (t.active.generation, t.operation));
                    error.to_string()
                }
            };
            if auto_commit && let Err(fault) = connection.transaction(Transaction::AutoCommit(true))
            {
                report = format!("{report}\n{fault:?}");
            }
            (report, connection.operation, held)
        });
        let form = form.clone();
        cx.spawn_in(window, async move |this, cx| {
            let (report, operation, held) = task.await;
            _ = this.update(cx, |this, cx| {
                outcome.hand_over(cx);
                this.release(generation, operation, cx);
                if let Some((generation, operation)) = held {
                    this.release(generation, operation, cx);
                }
                this.log(report.clone(), cx);
                form.update(cx, |form, cx| form.finished(report, cx));
            });
        })
        .detach();
    }

    fn open_import(
        &mut self,
        table: IntoTable,
        database: Option<String>,
        generation: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if Policy::of(cx).import {
            return self.report(tr("policy.forbidden"), window, cx);
        }
        let root = Self::data(cx).root().to_owned();
        let form = cx.new(|cx| ImportForm::new(&root, table, window, cx));
        let mut open = connection::global(cx).read(cx).all().iter();
        if let Some(active) = open.find(|open| open.generation == generation) {
            let saver = import_saver(active, database.as_deref(), cx);
            form.update(cx, |form, cx| form.set_saver(saver, cx));
        }
        cx.subscribe_in(&form, window, move |this, form, event, window, cx| {
            let ImportRequested(job) = event;
            let target = (database.clone(), generation);
            this.import_rows(form, job.clone(), target, window, cx);
        })
        .detach();
        self.importing = Some(form.downgrade());
        window.open_dialog(cx, move |dialog, _, _| {
            dialog
                .title(tr("transfer.import_title"))
                .w(px(620.))
                .child(form.clone())
        });
    }

    fn import_rows(
        &mut self,
        form: &Entity<ImportForm>,
        job: ImportJob,
        (database, generation): (Option<String>, u64),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let active = connection::global(cx).read(cx).of(generation);
        // The import commits on its own, which would end the transaction of the user
        if self.held(active, window, cx) {
            return;
        }
        let Some(reserved) = self.reserve(generation, window, cx) else {
            return;
        };
        let progress = Progress {
            cancel: reserved.cancel.clone(),
            ..Progress::default()
        };
        form.update(cx, |form, cx| form.started(progress.clone(), cx));
        let task = cx.background_spawn(async move {
            let (session, auto_commit) = match session_of(&reserved, database.as_deref()) {
                Ok(session) => session,
                Err(message) => return (message, reserved.operation),
            };
            let mut connection = statements(&reserved, session);
            let mut job = job;
            let prepared = loaded((*job.plan).clone(), job.load, &mut connection);
            let mut report = match prepared {
                Ok(plan) => {
                    job.plan = std::sync::Arc::new(plan);
                    import::write(&job, &mut connection, &progress)
                }
                Err(message) => message,
            };
            if !auto_commit
                && let Err(fault) = connection.transaction(Transaction::AutoCommit(false))
            {
                report = format!("{report}\n{fault:?}");
            }
            (report, connection.operation)
        });
        let form = form.clone();
        cx.spawn_in(window, async move |this, cx| {
            let (report, operation) = task.await;
            _ = this.update(cx, |this, cx| {
                this.release(generation, operation, cx);
                this.log(report.clone(), cx);
                form.update(cx, |form, cx| form.finished(report, cx));
            });
        })
        .detach();
    }

    /// The export dialog which is open, for the tests.
    pub fn export_form(&self) -> Option<Entity<ExportForm>> {
        self.exporting.as_ref()?.upgrade()
    }

    /// The import dialog which is open, for the tests.
    pub fn import_form(&self) -> Option<Entity<ImportForm>> {
        self.importing.as_ref()?.upgrade()
    }
}
