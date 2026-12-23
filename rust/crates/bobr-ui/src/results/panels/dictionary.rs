//! The values which the selected cell can take, `ReferenceValueEditor` of DBeaver: the rows which
//! its foreign key refers to, each with its description, or the labels of its enum type.
//! PostgreSQL only, for a result of one table and a key of one column.

use std::collections::HashMap;

use bobr_data::Value;
use bobr_data::changes::{self, Dialect};
use gpui_kit::component::{
    Selectable as _, Sizable as _,
    button::{Button, ButtonVariants as _},
    input::{Input, InputEvent, InputState},
    v_flex,
};
use gpui_kit::prelude::*;
use gpui_kit::{Context, Entity, Subscription, Window, div};

use super::{Rows, message};
use crate::grid::Grid;
use crate::i18n::tr;
use crate::layout::window::save::source_table;
use crate::results::ResultsView;

const KEYS: &str = "dictionary.keys";
const VALUES: &str = "dictionary.values";
const LABELS: &str = "dictionary.labels";
/// `dictionary.max.rows`
const SHOWN: usize = 200;
/// `DBVEntity.DEFAULT_DESCRIPTION_COLUMN_PATTERNS`
const PATTERNS: &str = "'title','name','label','display','displayname','description','comment',\
                        'remark','information','email'";

/// A foreign key of one column.
#[derive(Debug, Clone, PartialEq)]
struct Key {
    column: String,
    /// The referred table, written as SQL takes it.
    table: String,
    referred: String,
    /// The column which describes a row; the referred one when the table has no better.
    description: String,
}

/// The keys of the table, each with the column of the referred table which describes its rows:
/// a text column of 4 to 999 characters, the one which matches the earliest pattern.
fn keys_query(table: &str) -> Option<String> {
    let table = changes::literal(&Value::Text(table.to_owned()), Dialect::Postgres)?;
    Some(format!(
        "SELECT o.attname::text, k.confrelid::regclass::text, f.attname::text, \
         coalesce((SELECT a.attname::text FROM pg_catalog.pg_attribute a \
         JOIN pg_catalog.pg_type t ON t.oid = a.atttypid \
         WHERE a.attrelid = k.confrelid AND a.attnum > 0 AND NOT a.attisdropped \
         AND a.attnum <> f.attnum AND t.typcategory = 'S' \
         AND (a.atttypmod < 0 OR a.atttypmod - 4 BETWEEN 4 AND 999) \
         ORDER BY (SELECT min(p.n) FROM unnest(ARRAY[{PATTERNS}]) WITH ORDINALITY AS p(s, n) \
         WHERE position(p.s IN lower(a.attname)) > 0) NULLS LAST, a.attname::text COLLATE \"C\" \
         LIMIT 1), f.attname::text) \
         FROM pg_catalog.pg_constraint k \
         JOIN pg_catalog.pg_attribute o ON o.attrelid = k.conrelid AND o.attnum = k.conkey[1] \
         JOIN pg_catalog.pg_attribute f ON f.attrelid = k.confrelid AND f.attnum = k.confkey[1] \
         WHERE k.contype = 'f' AND cardinality(k.conkey) = 1 \
         AND k.conrelid = pg_catalog.to_regclass({table})"
    ))
}

/// The labels of the enum type of the column, in their order; no rows for another type.
fn enum_query(table: &str, column: &str) -> Option<String> {
    let literal = |text: &str| changes::literal(&Value::Text(text.to_owned()), Dialect::Postgres);
    let (table, column) = (literal(table)?, literal(column)?);
    Some(format!(
        "SELECT e.enumlabel::text FROM pg_catalog.pg_attribute a \
         JOIN pg_catalog.pg_type t ON t.oid = a.atttypid \
         JOIN pg_catalog.pg_enum e \
         ON e.enumtypid = CASE t.typtype WHEN 'd' THEN t.typbasetype ELSE t.oid END \
         WHERE a.attrelid = pg_catalog.to_regclass({table}) AND a.attname = {column} \
         ORDER BY e.enumsortorder"
    ))
}

fn keys(rows: &Rows) -> Vec<Key> {
    let keys = rows.rows.iter().map(|row| {
        let text = |at: usize| row.get(at).and_then(Value::text).unwrap_or_default();
        Key {
            column: text(0),
            table: text(1),
            referred: text(2),
            description: text(3),
        }
    });
    keys.collect()
}

