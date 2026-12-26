/*
 * DBeaver - Universal Database Manager
 * Copyright (C) 2010-2026 DBeaver Corp and others
 *
 * Licensed under the Apache License, Version 2.0 (the "License");
 * you may not use this file except in compliance with the License.
 * You may obtain a copy of the License at
 *
 *     http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing, software
 * distributed under the License is distributed on an "AS IS" BASIS,
 * WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
 * See the License for the specific language governing permissions and
 * limitations under the License.
 */

//! The parameters and where their values are kept. A connection overrides its project, a project
//! overrides the global value, and that overrides the default.
//!
//! All is in `settings.json`. The global value of a parameter is at the top level, the others are
//! under `projects` and `connections`. Whatever this file does not know is left as it is.

use serde_json::{Map, Value, json};

pub const FETCH_SIZE: &str = "results.fetch_size";
pub const NUMBER_GROUPING: &str = "results.number.grouping";
pub const NUMBER_GROUPING_SIZE: &str = "results.number.grouping_size";
pub const NUMBER_MIN_FRACTION: &str = "results.number.min_fraction";
pub const NUMBER_MAX_FRACTION: &str = "results.number.max_fraction";
pub const NUMBER_ROUNDING: &str = "results.number.rounding";
pub const NUMBER_DECIMAL_SEPARATOR: &str = "results.number.decimal_separator";
pub const NUMBER_GROUPING_SEPARATOR: &str = "results.number.grouping_separator";
pub const NUMBER_SPECIAL_VALUES: &str = "results.number.special_values";
pub const NUMBER_NATIVE: &str = "results.number.native";
pub const DATE_PATTERN: &str = "results.date_pattern";
pub const TIME_PATTERN: &str = "results.time_pattern";
pub const TIME_TZ_PATTERN: &str = "results.time_tz_pattern";
pub const TIMESTAMP_PATTERN: &str = "results.timestamp_pattern";
pub const TIMESTAMP_TZ_PATTERN: &str = "results.timestamp_tz_pattern";
pub const TIME_ZONE: &str = "results.time_zone";
pub const CONFIRM_DANGEROUS: &str = "sql.confirm_dangerous";
pub const CONFIRM_SAVE: &str = "results.confirm_save";
pub const GRID_ODD_ROWS: &str = "results.grid.odd_rows";
pub const RIGHT_NUMBERS: &str = "results.grid.right_numbers";
pub const RIGHT_DATES: &str = "results.grid.right_dates";
pub const TEXT_NULLS: &str = "results.text.show_nulls";
pub const TEXT_MAX_COLUMN: &str = "results.text.max_column";
pub const DEVELOPER: &str = "general.developer_tools";
pub const SCRIPT_ERRORS: &str = "sql.script.errors";
pub const SCRIPT_COMMIT: &str = "sql.script.commit";
pub const COMPLETION_WORDS: &str = "sql.completion.words";
pub const FORMATTER: &str = "sql.format.formatter";
pub const FORMAT_BLANK_LINES: &str = "sql.format.blank_lines";
pub const FORMAT_COMMAND: &str = "sql.format.external_command";
pub const FORMAT_FILE: &str = "sql.format.external_file";
pub const FORMAT_TIMEOUT: &str = "sql.format.external_timeout";
pub const NAVIGATOR_HOST: &str = "navigator.show.connection.host";
pub const NAVIGATOR_DESCRIPTION: &str = "navigator.show.objects.description";
pub const NAVIGATOR_CHILD_COUNT: &str = "navigator.show.child.count";
pub const NAVIGATOR_FOLDERS_FIRST: &str = "navigator.sort.folders_first";
pub const NAVIGATOR_ALPHABETICALLY: &str = "navigator.sort.alphabetically";
pub const NAVIGATOR_IGNORE_CASE: &str = "navigator.sort.ignore_case";
pub const NAVIGATOR_COLOR_ALL: &str = "navigator.color.nodes.all";
pub const NAVIGATOR_TOOLTIPS: &str = "navigator.show.tooltips";
pub const NAVIGATOR_EXPAND_ON_CONNECT: &str = "navigator.expand.on.connect";
pub const NAVIGATOR_OBJECT_DOUBLE_CLICK: &str = "navigator.object.doubleClick";
pub const NAVIGATOR_CONNECTION_DOUBLE_CLICK: &str = "navigator.connection.doubleClick";
pub const NAVIGATOR_RESTORE_FILTER: &str = "navigator.restore.filters";
pub const NAVIGATOR_STATISTICS: &str = "navigator.show.statistics.info";
pub const NAVIGATOR_NODE_ACTIONS: &str = "navigator.show.node.actions";
pub const NAVIGATOR_PLACEHOLDERS: &str = "navigator.show.folder.placeholders";
pub const NAVIGATOR_LOCALIZE_FOLDERS: &str = "navigator.localize.folder.names";
pub const NAVIGATOR_OBJECT_TIPS: &str = "navigator.show.object.tips";
pub const NAVIGATOR_FILE_TOOLTIPS: &str = "navigator.show.contents.tooltips";
pub const NAVIGATOR_TABLE_GRID: &str = "navigator.editor.show.table.grid";
pub const NAVIGATOR_SYNC_EDITOR: &str = "navigator.sync.editor.datasource";
pub const NAVIGATOR_REFRESH_EDITORS: &str = "navigator.refresh.editor.open";
pub const NAVIGATOR_SQL_PREVIEW: &str = "navigator.editor.show.preview";
pub const NAVIGATOR_FETCH_SIZE: &str = "navigator.long.list.fetch.size";
pub const NAVIGATOR_RESTORE_DEPTH: &str = "navigator.restore.state.depth";
pub const PG_TEMPLATES: &str = "postgresql.show_templates";
pub const PG_STATISTICS: &str = "postgresql.database_statistics";
pub const PG_LEGACY_TIMEZONE: &str = "postgresql.replace_legacy_timezone";

