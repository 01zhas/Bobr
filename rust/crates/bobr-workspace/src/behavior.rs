//! How a connection of DBeaver behaves: its type (development, test, production or a custom
//! one), read-only mode, bootstrap settings, keep-alive and idle disconnect. Ported from
//! `DBPConnectionType`, `DataSourceSerializerModern` and `DataSourceMonitorJob`.

use std::collections::BTreeMap;

use serde_json::Value;

/// A type of connections. The periods are in seconds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConnectionType {
    pub id: String,
    pub name: String,
    /// `R,G,B` of the light theme.
    pub color: String,
    pub color_dark: String,
    pub auto_commit: bool,
    pub confirm_execute: bool,
    pub confirm_data_change: bool,
    pub smart_commit: bool,
    pub smart_commit_recover: bool,
    pub auto_close_transactions: bool,
    pub close_transactions_period: i32,
    pub auto_close_connections: bool,
    pub close_connections_period: i32,
}

/// The types which DBeaver defines itself: `dev`, `test` and `prod`.
pub fn system_types() -> Vec<ConnectionType> {
    let dev = ConnectionType {
        id: "dev".to_owned(),
        name: "Development".to_owned(),
        color: "255,255,255".to_owned(),
        color_dark: "255,255,255".to_owned(),
        auto_commit: true,
        confirm_execute: false,
        confirm_data_change: false,
        smart_commit: false,
        smart_commit_recover: true,
        auto_close_transactions: true,
        close_transactions_period: 1800,
        auto_close_connections: true,
        close_connections_period: 14400,
    };
    let test = ConnectionType {
        id: "test".to_owned(),
        name: "Test".to_owned(),
        color: "214,250,207".to_owned(),
        color_dark: "64,89,66".to_owned(),
        confirm_data_change: true,
        close_transactions_period: 900,
        close_connections_period: 7200,
        ..dev.clone()
    };
    let prod = ConnectionType {
        id: "prod".to_owned(),
        name: "Production".to_owned(),
        color: "250,207,207".to_owned(),
        color_dark: "97,61,63".to_owned(),
        auto_commit: false,
        confirm_execute: true,
        confirm_data_change: true,
        smart_commit_recover: false,
        close_transactions_period: 600,
        close_connections_period: 3600,
        ..dev.clone()
    };
    vec![dev, test, prod]
}

/// The system types and those of `connection-types` of a `data-sources.json`. A known id is not
/// overridden by the file.
pub fn connection_types(data_sources: &Value) -> BTreeMap<String, ConnectionType> {
    let mut types: BTreeMap<_, _> = system_types()
        .into_iter()
        .map(|kind| (kind.id.clone(), kind))
        .collect();
    let custom = data_sources["connection-types"].as_object();
    for (id, fields) in custom.into_iter().flatten() {
        types.entry(id.clone()).or_insert_with(|| ConnectionType {
            id: id.clone(),
            name: text(&fields["name"]),
            color: text(&fields["color"]),
            color_dark: text(&fields["colorDark"]),
            auto_commit: flag(&fields["auto-commit"]),
            confirm_execute: flag(&fields["confirm-execute"]),
            confirm_data_change: flag(&fields["confirm-data-change"]),
            smart_commit: flag(&fields["smart-commit"]),
            smart_commit_recover: flag(&fields["smart-commit-recover"]),
            auto_close_transactions: flag(&fields["auto-close-transactions"]),
            close_transactions_period: number(&fields["close-transactions-period"]),
            auto_close_connections: flag(&fields["auto-close-connections"]),
            close_connections_period: number(&fields["close-connections-period"]),
        });
    }
    types
}

/// When a command of a connection runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    BeforeConnect,
    AfterConnect,
    BeforeDisconnect,
    AfterDisconnect,
}

/// An enabled `DBRShellCommand` of `events` of a configuration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShellCommand {
    pub event: Event,
    pub command: String,
    pub working_directory: Option<String>,
    /// Go on only when the process has ended or the time has passed.
    pub wait: bool,
    /// Negative: wait for as long as it takes.
    pub timeout_ms: i32,
    pub terminate_at_disconnect: bool,
    pub pause_after_ms: i32,
}

