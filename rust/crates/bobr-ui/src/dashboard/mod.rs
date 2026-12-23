//! The dashboard of a server: numbers read every two seconds and drawn as they change, the
//! `ui.dashboard` of DBeaver with the three boards of PostgreSQL and boards of the user.

pub mod view;

use std::collections::{BTreeMap, VecDeque};
use std::time::Duration;

use serde_json::{Value as Json, json};

use gpui_kit::{App, Global};

/// `updatePeriod` of the dashboards of DBeaver.
pub const PERIOD: Duration = Duration::from_secs(2);
/// Points kept of each dashboard: ten minutes.
pub const HISTORY: usize = 300;
pub const KINDS: [&str; 4] = ["line", "area", "bar", "pie"];
/// What the numbers count, the `value` of a dashboard of DBeaver.
pub const UNITS: [&str; 3] = ["integer", "bytes", "percent"];
/// The periods of reading in seconds and the numbers of points which can be chosen.
pub const PERIODS: [u64; 6] = [1, 2, 5, 10, 30, 60];
pub const POINTS: [usize; 4] = [60, 150, HISTORY, 900];
/// The extension of a saved set. The `.dashboard` of DBeaver is another format.
pub const EXTENSION: &str = "bobr-dashboard";

/// A number as a card writes it.
pub fn written(unit: &str, value: f64) -> String {
    let short = |v: f64| format!("{}", (v * 100.).round() / 100.);
    match unit {
        "percent" => format!("{}%", short(value)),
        "bytes" => {
            let mut value = value;
            let mut names = ["B", "KB", "MB", "GB", "TB"].into_iter().peekable();
            while value.abs() >= 1024. && names.len() > 1 {
                value /= 1024.;
                names.next();
            }
            format!("{} {}", short(value), names.peek().copied().unwrap_or("B"))
        }
        _ => short(value),
    }
}

/// A dashboard: a query of one row, each column of which is a series, or of a name and a value
/// in each row.
#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    /// The key of the string catalog of a standard one, the title of one of the user.
    pub id: String,
    pub sql: String,
    /// The change in a second is drawn, not the number itself: `calc="delta"` of DBeaver.
    pub delta: bool,
    /// The query gives a series in each row: `fetch="rows"` of DBeaver.
    pub rows: bool,
    /// One of [`UNITS`].
    pub unit: String,
}

impl Item {
    /// The query which answers with a row of name and value for each series.
    pub fn query(&self) -> String {
        match self.rows {
            true => rows_query(&self.sql),
            false => pairs_query(&self.sql),
        }
    }
}

/// The dashboards of PostgreSQL, the queries of its `plugin.xml`.
pub fn standard() -> [Item; 3] {
    let item = |id: &str, delta, sql: &str| Item {
        id: format!("dashboard.{id}"),
        sql: sql.to_owned(),
        delta,
        rows: false,
        unit: UNITS[0].to_owned(),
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

/// A set of dashboards: what the user chose for a connection or saved as a file.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Choice {
    /// Ids of the standard dashboards which are not shown.
    pub hidden: Vec<String>,
    /// The kind of chart by id, lines when there is none.
    pub kinds: Vec<(String, String)>,
    pub custom: Vec<Item>,
    /// Ids in the order of the cards; those which are not named come after.
    pub order: Vec<String>,
    /// Ids of the cards of the whole width.
    pub wide: Vec<String>,
    /// Seconds between readings and points kept, zero for those of DBeaver.
    pub period: u64,
    pub points: usize,
}

impl Choice {
    pub fn shown(&self) -> Vec<Item> {
        let standard = standard().into_iter();
        let standard = standard.filter(|item| !self.hidden.contains(&item.id));
        let mut shown: Vec<Item> = standard.chain(self.custom.clone()).collect();
        let place = |id: &str| self.order.iter().position(|o| o == id);
        shown.sort_by_key(|item| place(&item.id).unwrap_or(usize::MAX));
        shown
    }

    /// Moves a card one place to the front, or to the back.
    pub fn move_card(&mut self, id: &str, forward: bool) {
        let mut order: Vec<String> = self.shown().into_iter().map(|item| item.id).collect();
        if let Some(at) = order.iter().position(|o| o == id) {
            let to = match forward {
                true => at.saturating_sub(1),
                false => (at + 1).min(order.len() - 1),
            };
            order.swap(at, to);
        }
        self.order = order;
    }

    pub fn toggle_wide(&mut self, id: &str) {
        match self.wide.iter().position(|w| w == id) {
            Some(at) => drop(self.wide.remove(at)),
            None => self.wide.push(id.to_owned()),
        }
    }

    pub fn period(&self) -> Duration {
        match self.period {
            0 => PERIOD,
            seconds => Duration::from_secs(seconds),
        }
    }

    pub fn points(&self) -> usize {
        match self.points {
            0 => HISTORY,
            points => points,
        }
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
            .map(|item| {
                json!({"title": item.id, "sql": item.sql, "delta": item.delta,
                       "rows": item.rows, "unit": item.unit})
            })
            .collect();
        let kinds: serde_json::Map<_, _> = self
            .kinds
            .iter()
            .map(|(id, kind)| (id.clone(), Json::from(kind.clone())))
            .collect();
        json!({"hidden": self.hidden, "kinds": kinds, "custom": custom, "order": self.order,
               "wide": self.wide, "period": self.period, "points": self.points})
    }

    pub fn from_json(value: &Json) -> Self {
        let list = |value: &Json| value.as_array().cloned().unwrap_or_default();
        let text = |value: &Json| value.as_str().map(str::to_owned);
        let texts = |value: &Json| list(value).iter().filter_map(text).collect();
        let kinds = value["kinds"].as_object().into_iter().flatten();
        Self {
            hidden: texts(&value["hidden"]),
            order: texts(&value["order"]),
            wide: texts(&value["wide"]),
            period: value["period"].as_u64().unwrap_or(0),
            points: value["points"].as_u64().unwrap_or(0).min(10_000) as usize,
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
                        rows: item["rows"].as_bool().unwrap_or(false),
                        unit: text(&item["unit"]).unwrap_or_else(|| UNITS[0].to_owned()),
                    })
                })
                .collect(),
        }
    }
}