/// The value of a parameter and what it may be.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    Switch(bool),
    Number {
        default: u64,
        min: u64,
        max: u64,
    },
    /// Values with the catalog keys of their names; the first one is the default.
    Choice(&'static [(&'static str, &'static str)]),
    /// Any text; empty by default.
    Text,
}

#[derive(Clone, Copy, Debug)]
pub struct Param {
    /// The name in `settings.json`.
    pub key: &'static str,
    /// Catalog keys.
    pub group: &'static str,
    pub title: &'static str,
    pub kind: Kind,
    /// Whether a project or a connection may have its own value.
    pub scoped: bool,
}

pub const PARAMS: &[Param] = &[
    Param {
        key: "appearance",
        group: "settings.group_interface",
        title: "settings.appearance",
        kind: Kind::Choice(&[
            ("system", "settings.system"),
            ("light", "settings.light"),
            ("dark", "settings.dark"),
        ]),
        scoped: false,
    },
    Param {
        key: "locale",
        group: "settings.group_interface",
        title: "settings.language",
        kind: Kind::Choice(&[
            ("system", "settings.system"),
            ("en", "settings.english"),
            ("ru", "settings.russian"),
        ]),
        scoped: false,
    },
    Param {
        key: "scale",
        group: "settings.group_interface",
        title: "settings.scale",
        kind: Kind::Choice(&[
            ("1", "settings.scale_100"),
            ("1.25", "settings.scale_125"),
            ("1.5", "settings.scale_150"),
            ("2", "settings.scale_200"),
        ]),
        scoped: false,
    },
    Param {
        key: FETCH_SIZE,
        group: "settings.group_results",
        title: "settings.fetch_size",
        kind: Kind::Number {
            default: 200,
            min: 1,
            max: 100_000,
        },
        scoped: true,
    },
    Param {
        key: NUMBER_GROUPING,
        group: "settings.group_formats",
        title: "settings.number_grouping",
        kind: Kind::Switch(true),
        scoped: true,
    },
    Param {
        key: NUMBER_GROUPING_SIZE,
        group: "settings.group_formats",
        title: "settings.number_grouping_size",
        kind: Kind::Number {
            default: 3,
            min: 1,
            max: 127,
        },
        scoped: true,
    },
    Param {
        key: NUMBER_GROUPING_SEPARATOR,
        group: "settings.group_formats",
        title: "settings.number_grouping_separator",
        kind: Kind::Text,
        scoped: true,
    },
    Param {
        key: NUMBER_DECIMAL_SEPARATOR,
        group: "settings.group_formats",
        title: "settings.number_decimal_separator",
        kind: Kind::Text,
        scoped: true,
    },
    Param {
        key: NUMBER_MIN_FRACTION,
        group: "settings.group_formats",
        title: "settings.number_min_fraction",
        kind: Kind::Number {
            default: 0,
            min: 0,
            max: 340,
        },
        scoped: true,
    },
    Param {
        key: NUMBER_MAX_FRACTION,
        group: "settings.group_formats",
        title: "settings.number_max_fraction",
        kind: Kind::Number {
            default: 10,
            min: 0,
            max: 340,
        },
        scoped: true,
    },
    Param {
        key: NUMBER_ROUNDING,
        group: "settings.group_formats",
        title: "settings.number_rounding",
        kind: Kind::Choice(&[
            ("half_even", "settings.half_even"),
            ("half_up", "settings.half_up"),
            ("half_down", "settings.half_down"),
            ("up", "settings.round_up"),
            ("down", "settings.round_down"),
            ("ceiling", "settings.round_ceiling"),
            ("floor", "settings.round_floor"),
        ]),
        scoped: true,
    },
    Param {
        key: NUMBER_SPECIAL_VALUES,
        group: "settings.group_formats",
        title: "settings.number_special_values",
        kind: Kind::Switch(false),
        scoped: true,
    },
    Param {
        key: NUMBER_NATIVE,
        group: "settings.group_formats",
        title: "settings.number_native",
        kind: Kind::Switch(false),
        scoped: true,
    },
    Param {
        key: DATE_PATTERN,
        group: "settings.group_formats",
        title: "settings.date_pattern",
        kind: Kind::Text,
        scoped: true,
    },
    Param {
        key: TIME_PATTERN,
        group: "settings.group_formats",
        title: "settings.time_pattern",
        kind: Kind::Text,
        scoped: true,
    },
    Param {
        key: TIME_TZ_PATTERN,
        group: "settings.group_formats",
        title: "settings.time_tz_pattern",
        kind: Kind::Text,
        scoped: true,
    },
    Param {
        key: TIMESTAMP_PATTERN,
        group: "settings.group_formats",
        title: "settings.timestamp_pattern",
        kind: Kind::Text,
        scoped: true,
    },
    Param {
        key: TIMESTAMP_TZ_PATTERN,
        group: "settings.group_formats",
        title: "settings.timestamp_tz_pattern",
        kind: Kind::Text,
        scoped: true,
    },
    Param {
        key: TIME_ZONE,
        group: "settings.group_formats",
        title: "settings.time_zone",
        kind: Kind::Text,
        scoped: true,
    },
    Param {
        key: GRID_ODD_ROWS,
        group: "settings.group_results",
        title: "settings.odd_rows",
        kind: Kind::Switch(true),
        scoped: true,
    },
    Param {
        key: RIGHT_NUMBERS,
        group: "settings.group_results",
        title: "settings.right_numbers",
        kind: Kind::Switch(true),
        scoped: true,
    },
    Param {
        key: RIGHT_DATES,
        group: "settings.group_results",
        title: "settings.right_dates",
        // CE turns this on, but it fits its columns to the values first; here a narrow column
        // would cut off the year
        kind: Kind::Switch(false),
        scoped: true,
    },
    Param {
        key: TEXT_NULLS,
        group: "settings.group_results",
        title: "settings.text_nulls",
        kind: Kind::Switch(false),
        scoped: true,
    },
    Param {
        key: TEXT_MAX_COLUMN,
        group: "settings.group_results",
        title: "settings.text_max_column",
        kind: Kind::Number {
            default: 255,
            min: 1,
            max: 100_000,
        },
        scoped: true,
    },
    Param {
        key: CONFIRM_DANGEROUS,
        group: "settings.group_sql",
        title: "settings.confirm_dangerous",
        kind: Kind::Switch(true),
        scoped: true,
    },
    Param {
        key: CONFIRM_SAVE,
        group: "settings.group_sql",
        title: "settings.confirm_save",
        kind: Kind::Switch(true),
        scoped: true,
    },
    Param {
        key: SCRIPT_ERRORS,
        group: "settings.group_sql",
        title: "settings.script_errors",
        kind: Kind::Choice(&[
            ("stop_rollback", "settings.stop_rollback"),
            ("stop_commit", "settings.stop_commit"),
            ("ignore", "settings.ignore_errors"),
        ]),
        scoped: true,
    },
    Param {
        key: SCRIPT_COMMIT,
        group: "settings.group_sql",
        title: "settings.script_commit",
        kind: Kind::Choice(&[
            ("no_commit", "settings.no_commit"),
            ("at_end", "settings.commit_at_end"),
            ("autocommit", "settings.autocommit"),
        ]),
        scoped: true,
    },
    Param {
        key: COMPLETION_WORDS,
        group: "settings.group_sql",
        title: "settings.completion_words",
        kind: Kind::Switch(false),
        scoped: false,
    },
    // A command which is run may not come with a project that someone else has made
    Param {
        key: FORMATTER,
        group: "settings.group_sql",
        title: "settings.formatter",
        kind: Kind::Choice(&[
            ("default", "settings.formatter_default"),
            ("compact", "settings.formatter_compact"),
            ("external", "settings.formatter_external"),
        ]),
        scoped: false,
    },
    Param {
        key: FORMAT_BLANK_LINES,
        group: "settings.group_sql",
        title: "settings.format_blank_lines",
        kind: Kind::Switch(false),
        scoped: false,
    },
    Param {
        key: FORMAT_COMMAND,
        group: "settings.group_sql",
        title: "settings.format_command",
        kind: Kind::Text,
        scoped: false,
    },
    Param {
        key: FORMAT_FILE,
        group: "settings.group_sql",
        title: "settings.format_file",
        kind: Kind::Switch(false),
        scoped: false,
    },
    Param {
        key: FORMAT_TIMEOUT,
        group: "settings.group_sql",
        title: "settings.format_timeout",
        kind: Kind::Number {
            default: 2000,
            min: 100,
            max: 600_000,
        },
        scoped: false,
    },
    Param {
        key: PG_TEMPLATES,
        group: "settings.group_postgresql",
        title: "settings.pg_templates",
        kind: Kind::Switch(false),
        scoped: true,
    },
    Param {
        key: PG_STATISTICS,
        group: "settings.group_postgresql",
        title: "settings.pg_statistics",
        kind: Kind::Switch(false),
        scoped: true,
    },
    Param {
        key: PG_LEGACY_TIMEZONE,
        group: "settings.group_postgresql",
        title: "settings.pg_legacy_timezone",
        kind: Kind::Switch(false),
        scoped: true,
    },
    Param {
        key: DEVELOPER,
        group: "settings.group_general",
        title: "settings.developer",
        kind: Kind::Switch(false),
        scoped: false,
    },
    Param {
        key: NAVIGATOR_HOST,
        group: "settings.group_navigator",
        title: "settings.navigator_host",
        kind: Kind::Switch(true),
        scoped: false,
    },
    Param {
        key: NAVIGATOR_DESCRIPTION,
        group: "settings.group_navigator",
        title: "settings.navigator_description",
        kind: Kind::Switch(false),
        scoped: false,
    },
    Param {
        key: NAVIGATOR_CHILD_COUNT,
        group: "settings.group_navigator",
        title: "settings.navigator_child_count",
        kind: Kind::Switch(false),
        scoped: false,
    },
    Param {
        key: NAVIGATOR_FOLDERS_FIRST,
        group: "settings.group_navigator",
        title: "settings.navigator_folders_first",
        kind: Kind::Switch(true),
        scoped: false,
    },
    Param {
        key: NAVIGATOR_ALPHABETICALLY,
        group: "settings.group_navigator",
        title: "settings.navigator_alphabetically",
        kind: Kind::Switch(false),
        scoped: false,
    },
    Param {
        key: NAVIGATOR_IGNORE_CASE,
        group: "settings.group_navigator",
        title: "settings.navigator_ignore_case",
        kind: Kind::Switch(false),
        scoped: false,
    },
    Param {
        key: NAVIGATOR_COLOR_ALL,
        group: "settings.group_navigator",
        title: "settings.navigator_color_all",
        kind: Kind::Switch(false),
        scoped: false,
    },
    Param {
        key: NAVIGATOR_TOOLTIPS,
        group: "settings.group_navigator",
        title: "settings.navigator_tooltips",
        kind: Kind::Switch(true),
        scoped: false,
    },
    Param {
        key: NAVIGATOR_EXPAND_ON_CONNECT,
        group: "settings.group_navigator",
        title: "settings.navigator_expand_on_connect",
        kind: Kind::Switch(true),
        scoped: false,
    },
    Param {
        key: NAVIGATOR_RESTORE_FILTER,
        group: "settings.group_navigator",
        title: "settings.navigator_restore_filter",
        kind: Kind::Switch(true),
        scoped: false,
    },
    Param {
        key: NAVIGATOR_STATISTICS,
        group: "settings.group_navigator",
        title: "settings.navigator_statistics",
        kind: Kind::Switch(true),
        scoped: false,
    },
    Param {
        key: NAVIGATOR_NODE_ACTIONS,
        group: "settings.group_navigator",
        title: "settings.navigator_node_actions",
        kind: Kind::Switch(true),
        scoped: false,
    },
    Param {
        key: NAVIGATOR_PLACEHOLDERS,
        group: "settings.group_navigator",
        title: "settings.navigator_placeholders",
        kind: Kind::Switch(true),
        scoped: false,
    },
    Param {
        key: NAVIGATOR_LOCALIZE_FOLDERS,
        group: "settings.group_navigator",
        title: "settings.navigator_localize_folders",
        kind: Kind::Switch(true),
        scoped: false,
    },
    Param {
        key: NAVIGATOR_OBJECT_TIPS,
        group: "settings.group_navigator",
        title: "settings.navigator_object_tips",
        kind: Kind::Switch(true),
        scoped: false,
    },
    Param {
        key: NAVIGATOR_FILE_TOOLTIPS,
        group: "settings.group_navigator",
        title: "settings.navigator_file_tooltips",
        kind: Kind::Switch(false),
        scoped: false,
    },
    Param {
        key: NAVIGATOR_TABLE_GRID,
        group: "settings.group_navigator",
        title: "settings.navigator_table_grid",
        kind: Kind::Switch(false),
        scoped: false,
    },
    Param {
        key: NAVIGATOR_SYNC_EDITOR,
        group: "settings.group_navigator",
        title: "settings.navigator_sync_editor",
        kind: Kind::Switch(false),
        scoped: false,
    },
    Param {
        key: NAVIGATOR_REFRESH_EDITORS,
        group: "settings.group_navigator",
        title: "settings.navigator_refresh_editors",
        kind: Kind::Switch(false),
        scoped: false,
    },
    Param {
        key: NAVIGATOR_SQL_PREVIEW,
        group: "settings.group_navigator",
        title: "settings.navigator_sql_preview",
        kind: Kind::Switch(true),
        scoped: false,
    },
    Param {
        key: NAVIGATOR_FETCH_SIZE,
        group: "settings.group_navigator",
        title: "settings.navigator_fetch_size",
        kind: Kind::Number {
            default: 5000,
            min: 100,
            max: 1_000_000,
        },
        scoped: false,
    },
    Param {
        key: NAVIGATOR_RESTORE_DEPTH,
        group: "settings.group_navigator",
        title: "settings.navigator_restore_depth",
        kind: Kind::Number {
            default: 0,
            min: 0,
            max: 20,
        },
        scoped: false,
    },
    Param {
        key: NAVIGATOR_OBJECT_DOUBLE_CLICK,
        group: "settings.group_navigator",
        title: "settings.navigator_object_double_click",
        kind: Kind::Choice(&[
            ("properties", "settings.navigator_open_properties"),
            ("expand", "settings.navigator_expand"),
        ]),
        scoped: false,
    },
    Param {
        key: NAVIGATOR_CONNECTION_DOUBLE_CLICK,
        group: "settings.group_navigator",
        title: "settings.navigator_connection_double_click",
        kind: Kind::Choice(&[
            ("expand", "settings.navigator_expand"),
            ("properties", "settings.navigator_open_properties"),
            ("connect", "settings.navigator_connect"),
            ("editor", "settings.navigator_editor"),
        ]),
        scoped: false,
    },
];

