//! The dashboard of a server: numbers read every two seconds and drawn as they change, the
//! `ui.dashboard` of DBeaver with the three boards of PostgreSQL and boards of the user.

pub mod view;

use std::collections::VecDeque;
use std::time::Duration;

use serde_json::{Value as Json, json};

use gpui_kit::{App, Global};

/// `updatePeriod` of the dashboards of DBeaver.
pub const PERIOD: Duration = Duration::from_secs(2);
/// Points kept of each dashboard: ten minutes.
pub const HISTORY: usize = 300;
pub const KINDS: [&str; 4] = ["line", "area", "bar", "pie"];

/// A dashboard: a query of one row, each column of which is a series.
#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    /// The key of the string catalog of a standard one, the title of one of the user.
    pub id: String,
    pub sql: String,
    /// The change in a second is drawn, not the number itself: `calc="delta"` of DBeaver.
    pub delta: bool,
}

/// The dashboards of PostgreSQL, the queries of its `plugin.xml`.
pub fn standard() -> [Item; 3] {
    let item = |id: &str, delta, sql: &str| Item {
        id: format!("dashboard.{id}"),
        sql: sql.to_owned(),
        delta,
    };
    [
        item(
            "sessions",
            false,
            "SELECT\n\
             (SELECT count(*) FROM pg_catalog.pg_stat_activity WHERE state = 'active') AS \"Active\",\n\
             (SELECT count(*) FROM pg_catalog.pg_stat_activity WHERE state = 'idle') AS \"Idle\",\n\
             (SELECT count(*) FROM pg_catalog.pg_stat_activity WHERE state IS NOT NULL) AS \"Total\"",
        ),
        item(
            "transactions",
            true,
            "SELECT sum(xact_commit) + sum(xact_rollback) AS \"Total\",\n\
             sum(xact_commit) AS \"Commit\", sum(xact_rollback) AS \"Rollback\"\n\
             FROM pg_catalog.pg_stat_database",
        ),
        item(
            "blocks",
            true,
            "SELECT sum(blks_read) AS \"Read\", sum(blks_hit) AS \"Hits\"\n\
             FROM pg_catalog.pg_stat_database",
        ),
    ]
}

/// What the user chose, kept between starts.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Choice {
    /// Ids of the standard dashboards which are not shown.
    pub hidden: Vec<String>,
    /// The kind of chart by id, lines when there is none.
    pub kinds: Vec<(String, String)>,
    pub custom: Vec<Item>,
}

impl Global for Choice {}

impl Choice {
    pub fn get(cx: &App) -> Self {
        cx.try_global::<Self>().cloned().unwrap_or_default()
    }

    pub fn shown(&self) -> Vec<Item> {
        let standard = standard().into_iter();
        let standard = standard.filter(|item| !self.hidden.contains(&item.id));
        standard.chain(self.custom.clone()).collect()
    }

    pub fn kind(&self, id: &str) -> &str {
        let kind = self.kinds.iter().find(|(of, _)| of == id);
        kind.map_or(KINDS[0], |(_, kind)| kind)
    }

    pub fn set_kind(&mut self, id: &str, kind: &str) {
        self.kinds.retain(|(of, _)| of != id);
        self.kinds.push((id.to_owned(), kind.to_owned()));
    }

    pub fn to_json(&self) -> Json {
        let custom: Vec<_> = self
            .custom
            .iter()
            .map(|item| json!({"title": item.id, "sql": item.sql, "delta": item.delta}))
            .collect();
        let kinds: serde_json::Map<_, _> = self
            .kinds
            .iter()
            .map(|(id, kind)| (id.clone(), Json::from(kind.clone())))
            .collect();
        json!({"hidden": self.hidden, "kinds": kinds, "custom": custom})
    }

    pub fn from_json(value: &Json) -> Self {
        let list = |value: &Json| value.as_array().cloned().unwrap_or_default();
        let text = |value: &Json| value.as_str().map(str::to_owned);
        let kinds = value["kinds"].as_object().into_iter().flatten();
        Self {
            hidden: list(&value["hidden"]).iter().filter_map(text).collect(),
            kinds: kinds
                .filter_map(|(id, kind)| Some((id.clone(), text(kind)?)))
                .collect(),
            custom: list(&value["custom"])
                .iter()
                .filter_map(|item| {
                    Some(Item {
                        id: text(&item["title"])?,
                        sql: text(&item["sql"])?,
                        delta: item["delta"].as_bool().unwrap_or(false),
                    })
                })
                .collect(),
        }
    }
}

