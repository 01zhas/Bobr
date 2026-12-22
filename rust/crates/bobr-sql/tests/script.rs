use bobr_sql::analysis::Danger;
use bobr_sql::script::{
    CommitType, Consent, ErrorHandling, Failure, Finish, Host, OnError, Outcome, Risk, RiskKind,
    Runner, Settings, Status, Stop, Target, Values, Variables,
};
use bobr_sql::{Dialect, Options, Splitter};

/// A host that writes down everything it is asked to do.
#[derive(Default)]
struct Script {
    sent: Vec<String>,
    echoed: Vec<String>,
    risks: Vec<Vec<Risk>>,
    /// Answers in order; with none left the answer is yes and success.
    confirm: Vec<bool>,
    consent: Vec<Consent>,
    values: Vec<Values>,
    outcomes: Vec<Outcome>,
    on_error: Vec<OnError>,
    cancel_after: Option<usize>,
}

fn next<T>(answers: &mut Vec<T>) -> Option<T> {
    (!answers.is_empty()).then(|| answers.remove(0))
}

impl Host for Script {
    fn confirm(&mut self, risks: &[Risk]) -> bool {
        self.risks.push(risks.to_vec());
        next(&mut self.confirm).unwrap_or(true)
    }
    fn consent(&mut self, _sql: &str) -> Consent {
        next(&mut self.consent).unwrap_or(Consent::Cancel)
    }
    fn values(&mut self, _names: &[&str]) -> Values {
        next(&mut self.values).unwrap_or(Values::Cancel)
    }
    fn execute(&mut self, sql: &str) -> Outcome {
        self.sent.push(sql.to_owned());
        next(&mut self.outcomes).unwrap_or(Outcome::Completed { updated: None })
    }
    fn echo(&mut self, text: &str) {
        self.echoed.push(text.to_owned());
    }
    fn on_error(&mut self, _failure: &Failure) -> OnError {
        next(&mut self.on_error).unwrap_or(OnError::Default)
    }
    fn cancelled(&self) -> bool {
        self.cancel_after.is_some_and(|n| self.sent.len() >= n)
    }
}

fn run(
    host: &mut Script,
    settings: Settings,
    text: &str,
    target: Target,
) -> bobr_sql::script::Report {
    run_as(Dialect::PostgreSql, host, settings, text, target)
}

fn run_as(
    dialect: Dialect,
    host: &mut Script,
    settings: Settings,
    text: &str,
    target: Target,
) -> bobr_sql::script::Report {
    let splitter = Splitter::new(dialect, Options::default());
    Runner {
        splitter: &splitter,
        dialect,
        settings,
    }
    .run(text, &target, &mut Variables::default(), host)
}

fn utf16(text: &str, part: &str) -> usize {
    text[..text.find(part).unwrap()].encode_utf16().count()
}

fn failed(message: &str, position: Option<usize>) -> Outcome {
    Outcome::Failed(Failure {
        message: message.into(),
        position,
    })
}

/// The scenario of the acceptance criteria: an own delimiter, a CTE, a parameter and an error.
#[test]
fn script_with_delimiter_cte_parameter_and_error() {
    let text = "@set name = 'Ян'\n\
                @echo for ${name}\n\
                delimiter //\n\
                WITH t AS (SELECT 1; ) SELECT * FROM t//\n\
                SELECT :name, missing FROM t//\n\
                SELECT 3//\n";
    let mut host = Script {
        outcomes: vec![
            Outcome::Completed { updated: None },
            // Points at `missing` in the sent text.
            failed("no column", Some("SELECT 'Ян', ".chars().count())),
        ],
        ..Default::default()
    };
    // `delimiter` is a command of MySQL scripts.
    let report = run_as(
        Dialect::MySql,
        &mut host,
        Settings::default(),
        text,
        Target::Script,
    );
    assert_eq!(host.echoed, ["for 'Ян'"]);
    assert_eq!(
        host.sent,
        [
            "WITH t AS (SELECT 1; ) SELECT * FROM t",
            "SELECT 'Ян', missing FROM t"
        ]
    );
    assert_eq!(report.stopped, Some(Stop::Error));
    let statuses: Vec<(usize, &Status)> = report
        .steps
        .iter()
        .map(|s| (s.at.start, &s.status))
        .collect();
    assert_eq!(
        statuses,
        [
            (0, &Status::Command),
            (utf16(text, "@echo"), &Status::Command),
            (utf16(text, "delimiter"), &Status::Command),
            (utf16(text, "WITH"), &Status::Completed { updated: None }),
            (
                utf16(text, "SELECT :name"),
                &Status::Failed(Failure {
                    message: "no column".into(),
                    position: Some(utf16(text, "missing")),
                })
            ),
        ]
    );
}

