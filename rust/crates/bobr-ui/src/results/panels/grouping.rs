//! The Grouping panel: the result grouped by chosen columns on the server, `GroupingPanel` of
//! DBeaver. The query runs when it is asked for.

use gpui_kit::component::{
    Disableable as _, Selectable as _, Sizable as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Input, InputState},
    v_flex,
};
use gpui_kit::prelude::*;
use gpui_kit::{Context, Entity, Window, div};

use super::message;
use crate::grid::GridView;
use crate::i18n::tr;
use crate::results::ResultsView;

const ROWS: &str = "grouping";

/// `sql` grouped by the columns, the most frequent group first. `functions` is SQL as typed.
pub(super) fn query(sql: &str, columns: &[String], functions: &str, duplicates: bool) -> String {
    let names: Vec<String> = columns
        .iter()
        .map(|c| format!("\"{}\"", c.replace('"', "\"\"")))
        .collect();
    let places: Vec<String> = (1..=names.len()).map(|at| at.to_string()).collect();
    let having = if duplicates {
        "\nHAVING count(*) > 1"
    } else {
        ""
    };
    format!(
        "SELECT {}, {functions}\nFROM (\n{}\n) AS bobr_group\nGROUP BY {}{having}\nORDER BY {} DESC",
        names.join(", "),
        sql.trim_end().trim_end_matches(';'),
        places.join(", "),
        names.len() + 1,
    )
}

pub struct GroupingPanel {
    view: Entity<ResultsView>,
    columns: Vec<String>,
    functions: Entity<InputState>,
    duplicates: bool,
    /// The query asked for, and the result it was made from.
    asked: Option<(u64, String)>,
    shown: Option<(String, Entity<GridView>)>,
}

impl GroupingPanel {
    pub fn new(view: Entity<ResultsView>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self {
            view,
            columns: Vec::new(),
            functions: cx.new(|cx| InputState::new(window, cx).default_value("count(*)")),
            duplicates: false,
            asked: None,
            shown: None,
        }
    }
}

impl Render for GroupingPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let view = self.view.read(cx);
        let serial = view.serial();
        let (Some(grid), Some(sql)) = (view.grid(), view.source().map(str::to_owned)) else {
            return message(tr("results.empty"), cx);
        };
        let names = grid
            .read(cx)
            .state
            .read(cx)
            .delegate()
            .grid
            .columns
            .names
            .clone();
        self.columns.retain(|c| names.contains(c));
        let buttons = names.into_iter().enumerate().map(|(at, name)| {
            let chosen = self.columns.contains(&name);
            Button::new(("group", at))
                .ghost()
                .xsmall()
                .label(name.clone())
                .selected(chosen)
                .on_click(cx.listener(move |this, _, _, cx| {
                    if chosen {
                        this.columns.retain(|c| *c != name);
                    } else {
                        this.columns.push(name.clone());
                    }
                    cx.notify();
                }))
        });
        let buttons = h_flex().flex_wrap().children(buttons);
        let duplicates = Button::new("group-duplicates")
            .ghost()
            .xsmall()
            .label(tr("results.grouping.duplicates"))
            .selected(self.duplicates)
            .on_click(cx.listener(|this, _, _, cx| {
                this.duplicates = !this.duplicates;
                cx.notify();
            }));
        let run = Button::new("group-run")
            .primary()
            .xsmall()
            .label(tr("results.grouping.run"))
            .disabled(self.columns.is_empty())
            .on_click(cx.listener(move |this, _, _, cx| {
                let functions = this.functions.read(cx).value().to_string();
                let text = query(&sql, &this.columns, &functions, this.duplicates);
                this.view.update(cx, |view, _| view.forget_side(ROWS));
                this.asked = Some((serial, text));
                cx.notify();
            }));
        let asked = self.asked.clone().filter(|(of, _)| *of == serial);
        let body = match asked {
            None => message(tr("results.grouping.choose"), cx),
            Some((_, sql)) => match self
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
            .p_1()
            .gap_1()
            .child(buttons)
            .child(Input::new(&self.functions).xsmall())
            .child(h_flex().gap_1().child(run).child(duplicates))
            .child(div().flex_1().min_h_0().child(body))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_grouping_query() {
        let columns = ["a".to_owned(), "B\"c".to_owned()];
        assert_eq!(
            super::query("select * from t;", &columns, "count(*)", true),
            "SELECT \"a\", \"B\"\"c\", count(*)\nFROM (\nselect * from t\n) AS bobr_group\n\
             GROUP BY 1, 2\nHAVING count(*) > 1\nORDER BY 3 DESC"
        );
    }
}