pub fn param(key: &str) -> Option<&'static Param> {
    PARAMS.iter().find(|param| param.key == key)
}

impl Param {
    pub fn default_value(&self) -> Value {
        match self.kind {
            Kind::Switch(on) => on.into(),
            Kind::Number { default, .. } => default.into(),
            Kind::Choice(values) => values[0].0.into(),
            Kind::Text => "".into(),
        }
    }

    pub fn accepts(&self, value: &Value) -> bool {
        match self.kind {
            Kind::Switch(_) => value.is_boolean(),
            Kind::Number { min, max, .. } => {
                value.as_u64().is_some_and(|n| (min..=max).contains(&n))
            }
            Kind::Choice(values) => values.iter().any(|(v, _)| value == v),
            Kind::Text => value.is_string(),
        }
    }
}

/// Where a value holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Scope {
    Global,
    Project(String),
    /// The project and the id of the profile.
    Connection(String, String),
}

/// The content of `settings.json`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Values(Map<String, Value>);

impl Values {
    pub fn from_value(value: Value) -> Self {
        match value {
            Value::Object(map) => Self(map),
            _ => Self::default(),
        }
    }

    pub fn into_value(self) -> Value {
        Value::Object(self.0)
    }

    fn map(&self, scope: &Scope) -> Option<&Map<String, Value>> {
        match scope {
            Scope::Global => Some(&self.0),
            Scope::Project(project) => self.0.get("projects")?.get(project)?.as_object(),
            Scope::Connection(project, id) => self
                .0
                .get("connections")?
                .get(format!("{project}/{id}"))?
                .as_object(),
        }
    }

