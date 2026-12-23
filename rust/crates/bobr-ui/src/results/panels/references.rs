//! The References panel: the rows of other tables which a foreign key joins with the selected
//! rows, in either direction, `ReferencesPanel` of DBeaver. PostgreSQL only, and only for a result
//! of one table.
//!
//! The keys are asked for once per result and the rows again when the selected rows hold other key
//! values, so moving inside a row runs no query.

use bobr_data::changes::{self, Dialect};
use bobr_data::{RowId, Value};
use gpui_kit::component::{
    Selectable as _, Sizable as _,
    button::{Button, ButtonVariants as _},
    h_flex, v_flex,
};
use gpui_kit::prelude::*;
use gpui_kit::{Context, Entity, Window, div};

use super::{Rows, message};
use crate::grid::{Grid, GridView};
use crate::i18n::tr;
use crate::layout::window::save::source_table;
use crate::results::ResultsView;

const KEYS: &str = "references.keys";
const ROWS: &str = "references.rows";
/// Selected rows which are looked up together, and rows shown of the other table.
const SELECTED: usize = 100;
const SHOWN: usize = 200;

/// A foreign key which touches the table of the result.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Key {
    name: String,
    /// The other table refers to this one.
    incoming: bool,
    /// As the database writes it, quoted where needed.
    table: String,
    /// Column of this result and column of the other table.
    columns: Vec<(String, String)>,
}

