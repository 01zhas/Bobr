//! "Explain analyze": the statement really runs, its plan with the real times is shown, and what
//! it changed is rolled back.

use std::sync::atomic::Ordering;

use bobr_jdbc::execution::{Event, Transaction};
use bobr_jdbc::script::Connection as Statements;
use bobr_providers::pg;
use bobr_sql::analysis::Grammar;
use bobr_sql::script::Outcome;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::v_flex;
use gpui_kit::prelude::*;
use gpui_kit::{Context, SharedString, Window, div, px};

use super::MainWindow;
use super::console::Reserved;
use crate::i18n::tr;
use crate::layout::commands::ExplainAnalyze;
use crate::transfer::export::repeatable;

/// Runs the explaining statement on the session of the connection and takes its changes back.
fn run(reserved: &Reserved, sql: &str) -> (Result<pg::Plan, String>, u64) {
    let mut connection = Statements {
        worker: &reserved.active.worker,
        session: reserved.active.session,
        generation: reserved.active.generation,
        operation: reserved.operation,
        grammar: Grammar::PostgreSql,
        page_rows: 1000,
    };
    let cancel = reserved.cancel.clone();
    let mut said = String::new();
    let mut execute = |connection: &mut Statements<'_>, sql: &str| {
        let canceled = || cancel.load(Ordering::Relaxed);
        let outcome = connection.execute(sql, &canceled, &mut |event| {
            if let Event::Rows(rows) = event {
                let text = rows.first().and_then(|row| row.first()?.text());
                said = text.unwrap_or_default().to_owned();
            }
        });
        match outcome {
            Outcome::Completed { .. } => Ok(()),
            Outcome::Failed(failure) => Err(failure.message),
            Outcome::Unknown(message) => Err(message),
            Outcome::Canceled => Err(tr("console.canceled")),
        }
    };
    let fault = |fault: bobr_transfer::database::Fault| format!("{fault:?}");
    let result = if reserved.auto_commit {
        use bobr_transfer::database::Target as _;
        connection
            .transaction(Transaction::AutoCommit(false))
            .map_err(fault)
            .and_then(|()| {
                let explained = execute(&mut connection, sql);
                // never switched back on an open transaction: that would commit it
                connection
                    .transaction(Transaction::Rollback)
                    .and_then(|()| connection.transaction(Transaction::AutoCommit(true)))
                    .map_err(fault)
                    .and(explained)
            })
    } else {
        execute(&mut connection, "savepoint bobr_explain").and_then(|()| {
            let explained = execute(&mut connection, sql);
            // a canceled statement is rolled back too
            cancel.store(false, Ordering::Relaxed);
            execute(&mut connection, "rollback to savepoint bobr_explain")
                .and_then(|()| execute(&mut connection, "release savepoint bobr_explain"))
                .and(explained)
        })
    };
    let plan = result.and_then(|()| {
        pg::parse_plan(&said).ok_or_else(|| "The query plan could not be read".to_owned())
    });
    (plan, connection.operation)
}

/// The tree as lines: a node below its parent, indented, with what the server says about it.
fn lines(plan: &pg::Plan) -> Vec<String> {
    fn add(node: &pg::Node, depth: usize, lines: &mut Vec<String>) {
        let property = |name: &str| {
            let found = node.properties.iter().find(|(key, _)| key == name);
            found.map(|(_, value)| value.as_str())
        };
        let mut label = "  ".repeat(depth) + &node.kind;
        if let Some(relation) = property("Relation Name") {
            label = format!("{label} on {relation}");
        }
        let rest: Vec<String> = node
            .properties
            .iter()
            .filter(|(key, value)| {
                !["Relation Name", "Parent Relationship"].contains(&key.as_str())
                    && value != "false"
                    && value != "0"
            })
            .map(|(key, value)| format!("{key}: {value}"))
            .collect();
        lines.push(format!("{label}  ({})", rest.join("; ")));
        for child in &node.children {
            add(child, depth + 1, lines);
        }
    }
    let mut found = Vec::new();
    add(&plan.root, 0, &mut found);
    found.extend(
        plan.summary
            .iter()
            .map(|(key, value)| format!("{key}: {value}")),
    );
    found
}

impl MainWindow {
    pub(super) fn explain_analyze(
        &mut self,
        _: &ExplainAnalyze,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let statement = self.statement(cx);
        let Some(sql) = statement.and_then(|text| pg::analyze_sql(&text).ok()) else {
            self.report(tr("console.one_statement"), window, cx);
            return;
        };
        let Some(generation) = self.open_for(Self::active_editor(cx).as_ref(), cx) else {
            self.report(tr("console.no_profile"), window, cx);
            return;
        };
        let generation = generation.generation;
        // what only reads is run without a question
        let statement = sql.trim_start_matches(pg::ANALYZE);
        if repeatable(statement) {
            return self.analyze(generation, sql, window, cx);
        }
        let this = cx.weak_entity();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let (this, sql) = (this.clone(), sql.clone());
            alert
                .title(tr("command.analyze"))
                .description(tr("console.analyze_text"))
                .ok_text(tr("command.execute"))
                .show_cancel(true)
                .on_ok(move |_, window, cx| {
                    let (this, sql) = (this.clone(), sql.clone());
                    window.defer(cx, move |window, cx| {
                        _ = this.update(cx, |this, cx| this.analyze(generation, sql, window, cx));
                    });
                    true
                })
        });
    }

    fn analyze(
        &mut self,
        generation: u64,
        sql: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(reserved) = self.reserve(generation, window, cx) else {
            return;
        };
        let task = cx.background_spawn(async move { run(&reserved, &sql) });
        cx.spawn_in(window, async move |this, cx| {
            let (plan, operation) = task.await;
            _ = this.update_in(cx, |this, window, cx| {
                this.release(generation, operation, cx);
                match plan {
                    Ok(plan) => show(lines(&plan), window, cx),
                    Err(message) => this.report(message, window, cx),
                }
            });
        })
        .detach();
    }
}

fn show(lines: Vec<String>, window: &mut Window, cx: &mut Context<MainWindow>) {
    let lines: Vec<SharedString> = lines.into_iter().map(Into::into).collect();
    window.open_dialog(cx, move |dialog, _, _| {
        dialog.title(tr("command.analyze")).w(px(900.)).child(
            v_flex()
                .id("plan")
                .max_h(px(480.))
                .overflow_scroll()
                .text_xs()
                .children(lines.iter().map(|line| div().child(line.clone()))),
        )
    });
}
