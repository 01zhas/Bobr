//! The contract of the extension API: lifecycle, diagnostics and permissions.

#[path = "../examples/demo/extension.rs"]
mod demo;

use std::cell::Cell;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use bobr_core::{Error, ErrorCode};
use bobr_extensions::{
    API_VERSION, ApiVersion, Command, ConnectionInfo, Context, Contribution, Extension, Host,
    Manifest, Permission, Registry, Secret,
};
use demo::Demo;

const COMMAND: &str = "bobr.demo.describe_connection";

#[derive(Default)]
struct TestHost {
    reads: Cell<usize>,
}

impl Host for TestHost {
    fn connection(&self) -> Option<ConnectionInfo> {
        self.reads.set(self.reads.get() + 1);
        Some(ConnectionInfo {
            name: "Sample".into(),
            driver: "sqlite".into(),
        })
    }

    fn secret(&self, extension_id: &str, key: &str) -> Option<Secret> {
        self.reads.set(self.reads.get() + 1);
        Some(Secret::new(format!("{extension_id}/{key}")))
    }
}

#[derive(Clone, Copy, Default, PartialEq)]
enum Fail {
    #[default]
    Nothing,
    Activate,
    ActivatePanic,
    ManifestPanic,
    Command,
    CommandPanic,
}

#[derive(Default)]
struct Probe {
    id: &'static str,
    command: &'static str,
    api: Option<ApiVersion>,
    fail: Fail,
    /// Activations minus deactivations.
    active: Arc<AtomicUsize>,
}

impl Probe {
    fn new(id: &'static str, command: &'static str) -> Self {
        Self {
            id,
            command,
            ..Self::default()
        }
    }

    fn failing(id: &'static str, command: &'static str, fail: Fail) -> Box<Self> {
        Box::new(Self {
            fail,
            ..Self::new(id, command)
        })
    }
}

impl Extension for Probe {
    fn manifest(&self) -> Manifest {
        assert!(self.fail != Fail::ManifestPanic, "broken manifest");
        Manifest {
            id: self.id.into(),
            version: "1".into(),
            api: self.api.unwrap_or(API_VERSION),
            permissions: vec![Permission::Secrets],
        }
    }

    fn contributions(&self) -> Vec<Contribution> {
        vec![Contribution::Command(Arc::new(ProbeCommand(
            self.command,
            self.fail,
        )))]
    }

