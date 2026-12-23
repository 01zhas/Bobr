//! Acceptance of the formatter: what a user of the editor relies on.

use bobr_sql::Dialect;
use bobr_sql::format::{Edit, Formatted, Options, apply, format};

fn options() -> Options {
    Options::new(Dialect::PostgreSql)
}

fn run(text: &str) -> String {
    let result = format(Dialect::PostgreSql, text, None, 0, &options()).expect("formats");
    apply(text, &result.edits)
}

fn utf16(text: &str) -> usize {
    text.encode_utf16().count()
}

/// The edits that take the result back, as an editor records them for its single undo step.
fn undo(text: &str, edits: &[Edit]) -> Vec<Edit> {
    let units: Vec<u16> = text.encode_utf16().collect();
    let (mut added, mut removed) = (0, 0);
    edits
        .iter()
        .map(|edit| {
            let start = edit.start + added - removed;
            added += utf16(&edit.text);
            removed += edit.end - edit.start;
            Edit {
                start,
                end: start + utf16(&edit.text),
                text: String::from_utf16(&units[edit.start..edit.end]).expect("whole characters"),
            }
        })
        .collect()
}

#[test]
fn keeps_crlf_unicode_comments_and_placeholders_and_undoes_in_one_step() {
    let text = "-- отчёт 😀\r\nSELECT /*+ hint */ \"Имя\", 'a  b\r\n c', :p, ${v}, $1 FROM t -- хвост\r\nWHERE x = ?\r\n";
    let result = format(Dialect::PostgreSql, text, None, 0, &options()).expect("formats");
    let formatted = apply(text, &result.edits);
    for kept in [
        "-- отчёт 😀\r\n",
        "/*+ hint */",
        "\"Имя\"",
        "'a  b\r\n c'",
        ":p",
        "${v}",
        "$1",
        "-- хвост\r\n",
    ] {
        assert!(formatted.contains(kept), "{kept:?} in {formatted:?}");
    }
    assert!(formatted.ends_with("x = ?\r\n"), "{formatted:?}");
    assert!(!formatted.replace("\r\n", "").contains(['\r', '\n']));
    assert_eq!(apply(&formatted, &undo(text, &result.edits)), text);
    assert_eq!(run(&formatted), formatted);
}

#[test]
fn edits_stay_inside_the_selection() {
    let text = "select 1;  \nSELECT a,b FROM t ;\nselect   3";
    let start = utf16("select 1;");
    let end = utf16("select 1;  \nSELECT a,b FROM t ;\n");
    let result =
        format(Dialect::PostgreSql, text, Some(start..end), 0, &options()).expect("formats");
    assert!(!result.edits.is_empty());
    assert!(
        result
            .edits
            .iter()
            .all(|e| e.start >= start + 3 && e.end < end),
        "{:?}",
        result.edits
    );
    assert_eq!(
        apply(text, &result.edits),
        "select 1;  \nselect\n    a,\n    b\nfrom\n    t ;\nselect   3"
    );
}

#[test]
fn the_cursor_stays_with_its_word() {
    let text = "select a,   bcd from t";
    for (before, after) in [("bcd", "bcd"), ("cd from", "cd\nfrom"), ("t", "t")] {
        let cursor = text.rfind(before).expect("part of the text");
        let result = format(Dialect::PostgreSql, text, None, cursor, &options()).expect("formats");
        let formatted = apply(text, &result.edits);
        assert!(formatted[result.cursor..].starts_with(after), "{before}");
    }
    let end = format(Dialect::PostgreSql, text, None, text.len(), &options()).expect("formats");
    assert_eq!(end.cursor, apply(text, &end.edits).len());
}

#[test]
fn keeps_the_body_of_a_dollar_quoted_function() {
    let body = "$f$\nbegin\n  if x then return 'a;b'; end if;\nend\n$f$";
    let text = format!("create function f() returns int as {body} language plpgsql");
    assert!(run(&text).contains(body));
}

#[test]
fn leaves_what_it_cannot_format_with_a_diagnostic() {
    let refused = |text: &str, selection| -> Result<Formatted, String> {
        format(Dialect::PostgreSql, text, selection, 0, &options()).map_err(|d| d.message)
    };
    for text in ["select 'abc", "select /* abc", "DELIMITER $$\nselect 1$$"] {
        assert!(refused(text, None).is_err(), "{text}");
    }
    // Half a word, half a literal, half a comment, half of a surrogate pair.
    let text = "select name, 'a b' -- c d\n, '😀' from t";
    for edge in ["ame,", " b'", " d\n"] {
        let start = text.find(edge).expect("part of the text");
        assert!(refused(text, Some(start..utf16(text))).is_err(), "{edge:?}");
    }
    let inside_pair = utf16(&text[..text.find('😀').expect("emoji")]) + 1;
    assert!(refused(text, Some(0..inside_pair)).is_err());
    // A broken tail does not stop the statement before it.
    let text = "select 1;\nselect 'abc";
    assert!(refused(text, Some(0..9)).is_ok());
}

#[test]
fn an_empty_line_ends_a_statement_if_asked() {
    let options = Options {
        delimiter_on_blank_lines: true,
        ..options()
    };
    let text = "select 1\n\nselect 2";
    let result = format(Dialect::PostgreSql, text, None, 0, &options).expect("formats");
    assert_eq!(
        apply(text, &result.edits),
        "select\n    1;\n\nselect\n    2"
    );
}