#[test]
fn refused_confirmation_sends_nothing() {
    for (sql, danger) in [
        ("delete from t", Danger::AllRows),
        ("update t set a = 1", Danger::AllRows),
        ("drop table t", Danger::Destroys),
    ] {
        let text = format!("select 1;\n{sql};");
        let mut host = Script {
            confirm: vec![false],
            ..Default::default()
        };
        let report = run(&mut host, Settings::default(), &text, Target::Script);
        assert!(host.sent.is_empty(), "{sql}");
        assert_eq!(report.stopped, Some(Stop::Declined));
        assert_eq!(host.risks[0].len(), 1);
        assert_eq!(host.risks[0][0].kind, RiskKind::Danger(danger), "{sql}");
    }
}

#[test]
fn unfinished_statement_needs_consent() {
    let mut host = Script {
        confirm: vec![false],
        ..Default::default()
    };
    run(&mut host, Settings::default(), "select 'a", Target::Script);
    assert!(host.sent.is_empty());
    assert_eq!(host.risks[0][0].kind, RiskKind::Unfinished);
}

#[test]
fn selection_and_current_statement() {
    let text = "select 'ё';\nselect :a;\nselect 3;";
    let start = utf16(text, "select :a");
    for target in [
        Target::Selection(start..start + "select :a".len()),
        Target::Current(start + 2),
    ] {
        let mut host = Script {
            values: vec![Values::Given(vec![String::new()])],
            ..Default::default()
        };
        let report = run(&mut host, Settings::default(), text, target);
        assert_eq!(host.sent, ["select NULL"]);
        assert_eq!(report.steps[0].at.start, start);
    }
}

#[test]
fn parameters_cancel_and_ignore() {
    let mut host = Script::default();
    let report = run(&mut host, Settings::default(), "select :a", Target::Script);
    assert!(host.sent.is_empty());
    assert_eq!(report.stopped, Some(Stop::Declined));

    let mut host = Script {
        values: vec![Values::Ignore],
        ..Default::default()
    };
    run(
        &mut host,
        Settings::default(),
        "select :a;\nselect :b;",
        Target::Script,
    );
    assert_eq!(host.sent, ["select :a", "select :b"]);
}

#[test]
fn a_value_that_makes_a_danger_is_asked_about() {
    let mut host = Script {
        values: vec![Values::Given(vec!["drop table t".into()])],
        confirm: vec![false],
        ..Default::default()
    };
    let report = run(&mut host, Settings::default(), "${q}", Target::Script);
    assert!(host.sent.is_empty());
    assert_eq!(report.stopped, Some(Stop::Declined));
}

