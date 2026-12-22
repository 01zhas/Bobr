//! Passwords written into SQL text.
//!
//! [`crate::redact`] is for connection strings and would also hide `host = 'a'` in a query, so SQL
//! has its own, narrower rules. A password that is only a value, as in
//! `INSERT INTO users VALUES ('bob', 'secret')`, cannot be told from other text.

use std::sync::LazyLock;

use regex::Regex;

static RULES: LazyLock<[(Regex, &str); 3]> = LazyLock::new(|| {
    // A quoted literal, with `''` or `\'` inside, or a dollar quote. An unfinished one runs to
    // the end of the text.
    let literal = r#"(?:[EeNn]?'(?:[^'\\]|''|\\.)*(?:'|$)|"[^"]*(?:"|$)|\$\$(?s:.)*?(?:\$\$|$))"#;
    let key = r"(?:password(?:\s+for\s+\S+)?|passwd|pwd|secret|token|api_?key)";
    [
        // Oracle and MySQL take the password without quotes too.
        (
            format!(r"(?i)\b(identified\s+(?:with\s+\S+\s+)?(?:by|as)\s+(?:password\s+)?)(?:{literal}|[^\s;]+)"),
            "${1}'***'",
        ),
        (
            format!(r"(?i)\b({key}\s*(?::=|=>|=|\()?\s*){literal}"),
            "${1}'***'",
        ),
        // Inside a connection string of dblink and the like.
        (
            r#"(?i)\b((?:password|pwd)=)[^\s'";)*]+"#.to_owned(),
            "${1}***",
        ),
    ]
    .map(|(pattern, to)| (Regex::new(&pattern).expect("valid pattern"), to))
});

/// The text without passwords, and whether something was replaced.
pub(super) fn mask(sql: &str) -> (String, bool) {
    let mut text = sql.to_owned();
    for (pattern, to) in RULES.iter() {
        text = pattern.replace_all(&text, *to).into_owned();
    }
    let masked = text != sql;
    (text, masked)
}