/// `sql` turned into a row of name and value for each of its columns, in their order.
pub fn pairs_query(sql: &str) -> String {
    format!(
        "SELECT bobr_item.key, bobr_item.value\nFROM (SELECT pg_catalog.row_to_json(bobr_row) AS line \
         FROM (\n{}\n) AS bobr_row LIMIT 1) AS bobr_one,\n\
         pg_catalog.json_each_text(bobr_one.line) AS bobr_item",
        sql.trim_end().trim_end_matches(';')
    )
}

/// What was read of one dashboard.
#[derive(Debug, Clone, Default)]
pub struct Series {
    pub names: Vec<String>,
    /// Seconds since the first reading and a value for each name.
    pub points: VecDeque<(u64, Vec<f64>)>,
    /// The numbers of the last reading, which a delta counts from.
    last: Option<(Duration, Vec<f64>)>,
    pub error: Option<String>,
}

impl Series {
    /// Takes the answer of [`pairs_query`] read at `at`. Columns without a number are left out.
    pub fn take(&mut self, delta: bool, at: Duration, answer: Result<Vec<Vec<String>>, String>) {
        let rows = match answer {
            Ok(rows) => rows,
            Err(error) => return self.error = Some(error),
        };
        let pairs = rows.iter().filter_map(|row| {
            let [name, value] = row.as_slice() else {
                return None;
            };
            Some((name.clone(), value.parse::<f64>().ok()?))
        });
        let (names, values): (Vec<_>, Vec<_>) = pairs.unzip();
        self.error = None;
        if names != self.names {
            *self = Self {
                names,
                ..Self::default()
            };
        }
        let drawn = match (delta, self.last.replace((at, values.clone()))) {
            (false, _) => Some(values),
            (true, None) => None,
            (true, Some((before, old))) => {
                let seconds = at.saturating_sub(before).as_secs_f64();
                // a counter which went down was reset, its change is not known
                (seconds > 0.).then(|| {
                    let change = values.iter().zip(&old);
                    change.map(|(v, o)| (v - o).max(0.) / seconds).collect()
                })
            }
        };
        if let Some(drawn) = drawn {
            self.points.push_back((at.as_secs(), drawn));
            if self.points.len() > HISTORY {
                self.points.pop_front();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::{Choice, HISTORY, Item, Series};

    fn answer(a: &str, b: &str) -> Result<Vec<Vec<String>>, String> {
        let row = |n: &str, v: &str| vec![n.to_owned(), v.to_owned()];
        Ok(vec![row("a", a), row("b", b), row("host", "db")])
    }

    #[test]
    fn a_delta_is_the_change_in_a_second() {
        let mut series = Series::default();
        let at = Duration::from_secs;
        series.take(true, at(0), answer("10", "5"));
        assert!(series.points.is_empty());
        series.take(true, at(2), answer("30", "1"));
        assert_eq!(series.names, ["a", "b"]);
        assert_eq!(series.points[0], (2, vec![10., 0.]));
        series.take(true, at(4), Err("gone".to_owned()));
        assert_eq!(series.error.as_deref(), Some("gone"));
        assert_eq!(series.points.len(), 1, "what was read stays");
        for second in 5..5 + HISTORY as u64 {
            series.take(false, at(second), answer("1", "2"));
        }
        assert_eq!(series.points.len(), HISTORY);
    }

    #[test]
    fn a_choice_is_kept() {
        let mut choice = Choice {
            hidden: vec!["dashboard.blocks".to_owned()],
            kinds: Vec::new(),
            custom: vec![Item {
                id: "Mine".to_owned(),
                sql: "select 1".to_owned(),
                delta: true,
            }],
        };
        choice.set_kind("Mine", "bar");
        assert_eq!(Choice::from_json(&choice.to_json()), choice);
        assert_eq!(choice.shown().len(), 3);
        assert_eq!(choice.kind("Mine"), "bar");
        assert_eq!(choice.kind("dashboard.sessions"), "line");
    }
}