fn quote(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

/// The rows to choose from, the one of the current value first. A search looks in the key and in
/// the description, without case.
fn values_query(key: &Key, search: &str, current: Option<&str>) -> Option<String> {
    let literal = |text: String| changes::literal(&Value::Text(text), Dialect::Postgres);
    let referred = quote(&key.referred);
    let description = quote(&key.description);
    let mut sql = format!(
        "SELECT {referred}::text, {description}::text FROM {}",
        key.table
    );
    if !search.is_empty() {
        // what the user typed is not a pattern
        let escaped = search
            .replace('\\', "\\\\")
            .replace('%', "\\%")
            .replace('_', "\\_");
        let like = literal(format!("%{escaped}%"))?;
        sql += &format!(" WHERE {referred}::text ILIKE {like} OR {description}::text ILIKE {like}");
    }
    sql += " ORDER BY ";
    if let Some(current) = current {
        let current = literal(current.to_owned())?;
        sql += &format!("{referred}::text IS DISTINCT FROM {current}, ");
    }
    Some(sql + &format!("{referred} LIMIT {SHOWN}"))
}

/// The descriptions of the keys which the loaded rows of the column hold.
fn labels_query(key: &Key, grid: &Grid, column: usize) -> Option<String> {
    if key.description == key.referred {
        return None;
    }
    let mut keys: Vec<String> = Vec::new();
    for &id in grid.table.order() {
        let value = grid.table.row(id).and_then(|row| row.get(column)?.text());
        let Some(value) = value else {
            continue;
        };
        let value = changes::literal(&Value::Text(value), Dialect::Postgres)?;
        if !keys.contains(&value) {
            keys.push(value);
            if keys.len() == SHOWN {
                break;
            }
        }
    }
    let referred = quote(&key.referred);
    (!keys.is_empty()).then(|| {
        format!(
            "SELECT {referred}::text, {}::text FROM {} WHERE {referred} IN ({})",
            quote(&key.description),
            key.table,
            keys.join(", ")
        )
    })
}

pub struct DictionaryPanel {
    view: Entity<ResultsView>,
    input: Entity<InputState>,
    /// What was asked for with Enter.
    search: String,
    /// Why the last chosen value was not taken.
    problem: Option<String>,
    _input: Subscription,
}

impl DictionaryPanel {
    pub fn new(view: Entity<ResultsView>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let hint = tr("results.dictionary.search");
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(hint));
        let subscription = cx.subscribe(&input, |this, input, event: &InputEvent, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.search = input.read(cx).value().to_string();
                cx.notify();
            }
        });
        Self {
            view,
            input,
            search: String::new(),
            problem: None,
            _input: subscription,
        }
    }

    /// Puts the key into the selected cell, as an edit of the result.
    fn choose(&mut self, value: String, cx: &mut Context<Self>) {
        let Some(grid) = self.view.read(cx).grid().cloned() else {
            return;
        };
        let mut problem = None;
        grid.update(cx, |view, cx| {
            view.change(cx, |grid| {
                let cell = grid.selection.as_ref().and_then(|s| grid.cell(s.cursor));
                if let Some((row, column)) = cell {
                    problem = grid.set_text(row, column, value).err();
                }
            })
        });
        self.problem = problem.map(|error| error.to_string());
        cx.notify();
    }
}

impl DictionaryPanel {
    /// Writes the descriptions beside the keys in the table of the result.
    fn label(&mut self, key: &Key, column: usize, cx: &mut Context<Self>) {
        let Some(grid) = self.view.read(cx).grid().cloned() else {
            return;
        };
        let query = labels_query(key, &grid.read(cx).state.read(cx).delegate().grid, column);
        let Some(query) = query else {
            return;
        };
        let answer = self
            .view
            .update(cx, |view, cx| view.side(LABELS, query, cx));
        let Some(Ok(rows)) = answer else {
            return;
        };
        let labels: HashMap<String, String> = rows
            .rows
            .iter()
            .filter_map(|row| Some((row.first()?.text()?, row.get(1)?.text()?)))
            .collect();
        let shown = grid
            .read(cx)
            .state
            .read(cx)
            .delegate()
            .grid
            .labels
            .get(&column);
        if shown != Some(&labels) {
            grid.update(cx, |view, cx| {
                view.change(cx, |grid| {
                    grid.labels.insert(column, labels);
                })
            });
        }
    }
}