fn commands(events: &Value) -> Vec<ShellCommand> {
    let events = events.as_object().into_iter().flatten();
    events
        .filter(|(_, fields)| flag(&fields["enabled"]))
        .filter_map(|(name, fields)| {
            // as in DBeaver, an unknown name means before connecting
            let event = match name.as_str() {
                "AFTER_CONNECT" => Event::AfterConnect,
                "BEFORE_DISCONNECT" => Event::BeforeDisconnect,
                "AFTER_DISCONNECT" => Event::AfterDisconnect,
                _ => Event::BeforeConnect,
            };
            let command = filled(&fields["command"]).filter(|c| !c.trim().is_empty())?;
            Some(ShellCommand {
                event,
                command,
                working_directory: filled(&fields["workingDirectory"]),
                wait: flag(&fields["wait-process"]),
                timeout_ms: number(&fields["wait-process-timeout"]),
                terminate_at_disconnect: flag(&fields["terminate-at-disconnect"]),
                pause_after_ms: number(&fields["pauseAfterExecute"]),
            })
        })
        .collect()
}

/// What one connection asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Behavior {
    pub kind: ConnectionType,
    /// The colour of the connection, or else of its type.
    pub color: String,
    pub read_only: bool,
    pub auto_commit: bool,
    /// A `java.sql.Connection` isolation level.
    pub isolation: Option<i32>,
    pub default_catalog: Option<String>,
    pub default_schema: Option<String>,
    /// Statements to run after connecting, in order.
    pub init_queries: Vec<String>,
    /// Go on connecting when one of them fails.
    pub ignore_errors: bool,
    /// Seconds between keep-alive requests.
    pub keep_alive: Option<i32>,
    /// Seconds without activity after which the connection is closed.
    pub idle_disconnect: Option<i32>,
    /// Seconds without activity after which an open transaction is rolled back.
    pub idle_rollback: Option<i32>,
    /// The commands to run around connecting and disconnecting.
    pub commands: Vec<ShellCommand>,
}

/// Reads one entry of `connections` of a `data-sources.json`. An unknown type is a development
/// one, as in DBeaver.
pub fn behavior(profile: &Value, types: &BTreeMap<String, ConnectionType>) -> Behavior {
    let configuration = &profile["configuration"];
    let kind = types
        .get(&text(&configuration["type"]))
        .or_else(|| types.get("dev"))
        .cloned()
        .unwrap_or_else(|| system_types().remove(0));
    let bootstrap = &configuration["bootstrap"];
    let color = filled(&configuration["color"]).unwrap_or_else(|| kind.color.clone());
    let auto_commit = bootstrap.get("autocommit").map_or(kind.auto_commit, flag);
    let close_idle = configuration
        .get("closeIdleConnection")
        .is_none_or(|value| value.is_null() || flag(value));
    let idle_disconnect = if !close_idle {
        None
    } else {
        positive(number(&configuration["closeIdle"])).or_else(|| {
            positive(kind.close_connections_period).filter(|_| kind.auto_close_connections)
        })
    };
    Behavior {
        color,
        read_only: flag(&profile["read-only"]),
        auto_commit,
        isolation: bootstrap.get("txnIsolation").map(number),
        default_catalog: filled(&bootstrap["defaultCatalog"]),
        default_schema: filled(&bootstrap["defaultSchema"]),
        init_queries: bootstrap["query"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(filled)
            .collect(),
        ignore_errors: flag(&bootstrap["ignoreErrors"]),
        keep_alive: positive(number(&configuration["keepAlive"])),
        idle_disconnect,
        idle_rollback: positive(kind.close_transactions_period)
            .filter(|_| kind.auto_close_transactions),
        commands: commands(&configuration["events"]),
        kind,
    }
}

/// Java `Boolean.parseBoolean` of the value as text.
fn flag(value: &Value) -> bool {
    match value {
        Value::Bool(flag) => *flag,
        Value::String(text) => text.eq_ignore_ascii_case("true"),
        _ => false,
    }
}

/// `CommonUtils.toInt`: zero for what is not a number.
fn number(value: &Value) -> i32 {
    let number = match value {
        Value::Number(number) => number.as_f64(),
        Value::String(text) => text.trim().parse().ok(),
        _ => None,
    };
    number.map_or(0, |number: f64| number as i32)
}

fn positive(number: i32) -> Option<i32> {
    (number > 0).then_some(number)
}

fn text(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_owned()
}

fn filled(value: &Value) -> Option<String> {
    Some(text(value)).filter(|text| !text.is_empty())
}
