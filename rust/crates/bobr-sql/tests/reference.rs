//! Boundaries fixed by the Java tests (`SQLScriptParserTest`), with the offsets an editor needs.

use bobr_sql::{Dialect, Element, Kind, Options, Script, Selection, Splitter};

fn splitter(dialect: Dialect) -> Splitter {
    Splitter::new(dialect, Options::default())
}

fn ranges(elements: &[Element]) -> Vec<(usize, usize)> {
    elements
        .iter()
        .map(|e| (e.offset, e.offset + e.length))
        .collect()
}

#[test]
fn offsets_count_utf16_units_with_both_line_endings() {
    for line_end in ["\n", "\r\n"] {
        let text = format!("SELECT '😀Я';{line_end}SELECT :value");
        let second = 13 + line_end.len();
        let elements = splitter(Dialect::Basic).split(&text);
        assert_eq!(ranges(&elements), [(0, 13), (second, second + 13)]);
        let Kind::Query { parameters, .. } = &elements[1].kind else {
            panic!("not a query");
        };
        assert_eq!(
            (parameters[0].name.as_str(), parameters[0].offset),
            ("value", 7)
        );

        let script = Script::new(&text);
        assert_eq!(script.byte_offset(13), 16);
        assert_eq!(&text[script.byte_offset(second)..], "SELECT :value");
        assert_eq!(script.line_column(second + 3), (1, 3));
    }
}

#[test]
fn cursor_skips_semicolons_in_strings_and_comments() {
    let script = Script::new("SELECT ';' /* ; */ -- ;\nFROM t; SELECT 2");
    let splitter = Splitter::new(
        Dialect::Basic,
        Options {
            script_mode: false,
            ..Options::default()
        },
    );
    for (cursor, range) in [(29, (0, 31)), (30, (0, 31)), (31, (0, 31)), (40, (32, 40))] {
        let element = splitter.statement_at(&script, cursor).unwrap();
        assert_eq!(ranges(&[element]), [range], "cursor {cursor}");
    }
    assert_eq!(splitter.statement_at(&script, 41), None);
    assert_eq!(splitter.statement_at(&Script::new(""), 0), None);
}

#[test]
fn an_unfinished_statement_reaches_the_end_and_must_not_run() {
    for tail in ["SELECT 'open; still open", "SELECT 2 /* open; still open"] {
        let text = format!("SELECT 1; {tail}");
        let elements = splitter(Dialect::Basic).split(&text);
        assert_eq!(ranges(&elements), [(0, 9), (10, text.len())]);
        assert!(elements[0].complete);
        assert!(!elements[1].complete, "{tail}");
    }
}

#[test]
fn a_control_command_follows_a_long_statement() {
    let text = format!("SELECT '{}';\n@set value = 1", "x".repeat(8182));
    let elements = splitter(Dialect::Basic).split(&text);
    assert_eq!(ranges(&elements), [(0, 8192), (8193, 8207)]);
    assert!(matches!(&elements[1].kind, Kind::Control { command, .. } if command == "set"));
}

#[test]
fn dialect_delimiters() {
    let texts = |dialect, script: &str| -> Vec<String> {
        splitter(dialect)
            .split(script)
            .into_iter()
            .map(|e| e.text)
            .collect()
    };
    assert_eq!(
        texts(Dialect::PostgreSql, "select $$a;b$$; select 2"),
        ["select $$a;b$$", "select 2"]
    );
    assert_eq!(
        texts(Dialect::SqlServer, "select 1\nGO\nselect 2"),
        ["select 1\n", "select 2"]
    );
    assert_eq!(
        texts(
            Dialect::MySql,
            "DELIMITER //\nselect 'a;b';//\nDELIMITER ;\nselect 3;"
        ),
        ["DELIMITER //", "select 'a;b';", "DELIMITER ;", "select 3"]
    );
    assert_eq!(Dialect::from_id("oracle"), None);
}

#[test]
fn a_selection_is_stale_once_the_document_changes() {
    let element = splitter(Dialect::Basic).split("select 1").remove(0);
    let selection = Selection {
        revision: 4,
        element,
    };
    assert_eq!(selection.runnable(4), Some("select 1"));
    assert_eq!(selection.runnable(5), None);
}

#[test]
fn a_long_script_can_be_left_midway() {
    let script = Script::new(&"select 1;\n".repeat(100_000));
    let splitter = splitter(Dialect::Basic);
    assert_eq!(splitter.statements(&script).take(3).count(), 3);
}