    fn activate(&self) -> Result<(), Error> {
        assert!(self.fail != Fail::ActivatePanic, "password=hunter2");
        if self.fail == Fail::Activate {
            return Err(Error::new(ErrorCode::Internal, "no license"));
        }
        self.active.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    fn deactivate(&self) {
        self.active.fetch_sub(1, Ordering::Relaxed);
    }
}

struct ProbeCommand(&'static str, Fail);

impl Command for ProbeCommand {
    fn id(&self) -> &str {
        self.0
    }

    fn run(&self, context: &Context) -> Result<String, Error> {
        assert!(self.1 != Fail::CommandPanic, "broken handler");
        if self.1 == Fail::Command {
            return Err(Error::new(ErrorCode::Database, "no such table"));
        }
        Ok(context
            .secret("token")?
            .map_or_else(String::new, |secret| secret.expose().to_owned()))
    }
}

fn report(result: Result<impl std::fmt::Debug, Error>) -> String {
    result.expect_err("must fail").report()
}

#[test]
fn installed_extension_works_only_while_enabled() {
    let host = TestHost::default();
    let mut registry = Registry::new();
    let id = registry.install(Box::new(Demo { version: "1.0" })).unwrap();
    assert_eq!(registry.commands().count(), 0);
    assert!(report(registry.run_command(COMMAND, &host)).contains("No enabled extension"));

    registry.enable(&id).unwrap();
    registry.grant(&id, Permission::Connection).unwrap();
    assert_eq!(registry.commands().collect::<Vec<_>>(), [COMMAND]);
    assert_eq!(registry.exporters().collect::<Vec<_>>(), ["bobr.demo.tsv"]);
    assert_eq!(
        registry.run_command(COMMAND, &host).unwrap(),
        "Sample (sqlite)"
    );

    registry.disable(&id).unwrap();
    assert!(registry.run_command(COMMAND, &host).is_err());
    registry.uninstall(&id).unwrap();
    assert_eq!(registry.extensions().count(), 0);
    assert!(report(registry.enable(&id)).contains("is not installed"));
}

#[test]
fn access_is_not_granted_by_default() {
    let host = TestHost::default();
    let mut registry = Registry::new();
    assert!(
        registry
            .start(vec![Box::new(Demo { version: "1.0" })])
            .is_empty()
    );
    assert!(report(registry.run_command(COMMAND, &host)).contains("no Connection permission"));
    registry
        .install(Box::new(Probe::new("probe", "probe.run")))
        .unwrap();
    registry.enable("probe").unwrap();
    assert!(report(registry.run_command("probe.run", &host)).contains("no Secrets permission"));
    assert_eq!(host.reads.get(), 0, "the host must not be asked");

    // Only what the manifest asks for can be granted.
    assert!(registry.grant("bobr.demo", Permission::Secrets).is_err());
    registry.grant("probe", Permission::Secrets).unwrap();
    assert_eq!(
        registry.run_command("probe.run", &host).unwrap(),
        "probe/token"
    );
    registry.revoke("probe", Permission::Secrets).unwrap();
    assert!(registry.run_command("probe.run", &host).is_err());
    assert_eq!(
        format!("{:?}", Secret::new("hunter2")),
        "Secret([REDACTED])"
    );
}

#[test]
fn a_broken_extension_does_not_stop_the_start() {
    let mut future = Probe::new("future", "future.run");
    future.api = Some(ApiVersion { major: 2, minor: 0 });
    let mut registry = Registry::new();
    let errors = registry.start(vec![
        Box::new(Probe::new("first", "first.run")),
        Box::new(Probe::new("first", "other.run")),
        Box::new(Probe::new("thief", "first.run")),
        Box::new(future),
        Probe::failing("panics", "panics.run", Fail::ManifestPanic),
        Probe::failing("fails", "fails.run", Fail::Activate),
        Probe::failing("crashes", "crashes.run", Fail::ActivatePanic),
        Box::new(Demo { version: "1.0" }),
    ]);
    let reports: Vec<String> = errors.iter().map(Error::report).collect();
    let expected = [
        "Extension first is already installed",
        "first.run already belongs to extension first",
        "Extension future 1 needs API 2.0, Bobr provides 1.0",
        "installation panicked",
        "Extension fails: activation failed",
        "Extension crashes: activation panicked",
    ];
    assert_eq!(reports.len(), expected.len(), "{reports:?}");
    for (report, expected) in reports.iter().zip(expected) {
        assert!(report.contains(expected), "{report}");
    }
    assert!(reports[4].contains("caused by: no license"));
    assert!(!reports[5].contains("hunter2"));
    assert_eq!(
        registry.commands().collect::<Vec<_>>(),
        [COMMAND, "first.run"]
    );
    // What failed to activate stays installed and disabled.
    let disabled: Vec<&str> = registry
        .extensions()
        .filter(|(_, enabled)| !enabled)
        .map(|(manifest, _)| manifest.id.as_str())
        .collect();
    assert_eq!(disabled, ["crashes", "fails"]);
}

#[test]
fn a_failing_handler_is_named_and_stays_usable() {
    let host = TestHost::default();
    let mut registry = Registry::new();
    assert!(
        registry
            .start(vec![
                Probe::failing("fails", "fails.run", Fail::Command),
                Probe::failing("panics", "panics.run", Fail::CommandPanic),
            ])
            .is_empty()
    );
    for _ in 0..2 {
        let error = registry.run_command("fails.run", &host).unwrap_err();
        assert_eq!(error.code(), ErrorCode::Database);
        assert_eq!(
            error.report(),
            "database: Extension fails: fails.run failed\ncaused by: no such table"
        );
        assert_eq!(
            report(registry.run_command("panics.run", &host)),
            "internal: Extension panics: panics.run panicked"
        );
    }
}

#[test]
fn a_version_change_keeps_a_working_version() {
    let host = TestHost::default();
    let mut registry = Registry::new();
    let old = Probe::new("probe", "probe.run");
    let old_active = old.active.clone();
    assert!(
        registry
            .start(vec![
                Box::new(old),
                Box::new(Probe::new("other", "other.run"))
            ])
            .is_empty()
    );
    registry.grant("probe", Permission::Secrets).unwrap();

    let mut future = Probe::new("probe", "probe.run");
    future.api = Some(ApiVersion { major: 1, minor: 1 });
    let rejected = [
        Box::new(future),
        Box::new(Probe::new("probe", "other.run")),
        Probe::failing("probe", "probe.run", Fail::Activate),
        Probe::failing("probe", "probe.run", Fail::ActivatePanic),
    ];
    for extension in rejected {
        assert!(registry.update(extension).is_err());
        assert_eq!(old_active.load(Ordering::Relaxed), 1);
        assert_eq!(
            registry.run_command("probe.run", &host).unwrap(),
            "probe/token"
        );
    }

    let new = Probe::new("probe", "probe.run2");
    let new_active = new.active.clone();
    registry.update(Box::new(new)).unwrap();
    assert_eq!(old_active.load(Ordering::Relaxed), 0);
    assert_eq!(new_active.load(Ordering::Relaxed), 1);
    assert!(registry.run_command("probe.run", &host).is_err());
    assert_eq!(
        registry.run_command("probe.run2", &host).unwrap(),
        "probe/token"
    );
    assert!(
        registry
            .update(Box::new(Probe::new("absent", "absent.run")))
            .is_err()
    );
}

#[test]
fn a_grant_that_the_new_version_does_not_ask_for_is_dropped() {
    let mut registry = Registry::new();
    registry
        .install(Box::new(Probe::new("bobr.demo", "probe.run")))
        .unwrap();
    registry.grant("bobr.demo", Permission::Secrets).unwrap();
    // The demo extension asks only for the connection.
    registry.update(Box::new(Demo { version: "2.0" })).unwrap();
    registry
        .update(Box::new(Probe::new("bobr.demo", "probe.run")))
        .unwrap();
    registry.enable("bobr.demo").unwrap();
    assert!(
        report(registry.run_command("probe.run", &TestHost::default()))
            .contains("no Secrets permission")
    );
}

#[test]
fn export_passes_on_the_error_of_the_rows() {
    let host = TestHost::default();
    let mut registry = Registry::new();
    assert!(
        registry
            .start(vec![Box::new(Demo { version: "1.0" })])
            .is_empty()
    );
    let columns = ["a".to_owned(), "b".to_owned()];
    let rows = [
        Ok(vec![Some("1\t2".to_owned()), None]),
        Err(Error::new(ErrorCode::Database, "canceled")),
    ];
    let mut out = Vec::new();
    let result = registry.export(
        "bobr.demo.tsv",
        &host,
        &columns,
        &mut rows.into_iter(),
        &mut out,
    );
    assert_eq!(
        report(result),
        "database: Extension bobr.demo: bobr.demo.tsv failed\ncaused by: canceled"
    );
    assert_eq!(out, b"a\tb\n1 2\t\n");
}
