//! Checking and indenting JSON and XML. Only the white space between tokens changes, so numbers,
//! keys and their order stay as they were. Nothing is loaded from a network or a file.

use quick_xml::Reader;
use quick_xml::events::Event;

/// Deeper documents are checked but not indented: the indents alone would be larger than the text.
pub const MAX_DEPTH: usize = 256;

const INDENT: &str = "  ";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Problem {
    pub message: String,
    /// From 1; 0 when the problem has no place.
    pub line: usize,
    pub column: usize,
}

impl Problem {
    fn new(message: impl Into<String>) -> Problem {
        Problem {
            message: message.into(),
            line: 0,
            column: 0,
        }
    }

    fn at(message: impl Into<String>, text: &str, offset: usize) -> Problem {
        let before = &text.as_bytes()[..offset.min(text.len())];
        let line_start = before
            .iter()
            .rposition(|&b| b == b'\n')
            .map_or(0, |i| i + 1);
        Problem {
            message: message.into(),
            line: before.iter().filter(|&&b| b == b'\n').count() + 1,
            column: before.len() - line_start + 1,
        }
    }

    pub(super) fn not_text() -> Problem {
        Problem::new("The value is not UTF-8 text")
    }

    fn too_deep() -> Problem {
        Problem::new("The document is nested too deeply to be indented")
    }
}

pub fn check_json(text: &str) -> Result<(), Problem> {
    // skipping a value does not recurse, so no depth is refused here
    serde_json::from_str::<serde::de::IgnoredAny>(text)
        .map(drop)
        .map_err(|error| Problem {
            message: error.to_string(),
            line: error.line(),
            column: error.column(),
        })
}

fn line(out: &mut String, depth: usize) {
    out.push('\n');
    out.extend(std::iter::repeat_n(INDENT, depth));
}

pub fn format_json(text: &str) -> Result<String, Problem> {
    check_json(text)?;
    let mut out = String::with_capacity(text.len() * 2);
    let mut depth = 0;
    let mut chars = text.chars().filter_outside_strings();
    let mut open = false;
    for (c, in_string) in &mut chars {
        if !in_string && c.is_ascii_whitespace() {
            continue;
        }
        if open && !(matches!(c, '}' | ']') && !in_string) {
            line(&mut out, depth);
        }
        let was_open = std::mem::take(&mut open);
        match c {
            _ if in_string => out.push(c),
            '{' | '[' => {
                depth += 1;
                if depth > MAX_DEPTH {
                    return Err(Problem::too_deep());
                }
                out.push(c);
                open = true;
            }
            '}' | ']' => {
                depth = depth.saturating_sub(1);
                if !was_open {
                    line(&mut out, depth);
                }
                out.push(c);
            }
            ',' => {
                out.push(c);
                line(&mut out, depth);
            }
            ':' => out.push_str(": "),
            _ => out.push(c),
        }
    }
    Ok(out)
}

/// Each character of a JSON text with whether it belongs to a string, quotes included.
trait Strings: Iterator<Item = char> + Sized {
    fn filter_outside_strings(self) -> impl Iterator<Item = (char, bool)> {
        let mut inside = false;
        let mut escaped = false;
        self.map(move |c| {
            let was = inside;
            if inside {
                if escaped {
                    escaped = false;
                } else if c == '\\' {
                    escaped = true;
                } else if c == '"' {
                    inside = false;
                }
            } else if c == '"' {
                inside = true;
            }
            (c, was || inside)
        })
    }
}

impl<I: Iterator<Item = char>> Strings for I {}

