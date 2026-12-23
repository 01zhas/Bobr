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

//! What the editor commands of DBeaver do to the text (`ui.editors.base/.../text/handlers`).
//! All offsets are bytes. A [`Change`] is one step of undo.

use std::ops::Range;

/// Replaces `range` with `text`; `select` is the selection afterwards.
#[derive(Debug, PartialEq, Eq)]
pub struct Change {
    pub range: Range<usize>,
    pub text: String,
    pub select: Range<usize>,
}

fn line_start(text: &str, at: usize) -> usize {
    text[..at].rfind('\n').map_or(0, |i| i + 1)
}

fn line_end(text: &str, at: usize) -> usize {
    text[at..].find('\n').map_or(text.len(), |i| at + i)
}

/// The full lines which the selection touches. A selection which ends at the start of a line does
/// not touch that line.
fn lines(text: &str, selection: &Range<usize>) -> Range<usize> {
    let last = match selection.end > selection.start && text[..selection.end].ends_with('\n') {
        true => selection.end - 1,
        false => selection.end,
    };
    line_start(text, selection.start)..line_end(text, last)
}

/// `--` before every line of the selection, or removed from them when the first line has it.
pub fn toggle_line_comment(text: &str, selection: Range<usize>) -> Change {
    let range = lines(text, &selection);
    let block = &text[range.clone()];
    let comment = !block.trim_start_matches([' ', '\t']).starts_with("--");
    let changed: Vec<String> = block
        .split('\n')
        .map(|line| {
            if comment {
                return format!("--{line}");
            }
            let code = line.trim_start();
            match code.strip_prefix("--") {
                Some(rest) => format!("{}{rest}", &line[..line.len() - code.len()]),
                None => line.to_owned(),
            }
        })
        .collect();
    let changed = changed.join("\n");
    let select = if selection.is_empty() {
        let at = match comment {
            true => selection.start + 2,
            false => selection
                .start
                .saturating_sub(block.len() - changed.len())
                .max(range.start),
        };
        at..at
    } else {
        range.start..range.start + changed.len()
    };
    Change {
        range,
        text: changed,
        select,
    }
}

