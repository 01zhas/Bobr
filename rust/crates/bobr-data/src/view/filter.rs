//! The quick filter, as `SearchQuickFilterInfo` builds it for `java.util.regex`.

use std::sync::LazyLock;

use bobr_core::Error;
use bobr_core::quick_filter::{case_variants, fold_char, range_case_variants};
use regex::Regex;

use crate::{Value, invalid};

/// What the user searches in the loaded rows.
#[derive(Debug, Clone)]
pub struct Filter {
    kind: Kind,
}

#[derive(Debug, Clone)]
enum Kind {
    /// `start` and `end` demand a word boundary there, `fold` compares the folded forms.
    Text {
        fold: bool,
        needle: String,
        start: bool,
        end: bool,
    },
    Regex(Regex),
}

const LINE_END: &str = r"[\n\r\x{85}\x{2028}\x{2029}]";

impl Filter {
    /// An expression which would not find the same as in Java is an error: only literals,
    /// `. ^ $ | ( ) (?: ) [ ]`, greedy and lazy quantifiers and `\d \w \s` are taken. Whole words
    /// cannot be combined with an expression.
    pub fn new(
        text: &str,
        case_sensitive: bool,
        use_regex: bool,
        whole_word: bool,
    ) -> Result<Self, Error> {
        // Java compares a single `ß` exactly also when case is ignored
        let fold = !case_sensitive && text != "ß";
        let kind = if use_regex {
            if whole_word {
                return Err(invalid("Whole words cannot be searched by an expression"));
            }
            // Java finds `ẞ` for a `ß` inside of a longer literal and not for a lone one
            if fold && text.contains('ß') {
                return Err(unsupported());
            }
            let pattern = translate(text, fold)?;
            Kind::Regex(Regex::new(&pattern).map_err(|_| unsupported())?)
        } else {
            // Java asks isLetterOrDigit of a UTF-16 unit, a surrogate is neither
            let word = |c: Option<char>| {
                whole_word && c.is_some_and(|c| u32::from(c) < 0x10000 && is_letter_or_digit(c))
            };
            Kind::Text {
                fold,
                start: word(text.chars().next()),
                end: word(text.chars().next_back()),
                needle: folded(text, fold),
            }
        };
        Ok(Self { kind })
    }

    pub fn matches(&self, text: &str) -> bool {
        match &self.kind {
            Kind::Regex(regex) => regex.is_match(text),
            Kind::Text {
                fold,
                needle,
                start: false,
                end: false,
            } => {
                if *fold {
                    contains_folded(text, needle)
                } else {
                    text.contains(needle.as_str())
                }
            }
            Kind::Text {
                fold,
                needle,
                start,
                end,
            } => {
                let chars: Vec<char> = text.chars().collect();
                let searched: Vec<char> = folded(text, *fold).chars().collect();
                let needle: Vec<char> = needle.chars().collect();
                // Folding keeps the number of code points, so places agree in both
                (0..=chars.len().saturating_sub(needle.len())).any(|at| {
                    searched[at..].starts_with(&needle)
                        && (!start || boundary(&chars, at))
                        && (!end || boundary(&chars, at + needle.len()))
                })
            }
        }
    }

    /// A row stays when the text of one of its values matches. NULL and empty text never do.
    pub(crate) fn matches_row(&self, row: &[Value]) -> bool {
        row.iter()
            .filter_map(Value::text)
            .any(|text| !text.is_empty() && self.matches(&text))
    }
}

/// `needle` is folded. Folds `text` while searching it, a copy of every cell would cost more.
fn contains_folded(text: &str, needle: &str) -> bool {
    let Some(first) = needle.chars().next() else {
        return true;
    };
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if fold_char(c) == first {
            let mut rest = chars.clone().map(fold_char);
            if needle.chars().skip(1).all(|n| rest.next() == Some(n)) {
                return true;
            }
        }
    }
    false
}

fn folded(text: &str, fold: bool) -> String {
    if fold {
        text.chars().map(fold_char).collect()
    } else {
        text.to_owned()
    }
}

fn is_letter_or_digit(c: char) -> bool {
    static CLASS: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^[\p{L}\p{Nd}]$").expect("the class is valid"));
    CLASS.is_match(c.encode_utf8(&mut [0; 4]))
}

/// `\b` of Java since JDK 19: word characters are ASCII, so no boundary is ever found between a
/// Cyrillic word and a space. A non-spacing mark counts with the letter which carries it.
fn boundary(chars: &[char], at: usize) -> bool {
    static MARK: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^\p{Mn}$").expect("the class is valid"));
    let is_mark = |c: char| MARK.is_match(c.encode_utf8(&mut [0; 4]));
    let word = |index: usize| {
        chars.get(index).is_some_and(|c| {
            c.is_ascii_alphanumeric()
                || *c == '_'
                || is_mark(*c)
                    && chars[..index]
                        .iter()
                        .rev()
                        .find(|c| !is_mark(**c))
                        .is_some_and(|base| is_letter_or_digit(*base))
        })
    };
    at.checked_sub(1).is_some_and(word) != word(at)
}

fn unsupported() -> Error {
    invalid("The expression is not supported")
}