#[test]
fn errors_and_transaction() {
    let text = "insert into t values (1);\ninsert into t values (2);\ninsert into t values (3);";
    let at_end = |errors| Settings {
        errors,
        commit: CommitType::AtEnd,
        ..Default::default()
    };
    let second_fails = || Script {
        outcomes: vec![
            Outcome::Completed { updated: Some(1) },
            failed("duplicate", None),
        ],
        ..Default::default()
    };
    for (errors, sent, finish, stopped) in [
        (
            ErrorHandling::StopRollback,
            2,
            Finish::Rollback,
            Some(Stop::Error),
        ),
        (
            ErrorHandling::StopCommit,
            2,
            Finish::Commit,
            Some(Stop::Error),
        ),
        (ErrorHandling::Ignore, 3, Finish::Commit, None),
    ] {
        let mut host = second_fails();
        let report = run(&mut host, at_end(errors), text, Target::Script);
        assert_eq!(host.sent.len(), sent, "{errors:?}");
        assert_eq!(report.finish, finish, "{errors:?}");
        assert_eq!(report.stopped, stopped, "{errors:?}");
    }

    let mut host = second_fails();
    host.on_error = vec![OnError::Retry];
    let report = run(
        &mut host,
        at_end(ErrorHandling::StopRollback),
        text,
        Target::Script,
    );
    assert_eq!(host.sent.len(), 4);
    assert_eq!(host.sent[1], host.sent[2]);
    assert_eq!(report.finish, Finish::Commit);
}

#[test]
fn lost_connection_and_cancel_end_the_run() {
    let text = "select 1;\nselect 2;";
    let mut host = Script {
        outcomes: vec![Outcome::Unknown("closed".into())],
        on_error: vec![OnError::Retry],
        ..Default::default()
    };
    let settings = Settings {
        errors: ErrorHandling::Ignore,
        commit: CommitType::AtEnd,
        ..Default::default()
    };
    let report = run(&mut host, settings, text, Target::Script);
    assert_eq!(host.sent, ["select 1"]);
    assert_eq!(report.stopped, Some(Stop::ConnectionLost));
    assert_eq!(report.finish, Finish::Leave);

    let mut host = Script {
        cancel_after: Some(1),
        ..Default::default()
    };
    let report = run(&mut host, settings, text, Target::Script);
    assert_eq!(host.sent, ["select 1"]);
    assert_eq!(report.stopped, Some(Stop::Canceled));
}

#[test]
fn a_connection_that_confirms_changes() {
    let text = "select 1;\ninsert into t values (1);\ninsert into t values (2);";
    let settings = Settings {
        confirm_execute: true,
        ..Default::default()
    };
    let mut host = Script {
        consent: vec![Consent::Skip, Consent::Cancel],
        ..Default::default()
    };
    let report = run(&mut host, settings, text, Target::Script);
    assert_eq!(host.sent, ["select 1"]);
    assert_eq!(report.steps[1].status, Status::Skipped);
    assert_eq!(report.stopped, Some(Stop::Declined));

    let mut host = Script {
        consent: vec![Consent::YesToAll],
        ..Default::default()
    };
    run(&mut host, settings, text, Target::Script);
    assert_eq!(host.sent.len(), 3);
}

#[test]
fn commands() {
    let text = "@set \"Low\" = 1\n@set up = ${missing:2}\n@echo ${\"Low\"} ${up}\n@unset up\n@echo ${up}\n";
    let mut host = Script::default();
    let report = run(&mut host, Settings::default(), text, Target::Script);
    assert_eq!(host.echoed, ["${\"Low\"} 2", "${up}"]);
    assert_eq!(report.stopped, None);

    for bad in [
        "@set = 1",
        "@set a 1",
        "@set a b = 1",
        "@unset a b",
        "@export {}",
    ] {
        let mut host = Script::default();
        let report = run(&mut host, Settings::default(), bad, Target::Script);
        assert!(matches!(report.steps[0].status, Status::Failed(_)), "{bad}");
    }
}

#[test]
fn own_delimiter_of_a_connection() {
    let splitter = Splitter::new(
        Dialect::PostgreSql,
        Options {
            extra_delimiters: vec!["//".into()],
            ..Default::default()
        },
    );
    let mut host = Script::default();
    Runner {
        splitter: &splitter,
        dialect: Dialect::PostgreSql,
        settings: Settings::default(),
    }
    .run(
        "select 1//\nselect 2//",
        &Target::Script,
        &mut Variables::default(),
        &mut host,
    );
    assert_eq!(host.sent, ["select 1", "select 2"]);
}