fn quote(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

/// One row for each column of each foreign key from or to the table.
fn keys_query(table: &str) -> Option<String> {
    let table = changes::literal(&Value::Text(table.to_owned()), Dialect::Postgres)?;
    let half = |incoming: bool, own: &str, far: &str, own_key: &str, far_key: &str| {
        format!(
            "SELECT k.conname::text, {incoming} AS incoming, k.{far}::regclass::text, \
             o.attname::text, f.attname::text, u.n \
             FROM pg_catalog.pg_constraint k \
             CROSS JOIN LATERAL unnest(k.{own_key}, k.{far_key}) WITH ORDINALITY AS u(o, f, n) \
             JOIN pg_catalog.pg_attribute o ON o.attrelid = k.{own} AND o.attnum = u.o \
             JOIN pg_catalog.pg_attribute f ON f.attrelid = k.{far} AND f.attnum = u.f \
             WHERE k.contype = 'f' AND k.{own} = pg_catalog.to_regclass({table})"
        )
    };
    Some(format!(
        "{} UNION ALL {} ORDER BY 2, 1, 3, 6",
        half(false, "conrelid", "confrelid", "conkey", "confkey"),
        half(true, "confrelid", "conrelid", "confkey", "conkey"),
    ))
}

fn keys(rows: &Rows) -> Vec<Key> {
    let mut keys: Vec<Key> = Vec::new();
    for row in &rows.rows {
        let text = |at: usize| row.get(at).and_then(Value::text).unwrap_or_default();
        let (name, table) = (text(0), text(2));
        let incoming = matches!(row.get(1), Some(Value::Bool(true)));
        let pair = (text(3), text(4));
        match keys.last_mut() {
            Some(key) if (&key.name, &key.table, key.incoming) == (&name, &table, incoming) => {
                key.columns.push(pair);
            }
            _ => keys.push(Key {
                name,
                incoming,
                table,
                columns: vec![pair],
            }),
        }
    }
    keys
}

/// The rows of the other table for the selected rows. `Err` says why there is no query.
fn rows_query(grid: &Grid, key: &Key) -> Result<String, String> {
    let mut at = Vec::new();
    for (local, far) in &key.columns {
        let column = grid.columns.names.iter().position(|name| name == local);
        let column =
            column.ok_or_else(|| format!("{}: {local}", tr("results.references.column")))?;
        at.push((column, quote(far)));
    }
    let mut selected: Vec<RowId> = Vec::new();
    for (row, _) in grid.selected_cells() {
        if selected.last() != Some(&row) && !selected.contains(&row) {
            selected.push(row);
            if selected.len() == SELECTED {
                break;
            }
        }
    }
    let conditions: Vec<String> = selected
        .into_iter()
        .filter_map(|row| grid.table.row(row))
        .filter_map(|values| {
            // a NULL part of a key refers to nothing
            let parts: Option<Vec<String>> = at
                .iter()
                .map(|(column, far)| {
                    let value = &values[*column];
                    let literal = changes::literal(value, Dialect::Postgres)?;
                    (!value.is_null()).then(|| format!("{far} = {literal}"))
                })
                .collect();
            parts.map(|parts| format!("({})", parts.join(" AND ")))
        })
        .collect();
    if conditions.is_empty() {
        return Err(tr("results.references.no_value"));
    }
    Ok(format!(
        "SELECT * FROM {} WHERE {} LIMIT {SHOWN}",
        key.table,
        conditions.join(" OR ")
    ))
}

pub struct ReferencesPanel {
    view: Entity<ResultsView>,
    chosen: usize,
    /// The grid of the answered rows and their query.
    shown: Option<(String, Entity<GridView>)>,
}

impl ReferencesPanel {
    pub fn new(view: Entity<ResultsView>) -> Self {
        Self {
            view,
            chosen: 0,
            shown: None,
        }
    }
}

impl Render for ReferencesPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let view = self.view.read(cx);
        if view.grid().is_none() {
            return message(tr("results.empty"), cx);
        }
        let Some(query) = view
            .source()
            .and_then(source_table)
            .and_then(|t| keys_query(&t))
        else {
            return message(tr("results.references.one_table"), cx);
        };
        let answer = self.view.update(cx, |view, cx| view.side(KEYS, query, cx));
        let keys = match answer {
            None => return message(tr("results.panel.reading"), cx),
            Some(Err(error)) => return message(error, cx),
            Some(Ok(rows)) => keys(&rows),
        };
        if keys.is_empty() {
            return message(tr("results.references.none"), cx);
        }
        let chosen = self.chosen.min(keys.len() - 1);
        let buttons = keys.iter().enumerate().map(|(at, key)| {
            let arrow = if key.incoming { "←" } else { "→" };
            Button::new(("key", at))
                .ghost()
                .xsmall()
                .label(format!("{arrow} {} ({})", key.table, key.name))
                .selected(at == chosen)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.chosen = at;
                    cx.notify();
                }))
        });
        let buttons = h_flex().flex_wrap().p_1().children(buttons);
        let grid = self.view.read(cx).grid().expect("checked above").clone();
        let query = rows_query(&grid.read(cx).state.read(cx).delegate().grid, &keys[chosen]);
        let body = match query {
            Err(reason) => message(reason, cx),
            Ok(sql) => match self
                .view
                .update(cx, |view, cx| view.side(ROWS, sql.clone(), cx))
            {
                None => message(tr("results.panel.reading"), cx),
                Some(Err(error)) => message(error, cx),
                Some(Ok(rows)) => {
                    if self.shown.as_ref().is_none_or(|(of, _)| *of != sql) {
                        self.shown = Some((sql, rows.grid(window, cx)));
                    }
                    let shown = self.shown.as_ref().expect("made above").1.clone();
                    div().size_full().child(shown).into_any_element()
                }
            },
        };
        v_flex()
            .size_full()
            .child(buttons)
            .child(div().flex_1().min_h_0().child(body))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use bobr_data::Table;

    use super::*;

    #[test]
    fn keys_of_several_columns_and_the_rows_they_join() {
        let text = |t: &str| Value::Text(t.to_owned());
        let row = |name: &str, incoming, table: &str, own: &str, far: &str| {
            vec![
                text(name),
                Value::Bool(incoming),
                text(table),
                text(own),
                text(far),
            ]
        };
        let found = keys(&Rows {
            columns: Vec::new(),
            rows: vec![
                row("fk", false, "s.parent", "a", "id"),
                row("fk", false, "s.parent", "b", "Kind"),
                row("fk", true, "s.child", "a", "owner"),
            ],
        });
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].columns.len(), 2);

        let mut table = Table::new(2, usize::MAX);
        assert!(
            table
                .append(vec![
                    vec![Value::Int(1), text("o'k")],
                    vec![Value::Int(2), Value::Null],
                ])
                .is_ok()
        );
        let mut grid = Grid::new(table, vec!["a".to_owned(), "b".to_owned()]);
        grid.select_all();
        assert_eq!(
            rows_query(&grid, &found[0]).unwrap(),
            "SELECT * FROM s.parent WHERE (\"id\" = 1 AND \"Kind\" = 'o''k') LIMIT 200"
        );
        assert_eq!(
            rows_query(&grid, &found[1]).unwrap(),
            "SELECT * FROM s.child WHERE (\"owner\" = 1) OR (\"owner\" = 2) LIMIT 200"
        );
        assert!(
            keys_query("s.\"T\"")
                .unwrap()
                .contains("to_regclass('s.\"T\"')")
        );
    }
}