/// Rewrites a Java expression for the `regex` crate, where `\d`, `.` or `$` mean other things.
fn translate(pattern: &str, fold: bool) -> Result<String, Error> {
    let mut chars = pattern.chars().peekable();
    let mut out = String::new();
    // Whether a quantifier may follow
    let mut atom = false;
    while let Some(c) = chars.next() {
        let mut next_atom = true;
        match c {
            '.' => out.push_str(&LINE_END.replace('[', "[^")),
            '^' => {
                out.push('^');
                next_atom = false;
            }
            // The end of the text or before its last line terminator
            '$' => {
                out.push_str(&format!(r"(?:(?:\r\n|{LINE_END})?\z)"));
                next_atom = false;
            }
            '|' | ')' => {
                out.push(c);
                next_atom = c == ')';
            }
            '(' => {
                if chars.next_if_eq(&'?').is_some() && chars.next_if_eq(&':').is_none() {
                    return Err(unsupported());
                }
                out.push_str("(?:");
                next_atom = false;
            }
            '*' | '+' | '?' | '{' => {
                if !atom {
                    return Err(unsupported());
                }
                out.push(c);
                if c == '{' {
                    let mut bounds = String::new();
                    while let Some(c) = chars.next_if(|c| c.is_ascii_digit() || *c == ',') {
                        bounds.push(c);
                    }
                    if !bounds.starts_with(|c: char| c.is_ascii_digit())
                        || chars.next_if_eq(&'}').is_none()
                    {
                        return Err(unsupported());
                    }
                    out.push_str(&bounds);
                    out.push('}');
                }
                if chars.next_if_eq(&'?').is_some() {
                    out.push('?');
                }
                // A possessive quantifier or two in a row
                if matches!(chars.peek(), Some('*' | '+' | '?' | '{')) {
                    return Err(unsupported());
                }
                next_atom = false;
            }
            '[' => class(&mut chars, fold, &mut out)?,
            '\\' => match chars.next().ok_or_else(unsupported)? {
                'D' => out.push_str("[^0-9]"),
                'W' => out.push_str("[^0-9A-Za-z_]"),
                'S' => out.push_str(r"[^ \t\n\x0B\x0C\r]"),
                escaped => match shorthand(escaped) {
                    Some(set) => out.push_str(&format!("[{set}]")),
                    None => push(literal(escaped)?, fold, &mut out),
                },
            },
            _ => push(c, fold, &mut out),
        }
        atom = next_atom;
    }
    Ok(out)
}

/// The members of `\d`, `\w` and `\s` in Java.
fn shorthand(c: char) -> Option<&'static str> {
    match c {
        'd' => Some("0-9"),
        'w' => Some("0-9A-Za-z_"),
        's' => Some(r" \t\n\x0B\x0C\r"),
        _ => None,
    }
}

/// The character of an escape.
fn literal(escaped: char) -> Result<char, Error> {
    match escaped {
        't' => Ok('\t'),
        'n' => Ok('\n'),
        'r' => Ok('\r'),
        c if c.is_ascii_punctuation() => Ok(c),
        _ => Err(unsupported()),
    }
}

/// A character which stands for itself.
fn push(c: char, fold: bool, out: &mut String) {
    let variants = if fold { case_variants(c) } else { Vec::new() };
    if variants.is_empty() {
        escape(c, out);
    } else {
        out.push('[');
        escape(c, out);
        variants.into_iter().for_each(|v| escape(v, out));
        out.push(']');
    }
}

fn escape(c: char, out: &mut String) {
    out.push_str(&regex::escape(c.encode_utf8(&mut [0; 4])));
}

/// Greek letters with a mark below, whose one character upper case Rust does not tell.
const UNKNOWN_UPPER: std::ops::RangeInclusive<char> = '\u{1F80}'..='\u{1FFF}';

/// A member of a class: a character or a range, with their other cases when `fold` is set. Java
/// does not fold the members of `\d`, `\w` and `\s`.
fn member(from: char, to: char, fold: bool, out: &mut String) -> Result<(), Error> {
    if from > to {
        return Err(unsupported());
    }
    escape(from, out);
    if from != to {
        out.push('-');
        escape(to, out);
    }
    if fold {
        let variants = if from == to {
            case_variants(from)
        } else if from <= *UNKNOWN_UPPER.end() && to >= *UNKNOWN_UPPER.start() {
            return Err(unsupported());
        } else {
            range_case_variants(from..=to)
        };
        variants.into_iter().for_each(|v| escape(v, out));
    }
    Ok(())
}

fn class(
    chars: &mut std::iter::Peekable<std::str::Chars<'_>>,
    fold: bool,
    out: &mut String,
) -> Result<(), Error> {
    out.push('[');
    if chars.next_if_eq(&'^').is_some() {
        out.push('^');
    }
    let mut empty = true;
    loop {
        let from = match chars.next().ok_or_else(unsupported)? {
            ']' if !empty => break,
            ']' | '[' => return Err(unsupported()),
            '&' if chars.peek() == Some(&'&') => return Err(unsupported()),
            '\\' => {
                let escaped = chars.next().ok_or_else(unsupported)?;
                if let Some(set) = shorthand(escaped) {
                    out.push_str(set);
                    empty = false;
                    continue;
                }
                literal(escaped)?
            }
            c => c,
        };
        empty = false;
        let mut to = from;
        if chars.next_if_eq(&'-').is_some() {
            to = match chars.next().ok_or_else(unsupported)? {
                // The hyphen at the end stands for itself
                ']' => {
                    member(from, from, fold, out)?;
                    out.push_str(r"\-");
                    break;
                }
                '\\' => literal(chars.next().ok_or_else(unsupported)?)?,
                '[' => return Err(unsupported()),
                c => c,
            };
        }
        member(from, to, fold, out)?;
    }
    out.push(']');
    Ok(())
}