/// The sets of all connections, kept between starts.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Sets {
    /// What a connection without a set of its own starts with.
    pub default: Choice,
    /// By `project/connection`.
    pub of: BTreeMap<String, Choice>,
}

impl Global for Sets {}

impl Sets {
    pub fn get(cx: &App) -> Self {
        cx.try_global::<Self>().cloned().unwrap_or_default()
    }

    pub fn of(&self, connection: &str) -> &Choice {
        self.of.get(connection).unwrap_or(&self.default)
    }

    pub fn of_mut(&mut self, connection: &str) -> &mut Choice {
        let default = &self.default;
        self.of
            .entry(connection.to_owned())
            .or_insert_with(|| default.clone())
    }

    pub fn to_json(&self) -> Json {
        let of: serde_json::Map<_, _> = self
            .of
            .iter()
            .map(|(connection, choice)| (connection.clone(), choice.to_json()))
            .collect();
        json!({"default": self.default.to_json(), "connections": of})
    }

    pub fn from_json(value: &Json) -> Self {
        // a layout from before each connection had a set of its own holds one set
        let Some(of) = value["connections"].as_object() else {
            return Self {
                default: Choice::from_json(value),
                ..Self::default()
            };
        };
        Self {
            default: Choice::from_json(&value["default"]),
            of: of
                .iter()
                .map(|(connection, choice)| (connection.clone(), Choice::from_json(choice)))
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

/// `sql` of a name and a value in each row, both as text: at most 50 series.
pub fn rows_query(sql: &str) -> String {
    format!(
        "SELECT bobr_row.name::pg_catalog.text, bobr_row.value::pg_catalog.text\nFROM (\n{}\n) \
         AS bobr_row(name, value) LIMIT 50",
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
    /// Takes the answer of [`Item::query`] read at `at` and keeps `limit` points. Values which
    /// are no number are left out.
    pub fn take(
        &mut self,
        delta: bool,
        limit: usize,
        at: Duration,
        answer: Result<Vec<Vec<String>>, String>,
    ) {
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
            while self.points.len() > limit {
                self.points.pop_front();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::{Choice, HISTORY, Item, Series, Sets, written};

    fn answer(a: &str, b: &str) -> Result<Vec<Vec<String>>, String> {
        let row = |n: &str, v: &str| vec![n.to_owned(), v.to_owned()];
        Ok(vec![row("a", a), row("b", b), row("host", "db")])
    }

    #[test]
    fn a_delta_is_the_change_in_a_second() {
        let mut series = Series::default();
        let at = Duration::from_secs;
        series.take(true, HISTORY, at(0), answer("10", "5"));
        assert!(series.points.is_empty());
        series.take(true, HISTORY, at(2), answer("30", "1"));
        assert_eq!(series.names, ["a", "b"]);
        assert_eq!(series.points[0], (2, vec![10., 0.]));
        series.take(true, HISTORY, at(4), Err("gone".to_owned()));
        assert_eq!(series.error.as_deref(), Some("gone"));
        assert_eq!(series.points.len(), 1, "what was read stays");
        for second in 5..5 + HISTORY as u64 {
            series.take(false, HISTORY, at(second), answer("1", "2"));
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
                rows: true,
                unit: "bytes".to_owned(),
            }],
            ..Choice::default()
        };
        choice.set_kind("Mine", "bar");
        assert_eq!(Choice::from_json(&choice.to_json()), choice);
        assert_eq!(choice.shown().len(), 3);
        assert_eq!(choice.kind("Mine"), "bar");
        assert_eq!(choice.kind("dashboard.sessions"), "line");

        choice.move_card("Mine", true);
        choice.toggle_wide("Mine");
        choice.period = 10;
        let ids: Vec<_> = choice.shown().into_iter().map(|item| item.id).collect();
        assert_eq!(ids[1], "Mine");
        let mut sets = Sets::default();
        *sets.of_mut("General/one") = choice.clone();
        assert_eq!(Sets::from_json(&sets.to_json()), sets);
        assert_eq!(sets.of("General/two"), &Choice::default());
        assert_eq!(Sets::from_json(&choice.to_json()).of("any"), &choice);
    }

    #[test]
    fn numbers_carry_their_unit() {
        assert_eq!(written("integer", 1.234), "1.23");
        assert_eq!(written("percent", 50.), "50%");
        assert_eq!(written("bytes", 1536.), "1.5 KB");
        assert_eq!(written("bytes", 5.), "5 B");
    }
}
