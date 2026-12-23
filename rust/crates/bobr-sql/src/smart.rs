//! The "smart" delimiter mode, `SQLScriptParser.ScriptElementContinuationDetector`: a part which
//! has no delimiter of its own and does not start like a statement belongs to the one before it.

use crate::scanner::{Rules, Scanner, Token};
use crate::splitter::{Mode, query_at};
use crate::{Element, Kind};

fn ends_with_delimiter(element: &Element) -> bool {
    matches!(
        element.kind,
        Kind::Query {
            ends_with_delimiter: true,
            ..
        }
    )
}

fn end(element: &Element) -> usize {
    element.offset + element.length
}

fn is_query(element: &Element) -> bool {
    matches!(element.kind, Kind::Query { .. })
}

/// Whether the first word, after spaces and comments, may start a statement. The words are those
/// of the lexer of `model.lsm`: ASCII only, and it drops any other character it does not know.
fn starts_properly(rules: &Rules, element: &Element) -> bool {
    let hash_comments = rules.profile.line_comments.iter().any(|c| c == "#");
    let mut text = element.text.as_str();
    loop {
        text = text.trim_start_matches(|c: char| c.is_whitespace() || !c.is_ascii());
        let line_comment = text
            .strip_prefix("--")
            .or_else(|| text.strip_prefix('#').filter(|_| hash_comments));
        if let Some(comment) = line_comment {
            text = comment.find(['\r', '\n']).map_or("", |at| &comment[at..]);
        } else if let Some(comment) = text.strip_prefix("/*")
            && let Some(at) = comment.find("*/")
        {
            text = &comment[at + 2..];
        } else {
            break;
        }
    }
    let length = text
        .find(|c: char| !c.is_ascii_alphanumeric() && c != '_' && c != '#')
        .unwrap_or(text.len());
    let word = text[..length].to_ascii_uppercase();
    rules.profile.starts.contains(&word)
}

pub(crate) fn is_continuation(rules: &Rules, previous: &Element, next: &Element) -> bool {
    !ends_with_delimiter(previous) && is_query(next) && !starts_properly(rules, next)
}

/// `prepareExtendedSQLScriptElement`: the text from the start of `head` to the end of `tail`.
pub(crate) fn join(text: &[u16], head: &Element, tail: &Element) -> Element {
    let last = if end(head) > end(tail) { head } else { tail };
    let mut extraction_end = last.offset + last.text.encode_utf16().count();
    // The text of a part can be longer than its source (a line feed is added after a lone `\r`),
    // so the end can fall inside a character. Java cuts it in half; here it is kept whole.
    if text
        .get(extraction_end)
        .is_some_and(|unit| (0xdc00..0xe000).contains(unit))
    {
        extraction_end += 1;
    }
    let Some(units) = text.get(head.offset..extraction_end) else {
        return head.clone();
    };
    let mut joined = Element::new(
        Kind::Query {
            ends_with_delimiter: ends_with_delimiter(tail),
            parameters: Vec::new(),
        },
        units,
        head.offset,
        end(last) - head.offset,
    );
    joined.complete = head.complete && tail.complete;
    joined
}

struct Cursor<'a> {
    rules: &'a Rules,
    text: &'a [u16],
    mode: Mode,
    /// The start and end of every comment.
    comments: Vec<(usize, usize)>,
}

impl Cursor<'_> {
    fn comment(&self, at: usize) -> Option<(usize, usize)> {
        let next = self.comments.partition_point(|c| c.0 <= at);
        let found = self.comments[..next].last()?;
        (at < found.1).then_some(*found)
    }

    /// `extractNextQueryImpl`: the part after or before this one.
    fn neighbour(&self, element: &Element, forward: bool) -> Option<Element> {
        let position = if forward {
            let mut position = end(element);
            while position < self.text.len() {
                if let Some((_, after)) = self.comment(position) {
                    position = after;
                    continue;
                }
                let c = self.text[position];
                let skipped = self.rules.chars.whitespace.contains(c.into())
                    || self
                        .rules
                        .statement_delimiters
                        .iter()
                        .any(|delimiter| delimiter.contains(&c));
                if !skipped {
                    break;
                }
                position += 1;
            }
            position
        } else {
            let mut at = element.offset.checked_sub(1)?;
            loop {
                if let Some((start, _)) = self.comment(at) {
                    at = start.checked_sub(1)?;
                } else if self.rules.chars.letter.contains(self.text[at].into()) {
                    break at;
                } else {
                    at = at.checked_sub(1)?;
                }
            }
        };
        if position == 0 || position >= self.text.len() {
            return None;
        }
        query_at(self.rules, self.text, self.mode, position).filter(is_query)
    }

    fn beginning(&self, element: &Element) -> Element {
        let mut last = element.clone();
        let mut previous = self.neighbour(element, false);
        while let Some(found) = &previous {
            // A delimiter before the statement at the cursor ends the search, unless the part
            // found is that statement itself.
            if ends_with_delimiter(found) && end(found) < end(&last) {
                return last;
            }
            if starts_properly(self.rules, found) || found.offset >= last.offset {
                break;
            }
            last = found.clone();
            previous = self.neighbour(&last, false);
        }
        previous.unwrap_or(last)
    }

    fn ending(&self, element: Element) -> Element {
        let mut last = element;
        while !ends_with_delimiter(&last) {
            match self.neighbour(&last, true) {
                Some(next) if !starts_properly(self.rules, &next) && next.offset > last.offset => {
                    last = next;
                }
                _ => break,
            }
        }
        last
    }
}

/// `tryExpandElement`: the statement at the cursor with the parts which belong to it.
pub(crate) fn expand(rules: &Rules, text: &[u16], mode: Mode, element: Element) -> Element {
    if !is_query(&element) {
        return element;
    }
    let comments = Scanner::partitions(rules, text)
        .iter()
        .filter(|partition| partition.2 == Token::Comment)
        .map(|partition| (partition.0, partition.1))
        .collect();
    let cursor = Cursor {
        rules,
        text,
        mode,
        comments,
    };
    let head = if starts_properly(rules, &element) {
        element
    } else {
        let beginning = cursor.beginning(&element);
        if beginning.offset == element.offset && beginning.length == element.length {
            element
        } else {
            join(text, &beginning, &element)
        }
    };
    let tail = cursor.ending(head.clone());
    join(text, &head, &tail)
}