    /// The value set in the scope itself, if it is one the parameter accepts.
    pub fn own(&self, scope: &Scope, key: &str) -> Option<Value> {
        let value = self.map(scope)?.get(key)?;
        // The scale is stored as a number
        let value = match (key, value.as_f64()) {
            ("scale", Some(scale)) => scale.to_string().into(),
            _ => value.clone(),
        };
        param(key)?.accepts(&value).then_some(value)
    }

    /// The value which holds in the scope.
    pub fn effective(&self, scope: &Scope, key: &str) -> Value {
        let wider = match scope {
            Scope::Global => None,
            Scope::Project(_) => Some(Scope::Global),
            Scope::Connection(project, _) => Some(Scope::Project(project.clone())),
        };
        self.own(scope, key).unwrap_or_else(|| match wider {
            Some(wider) => self.effective(&wider, key),
            None => param(key).map_or(Value::Null, Param::default_value),
        })
    }

    /// Sets the value of the scope, or with `None` removes it, so that the wider one holds.
    pub fn set(&mut self, scope: &Scope, key: &str, value: Option<Value>) {
        let value = match (key, value) {
            ("scale", Some(Value::String(scale))) => scale.parse::<f64>().ok().map(Value::from),
            (_, value) => value,
        };
        let map = match scope {
            Scope::Global => &mut self.0,
            Scope::Project(project) => object(object(&mut self.0, "projects"), project),
            Scope::Connection(project, id) => object(
                object(&mut self.0, "connections"),
                &format!("{project}/{id}"),
            ),
        };
        match value {
            Some(value) => map.insert(key.to_owned(), value),
            None => map.remove(key),
        };
    }

