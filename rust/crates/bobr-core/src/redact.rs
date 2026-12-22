use std::sync::LazyLock;

use regex::{Captures, Regex};

const REDACTED: &str = "[REDACTED]";

/// A quoted string, or everything up to a character from `$stop`.
macro_rules! value {
    ($stop:literal) => {
        concat!(
            r#"("(?:\\[^\n\r\x{85}\x{2028}\x{2029}]|[^"\\])*"|'(?:\\[^\n\r\x{85}\x{2028}\x{2029}]|[^'\\])*'|[^ \t\n\x0B\x0C\r"#,
            $stop,
            "]+)"
        )
    };
}

// The same rules, in the same order, as the connection and credential rules of
// `DiagnosticInfoSanitizer.java`. Java's `\s`, `\b` and `(?i)` are ASCII-only, hence `(?-u:)`.
static CONNECTION: LazyLock<Regex> =
    LazyLock::new(|| compile(r#"(?i-u:\b(?:jdbc:|(?:https?|ssh)://))[^ \t\n\x0B\x0C\r,"'<>]+"#));
static URI_WITH_USERINFO: LazyLock<Regex> = LazyLock::new(|| {
    compile(r#"(?i-u:\b[a-z][a-z0-9+.-]*://)[^ \t\n\x0B\x0C\r,"'<>/@]+@[^ \t\n\x0B\x0C\r,"'<>]+"#)
});
static AUTHORIZATION_HEADER: LazyLock<Regex> =
    LazyLock::new(|| compile(r"((?i-u:\b(?:proxy-)?authorization\s*:\s*))[^\r\n]+"));
static SQL_PASSWORD: LazyLock<Regex> =
    LazyLock::new(|| compile(concat!(r"((?i-u:\bidentified\s+by\s+))", value!(",;"))));
static CREDENTIAL: LazyLock<Regex> = LazyLock::new(|| {
    // Java matches the closing quote of the key with a back reference.
    let key = r"(?:password|passwd|pwd|secret|token|api[_-]?key|user(?:name)?|authorization)";
    compile(&format!(
        r#"((?i-u:(?:"{key}"|'{key}'|{key})\s*[=:]\s*)){}"#,
        value!(",;&}")
    ))
});
static HOST: LazyLock<Regex> =
    LazyLock::new(|| compile(r"((?i-u:\bhost(?:name)?\s*[=:]\s*))(?-u:[\w.-]+)"));

fn compile(pattern: &str) -> Regex {
    Regex::new(pattern).expect("the pattern is a constant")
}

/// Removes connection strings, credentials and `host=` values from `text`.
///
/// It does not find a bare host name or a password without its key: do not put those in errors.
pub fn redact(text: &str) -> String {
    let location = |m: &Captures| redact_location(&m[0]);
    let after_key = |m: &Captures| format!("{}{REDACTED}", &m[1]);
    let value = |m: &Captures| {
        let quote = m[2].get(..1).filter(|q| matches!(*q, "\"" | "'"));
        let quote = quote.unwrap_or_default();
        format!("{}{quote}{REDACTED}{quote}", &m[1])
    };

    let text = CONNECTION.replace_all(text, location);
    let text = URI_WITH_USERINFO.replace_all(&text, location);
    let text = AUTHORIZATION_HEADER.replace_all(&text, after_key);
    let text = SQL_PASSWORD.replace_all(&text, value);
    let text = CREDENTIAL.replace_all(&text, value);
    HOST.replace_all(&text, after_key).into_owned()
}

/// Redacts a URL but keeps the closing brackets of the message around it.
fn redact_location(url: &str) -> String {
    let mut end = url.len();
    let mut unmatched = [('(', ')'), ('[', ']'), ('{', '}')].map(|(open, close)| {
        let count = |c| url.matches(c).count();
        (close, count(close).saturating_sub(count(open)))
    });
    while let Some((_, left)) = unmatched
        .iter_mut()
        .find(|(close, left)| *left > 0 && url[..end].ends_with(*close))
    {
        *left -= 1;
        end -= 1;
    }
    format!("{REDACTED}{}", &url[end..])
}