/// One part of an XML document with its place in the text.
enum Part<'a> {
    Open(&'a str),
    Close(&'a str),
    Text(&'a str),
    /// An empty element, a comment, a declaration and so on.
    Whole(&'a str),
}

/// Reads the whole document and reports the first thing wrong with it.
fn parts(text: &str) -> Result<Vec<Part<'_>>, Problem> {
    let mut reader = Reader::from_str(text);
    let mut parts: Vec<Part> = Vec::new();
    let (mut depth, mut roots) = (0usize, 0usize);
    loop {
        let start = reader.buffer_position() as usize;
        let event = reader.read_event().map_err(|error| {
            Problem::at(error.to_string(), text, reader.error_position() as usize)
        })?;
        let raw = &text[start..(reader.buffer_position() as usize).min(text.len())];
        let outside =
            |what: &str| Problem::at(format!("{what} outside the root element"), text, start);
        match &event {
            Event::Start(element) | Event::Empty(element) => {
                for attribute in element.attributes() {
                    attribute.map_err(|error| Problem::at(error.to_string(), text, start))?;
                }
                if depth == 0 {
                    roots += 1;
                    if roots > 1 {
                        return Err(Problem::at("A second root element", text, start));
                    }
                }
                if matches!(event, Event::Start(_)) {
                    depth += 1;
                    parts.push(Part::Open(raw));
                } else {
                    parts.push(Part::Whole(raw));
                }
            }
            Event::End(_) => {
                depth = depth.saturating_sub(1);
                parts.push(Part::Close(raw));
            }
            Event::Text(_) | Event::CData(_) | Event::GeneralRef(_) => {
                if raw.trim().is_empty() {
                    // kept: it is content when it is all an element has
                } else if depth == 0 {
                    return Err(outside("Text"));
                }
                // text and the references in it are one run
                match parts.last_mut() {
                    Some(Part::Text(run)) => {
                        let from = run.as_ptr() as usize - text.as_ptr() as usize;
                        *run = &text[from..start + raw.len()];
                    }
                    _ => parts.push(Part::Text(raw)),
                }
            }
            Event::Eof => break,
            _ => parts.push(Part::Whole(raw)),
        }
    }
    if depth > 0 {
        return Err(Problem::at("An element is not closed", text, text.len()));
    }
    if roots == 0 {
        return Err(Problem::new("No root element"));
    }
    Ok(parts)
}

pub fn check_xml(text: &str) -> Result<(), Problem> {
    parts(text).map(drop)
}

/// Indents elements. A document with text next to elements is refused: there white space is
/// content.
pub fn format_xml(text: &str) -> Result<String, Problem> {
    let parts = parts(text)?;
    let mut out = String::with_capacity(text.len() * 2);
    let mut depth = 0;
    let mut i = 0;
    while i < parts.len() {
        let put = |out: &mut String, raw: &str, depth| {
            if !out.is_empty() {
                line(out, depth);
            }
            out.push_str(raw);
        };
        match parts[i] {
            // `<a>text</a>` and `<a></a>` stay as they are
            Part::Open(open) => match (parts.get(i + 1), parts.get(i + 2)) {
                (Some(Part::Close(close)), _) => {
                    put(&mut out, open, depth);
                    out.push_str(close);
                    i += 1;
                }
                (Some(Part::Text(inner)), Some(Part::Close(close))) => {
                    put(&mut out, open, depth);
                    out.push_str(inner);
                    out.push_str(close);
                    i += 2;
                }
                _ => {
                    put(&mut out, open, depth);
                    depth += 1;
                    if depth > MAX_DEPTH {
                        return Err(Problem::too_deep());
                    }
                }
            },
            Part::Close(close) => {
                depth = depth.saturating_sub(1);
                put(&mut out, close, depth);
            }
            Part::Text(inner) => {
                if !inner.trim().is_empty() {
                    return Err(Problem::new(
                        "Text next to elements: indenting would change it",
                    ));
                }
            }
            Part::Whole(raw) => put(&mut out, raw, depth),
        }
        i += 1;
    }
    Ok(out)
}

/// A line of an indented document with the lines under it, for the tree.
#[derive(Debug, PartialEq, Eq)]
pub struct Node {
    pub label: String,
    pub children: Vec<Node>,
}

/// The tree of an indented document; closing brackets and tags are left out. At most `limit` nodes.
pub fn tree(formatted: &str, limit: usize) -> Vec<Node> {
    fn level(
        lines: &mut std::iter::Peekable<std::vec::IntoIter<(usize, &str)>>,
        depth: usize,
    ) -> Vec<Node> {
        let mut nodes = Vec::new();
        while let Some(&(at, label)) = lines.peek() {
            if at < depth {
                break;
            }
            lines.next();
            nodes.push(Node {
                label: label.to_owned(),
                children: level(lines, at + 1),
            });
        }
        nodes
    }
    let lines: Vec<(usize, &str)> = formatted
        .lines()
        .map(|line| {
            let label = line.trim_start();
            (
                (line.len() - label.len()) / INDENT.len(),
                label.trim_end_matches(','),
            )
        })
        .filter(|(_, label)| {
            !(label.is_empty() || label.starts_with('}') || label.starts_with(']'))
                && !label.starts_with("</")
        })
        .take(limit)
        .collect();
    // a text of several lines in XML may jump back and forth; every line still becomes a node
    level(&mut lines.into_iter().peekable(), 0)
}