/// `/* */` around the selection, or removed when it has them.
pub fn toggle_block_comment(text: &str, selection: Range<usize>) -> Change {
    let chosen = &text[selection.clone()];
    let trimmed = chosen.trim();
    let changed = match trimmed
        .strip_prefix("/*")
        .and_then(|rest| rest.strip_suffix("*/"))
    {
        Some(inner) => inner.trim_matches(['\r', '\n']).to_owned(),
        None => {
            // on lines of their own when whole lines are selected
            let starts = |at: usize| at == line_start(text, at);
            match chosen.contains('\n') && starts(selection.start) && starts(selection.end) {
                true => format!("/*\n{chosen}*/\n"),
                false => format!("/*{chosen}*/"),
            }
        }
    };
    let select = selection.start..selection.start + changed.len();
    Change {
        range: selection,
        text: changed,
        select,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trim {
    Both,
    Leading,
    Trailing,
}

impl Trim {
    fn of(self, text: &str) -> &str {
        match self {
            Trim::Both => text.trim(),
            Trim::Leading => text.trim_start(),
            Trim::Trailing => text.trim_end(),
        }
    }
}

/// Each line of a selection of more lines, the selected part of one line, or without a selection
/// what is before the cursor in its line.
pub fn trim(text: &str, selection: Range<usize>, how: Trim) -> Change {
    let range = if selection.is_empty() {
        line_start(text, selection.start)..selection.start
    } else if text[selection.clone()].contains('\n') {
        lines(text, &selection)
    } else {
        selection.clone()
    };
    let changed: Vec<&str> = text[range.clone()].split('\n').map(|l| how.of(l)).collect();
    let changed = changed.join("\n");
    let end = range.start + changed.len();
    let select = match selection.is_empty() {
        true => end..end,
        false => range.start..end,
    };
    Change {
        range,
        text: changed,
        select,
    }
}

/// `None` without a selection.
pub fn change_case(text: &str, selection: Range<usize>, upper: bool) -> Option<Change> {
    if selection.is_empty() {
        return None;
    }
    let chosen = &text[selection.clone()];
    let changed = match upper {
        true => chosen.to_uppercase(),
        false => chosen.to_lowercase(),
    };
    let select = selection.start..selection.start + changed.len();
    Some(Change {
        range: selection,
        text: changed,
        select,
    })
}

/// Offsets of the brackets outside literals, quoted names and comments.
fn brackets(text: &str) -> Vec<(usize, u8)> {
    let bytes = text.as_bytes();
    let mut found = Vec::new();
    let mut i = 0;
    let past = |from: usize, end: &str| text[from..].find(end).map_or(text.len(), |j| from + j);
    while i < bytes.len() {
        match bytes[i] {
            quote @ (b'\'' | b'"') => i = past(i + 1, if quote == b'"' { "\"" } else { "'" }),
            b'-' if bytes.get(i + 1) == Some(&b'-') => i = past(i + 2, "\n"),
            b'/' if bytes.get(i + 1) == Some(&b'*') => i = past(i + 2, "*/") + 1,
            b @ (b'(' | b')' | b'[' | b']' | b'{' | b'}') => found.push((i, b)),
            _ => {}
        }
        i += 1;
    }
    found
}

/// The bracket before the cursor, or else after it, and its pair.
pub fn matching_bracket(text: &str, cursor: usize) -> Option<(usize, usize)> {
    let brackets = brackets(text);
    let at = |offset: usize| brackets.iter().position(|(i, _)| *i == offset);
    let found = cursor.checked_sub(1).and_then(at).or_else(|| at(cursor))?;
    let (offset, bracket) = brackets[found];
    let (other, forward) = match bracket {
        b'(' => (b')', true),
        b'[' => (b']', true),
        b'{' => (b'}', true),
        b')' => (b'(', false),
        b']' => (b'[', false),
        _ => (b'{', false),
    };
    let rest: Box<dyn Iterator<Item = &(usize, u8)>> = match forward {
        true => Box::new(brackets[found + 1..].iter()),
        false => Box::new(brackets[..found].iter().rev()),
    };
    let mut depth = 0usize;
    for &(i, b) in rest {
        if b == bracket {
            depth += 1;
        } else if b == other {
            if depth == 0 {
                return Some((offset, i));
            }
            depth -= 1;
        }
    }
    None
}

/// The options of "Morph to delimited list".
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Morph {
    /// Every character of it ends a value.
    pub source: String,
    pub target: String,
    pub quote: String,
    /// A new line when the next value would pass this column; 0 for one line.
    pub wrap: usize,
    pub leading: String,
    pub trailing: String,
}

impl Default for Morph {
    fn default() -> Self {
        Self {
            source: "\t\n,".into(),
            target: ",".into(),
            quote: "\"".into(),
            wrap: 80,
            leading: String::new(),
            trailing: String::new(),
        }
    }
}

/// The values of the text joined anew, as `MorphDelimitedListHandler` does: the white space
/// before a value stays in front of its quote, that after it goes.
pub fn morph(text: &str, options: &Morph) -> String {
    let mut delimiters = options.source.clone();
    if delimiters.contains('\n') && !delimiters.contains('\r') {
        delimiters.push('\r');
    }
    let tokens: Vec<&str> = text
        .split(|c| delimiters.contains(c))
        .filter(|token| !token.is_empty())
        .collect();
    let units = |s: &str| s.encode_utf16().count();
    let quotes = units(&options.quote) * 2;
    let mut result = options.leading.clone();
    let mut line = 0;
    for (i, token) in tokens.iter().enumerate() {
        let value = token.trim();
        result.push_str(&token[..token.len() - token.trim_start().len()]);
        result.push_str(&options.quote);
        result.push_str(value);
        result.push_str(&options.quote);
        line += quotes + units(value);
        if let Some(next) = tokens.get(i + 1) {
            result.push_str(&options.target);
            line += units(&options.target);
            if options.wrap > 0 && line + units(next) + quotes > options.wrap {
                result.push('\n');
                line = 0;
            }
        }
    }
    result.push_str(&options.trailing);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn applied(text: &str, change: &Change) -> (String, String) {
        let mut result = text.to_owned();
        result.replace_range(change.range.clone(), &change.text);
        let selected = result[change.select.clone()].to_owned();
        (result, selected)
    }

    #[test]
    fn line_comment_goes_and_comes() {
        let text = "a\n  b\nc";
        let (commented, selected) = applied(text, &toggle_line_comment(text, 0..6));
        assert_eq!(commented, "--a\n--  b\nc");
        let back = toggle_line_comment(&commented, 0..selected.len());
        assert_eq!(applied(&commented, &back).0, text);
        let cursor = toggle_line_comment("x  -- y", 3..3);
        assert_eq!(cursor.text, "--x  -- y");
        assert_eq!(cursor.select, 5..5);
    }

    #[test]
    fn block_comment_goes_and_comes() {
        let text = "select 1, 2";
        let (commented, _) = applied(text, &toggle_block_comment(text, 7..8));
        assert_eq!(commented, "select /*1*/, 2");
        let back = toggle_block_comment(&commented, 7..12);
        assert_eq!(applied(&commented, &back).0, text);
        let whole = toggle_block_comment("a\nb\n", 0..4);
        assert_eq!(whole.text, "/*\na\nb\n*/\n");
    }

    #[test]
    fn trimming_and_case() {
        let text = " a \n b \n";
        assert_eq!(trim(text, 1..6, Trim::Both).text, "a\nb");
        assert_eq!(trim(text, 1..6, Trim::Trailing).text, " a\n b");
        assert_eq!(trim("  ab  ", 4..4, Trim::Leading).text, "ab");
        assert_eq!(change_case("ab", 0..1, true).unwrap().text, "A");
        assert!(change_case("ab", 1..1, true).is_none());
    }

    #[test]
    fn brackets_skip_literals_and_comments() {
        let text = "f(a, ')', (b) /* ) */)";
        assert_eq!(matching_bracket(text, 2), Some((1, 21)));
        assert_eq!(matching_bracket(text, text.len()), Some((21, 1)));
        assert_eq!(matching_bracket(text, 4), None);
        assert_eq!(matching_bracket("(", 1), None);
    }

    #[test]
    fn delimited_list() {
        let options = Morph::default();
        assert_eq!(morph("a\nb,c \n", &options), "\"a\",\"b\",\"c\"");
        let options = Morph {
            quote: "'".into(),
            wrap: 8,
            leading: "(".into(),
            trailing: ")".into(),
            ..options
        };
        assert_eq!(morph("ab\ncd\nef", &options), "('ab',\n'cd',\n'ef')");
    }
}
