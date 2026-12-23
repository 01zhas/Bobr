//! Compares the port with what the Java classes did on the same scripts.
//!
//! `tests/fixtures/java.tsv` is committed; `BOBR_SQL_CASES` names a longer recording.

use bobr_sql::{Dialect, Element, Kind, Options, Script, Splitter};

fn unescape(value: &str) -> String {
    let mut units = Vec::new();
    let mut rest = value;
    while let Some(at) = rest.find("\\u") {
        units.extend(rest[..at].encode_utf16());
        units.push(u16::from_str_radix(&rest[at + 2..at + 6], 16).unwrap());
        rest = &rest[at + 6..];
    }
    units.extend(rest.encode_utf16());
    String::from_utf16(&units).unwrap()
}

/// The same escapes as `SQLScriptCorpusRecorder.escape`.
fn escape(value: &str) -> String {
    value
        .encode_utf16()
        .map(|c| {
            if c <= 32 || c >= 127 || c == u16::from(b'\\') || c == u16::from(b'|') {
                format!("\\u{c:04x}")
            } else {
                char::from(c as u8).to_string()
            }
        })
        .collect()
}

fn render(element: &Element) -> String {
    let range = format!("{},{}", element.offset, element.length);
    match &element.kind {
        Kind::Query {
            ends_with_delimiter,
            parameters,
        } => {
            let delimiter = if *ends_with_delimiter { 'd' } else { '-' };
            let mut result = format!("Q {range} {delimiter} {}", escape(&element.text));
            for p in parameters {
                result += &format!(
                    " P{},{},{},{}",
                    p.offset,
                    p.length,
                    p.ordinal,
                    escape(&p.name)
                );
            }
            result
        }
        Kind::Control { command, parameter } => {
            let mut result = format!("C {range} {} {}", escape(command), escape(&element.text));
            if let Some(parameter) = parameter {
                result += &format!(" {}", escape(parameter));
            }
            result
        }
        Kind::BatchDelimiter => format!("B {range} {}", escape(&element.text)),
    }
}

fn run(dialect: &str, options: &str, mode: &str, script: &str) -> String {
    let mut settings = Options {
        blank_lines: options != "no-blank-lines",
        anonymous_parameters: options == "anonymous",
        smart: options == "smart",
        ..Options::default()
    };
    match mode {
        "script" => {}
        "keep" => settings.keep_delimiters = true,
        "batch" => settings.batch_elements = true,
        _ => settings.script_mode = false,
    }
    let splitter = Splitter::new(Dialect::from_id(dialect).unwrap(), settings);
    if let Some(cursor) = mode.strip_prefix("at:") {
        splitter
            .statement_at(&Script::new(script), cursor.parse().unwrap())
            .map(|mut element| {
                // Java builds the smart element anew and leaves its parameters to the caller;
                // here they are filled, so they are not compared.
                if options == "smart"
                    && let Kind::Query { parameters, .. } = &mut element.kind
                {
                    parameters.clear();
                }
                element
            })
            .map(|element| render(&element))
            .unwrap_or_default()
    } else {
        splitter
            .split(script)
            .iter()
            .map(render)
            .collect::<Vec<_>>()
            .join("|")
    }
}

#[test]
fn boundaries_match_java() {
    let path = std::env::var("BOBR_SQL_CASES")
        .unwrap_or_else(|_| concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/java.tsv").into());
    let cases = std::fs::read_to_string(path).unwrap();
    let mut compared = 0;
    let mut java_failed = 0;
    let mut differences = Vec::new();
    for line in cases.lines() {
        let fields: Vec<&str> = line.split('\t').collect();
        let [dialect, options, mode, script, expected] = fields[..] else {
            panic!("bad case: {line}");
        };
        // The Java parser itself threw here, so there is no behavior to repeat.
        if expected.starts_with('!') {
            java_failed += 1;
            continue;
        }
        compared += 1;
        let actual = std::panic::catch_unwind(|| run(dialect, options, mode, &unescape(script)))
            .unwrap_or_else(|_| "panic".into());
        if actual != expected {
            differences.push((dialect, options, mode, script, expected, actual));
        }
    }
    differences.sort_by_key(|d| d.3.len());
    for (dialect, options, mode, script, expected, actual) in differences.iter().take(8) {
        eprintln!(
            "{dialect} {options} {mode}\n  script {script}\n  java   {expected}\n  rust   {actual}"
        );
    }
    eprintln!("compared {compared}, Java failed on {java_failed}");
    assert!(differences.is_empty(), "{} differences", differences.len());
}