    /// Keeps preferences of another program, without replacing those which are already there.
    pub fn keep_imported(&mut self, imported: impl IntoIterator<Item = (String, String)>) {
        let map = object(&mut self.0, "imported");
        for (key, value) in imported {
            map.entry(key).or_insert_with(|| json!(value));
        }
    }

    pub fn imported(&self) -> usize {
        self.0
            .get("imported")
            .and_then(Value::as_object)
            .map_or(0, Map::len)
    }
}

/// The object under the key, made if there is none.
fn object<'a>(map: &'a mut Map<String, Value>, key: &str) -> &'a mut Map<String, Value> {
    let value = map.entry(key.to_owned()).or_insert_with(|| json!({}));
    if !value.is_object() {
        *value = json!({});
    }
    value.as_object_mut().expect("an object")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn narrower_scopes_override_and_reset_one_by_one() {
        let mut values = Values::from_value(json!({"unknown": 7, "scale": 1.5}));
        let global = Scope::Global;
        let project = Scope::Project("p".into());
        let connection = Scope::Connection("p".into(), "c".into());
        assert_eq!(values.effective(&connection, FETCH_SIZE), 200);
        values.set(&global, FETCH_SIZE, Some(10.into()));
        values.set(&project, FETCH_SIZE, Some(20.into()));
        values.set(&connection, FETCH_SIZE, Some(30.into()));
        assert_eq!(values.effective(&connection, FETCH_SIZE), 30);
        values.set(&connection, FETCH_SIZE, None);
        assert_eq!(values.effective(&connection, FETCH_SIZE), 20);
        assert_eq!(values.effective(&global, FETCH_SIZE), 10);
        // A value out of range does not hold
        values.set(&project, FETCH_SIZE, Some(0.into()));
        assert_eq!(values.effective(&connection, FETCH_SIZE), 10);
        assert_eq!(values.own(&global, "scale"), Some("1.5".into()));
        values.set(&global, "scale", Some("2".into()));
        let stored = values.into_value();
        assert_eq!(stored["scale"], 2.0);
        assert_eq!(stored["unknown"], 7);
    }
}