impl Render for DictionaryPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let view = self.view.read(cx);
        let Some(grid) = view.grid() else {
            return message(tr("results.empty"), cx);
        };
        let writable = !view.read_only();
        let grid = &grid.read(cx).state.read(cx).delegate().grid;
        let cell = grid.selection.as_ref().and_then(|selection| {
            let (row, column) = grid.cell(selection.cursor)?;
            let value = grid.table.row(row)?.swap_remove(column);
            Some((column, grid.columns.names[column].clone(), value.text()))
        });
        let Some((table, query)) = view
            .source()
            .and_then(source_table)
            .and_then(|table| keys_query(&table).map(|query| (table, query)))
        else {
            return message(tr("results.references.one_table"), cx);
        };
        let answer = self.view.update(cx, |view, cx| view.side(KEYS, query, cx));
        let keys = match answer {
            None => return message(tr("results.panel.reading"), cx),
            Some(Err(error)) => return message(error, cx),
            Some(Ok(rows)) => keys(&rows),
        };
        let Some((at, column, current)) = cell else {
            return message(tr("results.dictionary.no_key"), cx);
        };
        let key = keys.into_iter().find(|key| key.column == column);
        let sql = match &key {
            Some(key) => values_query(key, &self.search, current.as_deref()),
            None => enum_query(&table, &column),
        };
        let Some(sql) = sql else {
            return message(tr("results.dictionary.no_key"), cx);
        };
        let body = match self.view.update(cx, |view, cx| view.side(VALUES, sql, cx)) {
            None => message(tr("results.panel.reading"), cx),
            Some(Err(error)) => message(error, cx),
            Some(Ok(rows)) if key.is_none() && rows.rows.is_empty() => {
                return message(tr("results.dictionary.no_key"), cx);
            }
            Some(Ok(rows)) => {
                // one query at a time: this one waits for the values
                if let Some(key) = &key {
                    self.label(key, at, cx);
                }
                let described = key
                    .as_ref()
                    .is_some_and(|key| key.description != key.referred);
                let values = rows.rows.iter().enumerate().map(|(at, row)| {
                    let text = |column: usize| row.get(column).and_then(Value::text);
                    let value = text(0).unwrap_or_default();
                    let label = match text(1) {
                        Some(description) if described => {
                            format!("{value}  {description}")
                        }
                        _ => value.clone(),
                    };
                    Button::new(("value", at))
                        .ghost()
                        .xsmall()
                        .label(label)
                        .selected(current.as_deref() == Some(value.as_str()))
                        .when(writable, |button| {
                            button.on_click(cx.listener(move |this, _, _, cx| {
                                this.choose(value.clone(), cx);
                            }))
                        })
                });
                v_flex()
                    .id("values")
                    .size_full()
                    .overflow_y_scroll()
                    .items_start()
                    .children(values.collect::<Vec<_>>())
                    .into_any_element()
            }
        };
        v_flex()
            .size_full()
            .gap_1()
            .p_1()
            .child(match &key {
                Some(key) => format!("{} ({})", key.table, key.description),
                None => column,
            })
            .children(key.is_some().then(|| Input::new(&self.input).xsmall()))
            .children(self.problem.clone())
            .child(div().flex_1().min_h_0().child(body))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_search_is_no_pattern_and_the_current_value_is_first() {
        let key = Key {
            column: "owner".to_owned(),
            table: "s.parent".to_owned(),
            referred: "id".to_owned(),
            description: "Name".to_owned(),
        };
        assert_eq!(
            values_query(&key, "", None).unwrap(),
            "SELECT \"id\"::text, \"Name\"::text FROM s.parent ORDER BY \"id\" LIMIT 200"
        );
        assert_eq!(
            values_query(&key, "5%", Some("7")).unwrap(),
            "SELECT \"id\"::text, \"Name\"::text FROM s.parent \
             WHERE \"id\"::text ILIKE E'%5\\\\%%' OR \"Name\"::text ILIKE E'%5\\\\%%' \
             ORDER BY \"id\"::text IS DISTINCT FROM '7', \"id\" LIMIT 200"
        );
    }
}
