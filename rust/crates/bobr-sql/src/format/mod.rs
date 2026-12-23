//! SQL formatting of a whole text or of a selection.
//!
//! The layout is that of the Java formatter. Its output is then checked with a second tokenizer:
//! the words, literals and comments of the result must be those of the source, so only blanks and
//! the case of words change. When they differ, or when a second run would change the result again,
//! the text is left alone and a [`Diagnostic`] says why.

mod external;
mod gap;
mod indent;
mod layout;
mod tokens;
mod words;

use std::ops::Range;

use sqlparser::tokenizer::{Token, Whitespace};

use crate::Dialect;
use crate::analysis::{Grammar, tokenize_all};

pub use crate::analysis::Diagnostic;
pub use external::External;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeywordCase {
    Upper,
    Lower,
    Keep,
}

#[derive(Clone, Debug)]
pub struct Options {
    pub keyword_case: KeywordCase,
    pub indent: String,
    /// Break before a list comma instead of after it.
    pub comma_first: bool,
    pub break_before_close_bracket: bool,
    /// The compact formatter: breaks only before clauses, conditions and blocks.
    pub compact: bool,
    /// An empty line ends a statement: a delimiter is put before it.
    pub delimiter_on_blank_lines: bool,
}

impl Options {
    /// The defaults of the Java preferences. The keyword case follows the case the database stores
    /// unquoted names in; a connection that knows better sets it.
    pub fn new(dialect: Dialect) -> Self {
        Options {
            keyword_case: match dialect {
                Dialect::PostgreSql => KeywordCase::Lower,
                Dialect::Basic => KeywordCase::Upper,
                Dialect::MySql | Dialect::SqlServer | Dialect::Sqlite => KeywordCase::Keep,
            },
            indent: "    ".to_owned(),
            comma_first: false,
            break_before_close_bracket: false,
            compact: false,
            delimiter_on_blank_lines: false,
        }
    }
}

/// Replaces `start..end`, in UTF-16 code units of the source.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Edit {
    pub start: usize,
    pub end: usize,
    pub text: String,
}

/// Edits in the order of the text, which do not overlap. Applying them as one change makes one
/// undo step.
#[derive(Debug, PartialEq, Eq)]
pub struct Formatted {
    pub edits: Vec<Edit>,
    /// Where the cursor belongs after the edits.
    pub cursor: usize,
}

/// Returns `text` with the edits of [`format`] applied.
pub fn apply(text: &str, edits: &[Edit]) -> String {
    let units: Vec<u16> = text.encode_utf16().collect();
    let mut result = Vec::with_capacity(units.len());
    let mut copied = 0;
    for edit in edits {
        result.extend_from_slice(&units[copied..edit.start]);
        result.extend(edit.text.encode_utf16());
        copied = edit.end;
    }
    result.extend_from_slice(&units[copied..]);
    String::from_utf16_lossy(&result)
}

/// How often the layout is repeated until it stays.
const MAX_PASSES: usize = 4;

fn refuse(offset: usize, length: usize, message: &str) -> Diagnostic {
    Diagnostic {
        offset,
        length,
        message: message.to_owned(),
    }
}

/// Formats `selection`, or the whole text. Offsets are UTF-16 code units; blanks at the ends of
/// the selection stay as they are.
pub fn format(
    dialect: Dialect,
    text: &str,
    selection: Option<Range<usize>>,
    cursor: usize,
    options: &Options,
) -> Result<Formatted, Diagnostic> {
    // Byte offset of every UTF-16 offset; a position inside a surrogate pair has none.
    let mut bytes = Vec::with_capacity(text.len() + 1);
    for (byte, c) in text.char_indices() {
        bytes.push(Some(byte));
        bytes.resize(bytes.len() + c.len_utf16() - 1, None);
    }
    bytes.push(Some(text.len()));
    let length = bytes.len() - 1;
    let selection = selection.unwrap_or(0..length);
    let slice = |range: &Range<usize>| {
        let start = (*bytes.get(range.start)?)?;
        let end = (*bytes.get(range.end)?)?;
        text.get(start..end)
    };
    let Some(selected) = slice(&selection) else {
        return Err(refuse(0, 0, "The selection is not a range of the text"));
    };
    let grammar = Grammar::from(dialect);
    check_selection(grammar, text, &selection)?;

    let blank = |c: char| c.is_whitespace();
    let core = selected.trim_matches(blank);
    let unchanged = Formatted {
        edits: Vec::new(),
        cursor,
    };
    if core.is_empty() {
        return Ok(unchanged);
    }
    let start = selection.start
        + selected[..selected.len() - selected.trim_start_matches(blank).len()]
            .encode_utf16()
            .count();
    let end = start + core.encode_utf16().count();

    let fail = |message| refuse(start, end - start, message);
    let original = significant(grammar, core).ok_or_else(|| fail("The text is incomplete"))?;
    let mut formatted = core.to_owned();
    let mut pieces = original.clone();
    let mut passes = 0;
    loop {
        let (next, next_pieces) = pass(dialect, options, &formatted, &pieces).map_err(fail)?;
        if next == formatted {
            break;
        }
        passes += 1;
        if passes == MAX_PASSES {
            return Err(fail("Formatting this text does not give a stable result"));
        }
        (formatted, pieces) = (next, next_pieces);
    }

    // The added delimiters are part of the blanks between the words of the source.
    if pieces.len() != original.len() {
        let added = align(
            (core, &original),
            (&formatted, &pieces),
            options.delimiter_on_blank_lines,
        )
        .ok_or_else(|| fail("Formatting would change the meaning of this text"))?;
        pieces = pieces
            .into_iter()
            .zip(added)
            .filter_map(|(piece, old)| old.map(|_| piece))
            .collect();
    }
    let edits = differences((core, &original), (&formatted, &pieces), start);
    let cursor = moved(cursor, &edits);
    Ok(Formatted { edits, cursor })
}

/// Hands `selection`, or the whole text, to the command of the user and takes what it prints in
/// its place. Offsets are UTF-16 code units.
pub fn format_external(
    external: &External,
    text: &str,
    selection: Option<Range<usize>>,
    cursor: usize,
) -> Result<Formatted, Diagnostic> {
    let slices = Slices::new(text);
    let length = slices.bytes.len() - 1;
    let selection = selection.unwrap_or(0..length);
    let selected = slices
        .bytes
        .get(selection.start)
        .zip(slices.bytes.get(selection.end))
        .and_then(|(&start, &end)| text.get(start..end))
        .ok_or_else(|| refuse(0, 0, "The selection is not a range of the text"))?;
    let unchanged = Formatted {
        edits: Vec::new(),
        cursor,
    };
    if selected.trim().is_empty() {
        return Ok(unchanged);
    }
    let result = external
        .run(selected)
        .map_err(|message| refuse(selection.start, selection.len(), &message))?;
    if result == selected {
        return Ok(unchanged);
    }
    let edits = vec![Edit {
        start: selection.start,
        end: selection.end,
        text: result,
    }];
    let cursor = moved(cursor, &edits);
    Ok(Formatted { edits, cursor })
}

/// Refuses a selection that cuts a word, literal or comment, or that contains an unclosed one.
fn check_selection(
    grammar: Grammar,
    text: &str,
    selection: &Range<usize>,
) -> Result<(), Diagnostic> {
    let (lexemes, unclosed) = tokenize_all(grammar, text);
    if let Some(unclosed) = unclosed
        && unclosed.offset < selection.end
    {
        return Err(unclosed);
    }
    for edge in [selection.start, selection.end] {
        let after = lexemes.partition_point(|l| l.end <= edge);
        if let Some(lexeme) = lexemes.get(after)
            && lexeme.start < edge
            && !blank_token(&lexeme.token)
        {
            return Err(refuse(
                lexeme.start,
                lexeme.end - lexeme.start,
                "The selection ends inside a word, literal or comment",
            ));
        }
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    /// A name or keyword without quotes, whose case the database ignores.
    Word,
    Literal,
    DollarQuoted,
    Comment,
    Other,
}

/// A token that carries meaning. It holds only its UTF-16 range: a script has hundreds of
/// thousands of them, and the tokenizer's own values take several times the memory.
#[derive(Clone, Copy, Debug)]
struct Piece {
    start: u32,
    end: u32,
    kind: Kind,
}

impl Piece {
    fn start(self) -> usize {
        self.start as usize
    }

    fn end(self) -> usize {
        self.end as usize
    }
}

/// The meaning-carrying tokens, or `None` for unclosed text. A line comment ends before its line
/// break, which then belongs to the blanks.
fn significant(grammar: Grammar, sql: &str) -> Option<Vec<Piece>> {
    let (lexemes, unclosed) = tokenize_all(grammar, sql);
    if unclosed.is_some() {
        return None;
    }
    lexemes
        .into_iter()
        .filter(|l| !blank_token(&l.token))
        .map(|lexeme| {
            let mut end = lexeme.end;
            let kind = match &lexeme.token {
                Token::Word(word) if word.quote_style.is_none() => Kind::Word,
                Token::SingleQuotedString(_) => Kind::Literal,
                Token::DollarQuotedString(_) => Kind::DollarQuoted,
                Token::Whitespace(Whitespace::SingleLineComment { comment, .. }) => {
                    end -= comment.len() - comment.trim_end_matches(['\r', '\n']).len();
                    Kind::Comment
                }
                _ => Kind::Other,
            };
            Some(Piece {
                start: narrow(lexeme.start).ok()?,
                end: narrow(end).ok()?,
                kind,
            })
        })
        .collect()
}

fn narrow(offset: usize) -> Result<u32, &'static str> {
    u32::try_from(offset).map_err(|_| "The text is too long to format")
}

fn blank_token(token: &Token) -> bool {
    matches!(
        token,
        Token::Whitespace(Whitespace::Space | Whitespace::Newline | Whitespace::Tab)
    )
}

/// The same token in the source and in the result: the same text, but for the case of words.
fn same(a: Piece, source: &Slices, b: Piece, result: &Slices) -> bool {
    let (old, new) = (
        source.get(a.start(), a.end()),
        result.get(b.start(), b.end()),
    );
    a.kind == b.kind
        && match a.kind {
            Kind::Word => old.to_lowercase() == new.to_lowercase(),
            _ => old == new,
        }
}

/// One run of the layout over a trimmed fragment, checked against it. `source` are the tokens of
/// `sql`; the tokens of the result come back with it.
fn pass(
    dialect: Dialect,
    options: &Options,
    sql: &str,
    source: &[Piece],
) -> Result<(String, Vec<Piece>), &'static str> {
    const CHANGED: &str = "Formatting would change the meaning of this text";
    let grammar = Grammar::from(dialect);
    let slice = Slices::new(sql);
    let words = |word: &str| {
        source.iter().any(|p| {
            p.kind == Kind::Word && slice.get(p.start(), p.end()).eq_ignore_ascii_case(word)
        })
    };
    // Lines matter to these commands, which the layout does not keep.
    if words("delimiter") || (dialect == Dialect::SqlServer && words("go")) {
        return Err("Scripts with DELIMITER or GO commands are not formatted");
    }

    // The layout does not know dollar quotes and would reflow their contents.
    let mut protected = String::with_capacity(sql.len());
    let mut bodies = Vec::new();
    let mut copied = 0;
    for piece in source.iter().filter(|p| p.kind == Kind::DollarQuoted) {
        protected.push_str(slice.get(copied, piece.start()));
        protected.push_str(&format!("'bobr_body_{}'", bodies.len()));
        bodies.push(slice.get(piece.start(), piece.end()));
        copied = piece.end();
    }
    protected.push_str(&sql[slice.byte(copied)..]);

    let mut result =
        layout::java_format(dialect, options, &protected).map_err(|_| "The text is incomplete")?;
    for (i, body) in bodies.iter().enumerate().rev() {
        result = result.replacen(&format!("'bobr_body_{i}'"), body, 1);
    }
    let result = result.trim_matches(char::is_whitespace);

    let formatted = significant(grammar, result).ok_or(CHANGED)?;
    let formatted_slice = Slices::new(result);
    let matched = align(
        (sql, source),
        (result, &formatted),
        options.delimiter_on_blank_lines,
    )
    .ok_or(CHANGED)?;
    // Put the source back where only blanks and case may differ, with its own line ends.
    let crlf = sql.contains("\r\n");
    let mut output = String::with_capacity(result.len());
    let mut pieces = Vec::with_capacity(source.len());
    let mut written = 0;
    let (mut source_end, mut result_end) = (0, 0);
    for (i, (b, old)) in formatted.iter().zip(matched).enumerate() {
        let a = old.map(|old| &source[old]);
        if i > 0 {
            let before = a.map_or("", |a| slice.get(source_end, a.start()));
            let mut blanks = formatted_slice.get(result_end, b.start()).to_owned();
            if crlf {
                blanks = blanks.replace("\r\n", "\n").replace('\n', "\r\n");
            }
            // Adjacent literals are one literal only across a line break.
            if let Some(old) = old
                && old > 0
                && source[old - 1].kind == Kind::Literal
                && source[old].kind == Kind::Literal
                && before.contains('\n') != blanks.contains('\n')
            {
                return Err(CHANGED);
            }
            written += blanks.encode_utf16().count();
            output.push_str(&blanks);
        }
        let token = formatted_slice.get(b.start(), b.end());
        let start = narrow(written)?;
        written += token.encode_utf16().count();
        pieces.push(Piece {
            start,
            end: narrow(written)?,
            kind: b.kind,
        });
        output.push_str(token);
        source_end = a.map_or(source_end, |a| a.end());
        result_end = b.end();
    }
    Ok((output, pieces))
}

/// For every token of `result` the token of `source` it came from, `None` for a delimiter which
/// an empty line of the source was turned into. `None` as a whole if anything else differs.
fn align(
    source: (&str, &[Piece]),
    result: (&str, &[Piece]),
    delimiters: bool,
) -> Option<Vec<Option<usize>>> {
    let ((source, old), (result, new)) = (source, result);
    let (old_text, new_text) = (Slices::new(source), Slices::new(result));
    let mut next = 0;
    let mut matched = Vec::with_capacity(new.len());
    for &b in new {
        let kept = old
            .get(next)
            .is_some_and(|&a| same(a, &old_text, b, &new_text));
        if kept {
            matched.push(Some(next));
            next += 1;
        } else {
            let added = delimiters
                && new_text.get(b.start(), b.end()) == ";"
                && next > 0
                && next < old.len()
                && old_text
                    .get(old[next - 1].end(), old[next].start())
                    .matches('\n')
                    .count()
                    > 1;
            if !added {
                return None;
            }
            matched.push(None);
        }
    }
    (next == old.len()).then_some(matched)
}

/// Slicing by UTF-16 offsets that lie between characters.
struct Slices<'a> {
    text: &'a str,
    bytes: Vec<usize>,
}

impl<'a> Slices<'a> {
    fn new(text: &'a str) -> Self {
        let mut bytes = Vec::with_capacity(text.len() + 1);
        for (byte, c) in text.char_indices() {
            bytes.resize(bytes.len() + c.len_utf16(), byte);
        }
        bytes.push(text.len());
        Slices { text, bytes }
    }

    fn byte(&self, offset: usize) -> usize {
        self.bytes[offset]
    }

    fn get(&self, start: usize, end: usize) -> &'a str {
        &self.text[self.byte(start)..self.byte(end)]
    }
}

/// Edits from `source` to `result`, which hold the same tokens; `base` is where `source` starts.
fn differences(source: (&str, &[Piece]), result: (&str, &[Piece]), base: usize) -> Vec<Edit> {
    let ((source, old), (result, new)) = (source, result);
    let (old_text, new_text) = (Slices::new(source), Slices::new(result));
    let mut edits = Vec::new();
    let (mut old_end, mut new_end) = (0, 0);
    for (a, b) in old.iter().zip(new) {
        for (from, to) in [
            ((old_end, a.start()), (new_end, b.start())),
            ((a.start(), a.end()), (b.start(), b.end())),
        ] {
            let text = new_text.get(to.0, to.1);
            if old_text.get(from.0, from.1) != text {
                edits.push(Edit {
                    start: base + from.0,
                    end: base + from.1,
                    text: text.to_owned(),
                });
            }
        }
        (old_end, new_end) = (a.end(), b.end());
    }
    edits
}

/// A cursor inside replaced blanks keeps its distance from their start, as far as they reach.
fn moved(cursor: usize, edits: &[Edit]) -> usize {
    let (mut removed, mut added) = (0, 0);
    for edit in edits {
        let length = edit.text.encode_utf16().count();
        if edit.end <= cursor {
            removed += edit.end - edit.start;
            added += length;
        } else {
            if edit.start < cursor {
                return edit.start + added - removed + (cursor - edit.start).min(length);
            }
            break;
        }
    }
    cursor + added - removed
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profile::unescape;

    const CASES: &str = include_str!("../../tests/fixtures/format-cases.tsv");

    fn case(line: &str) -> (Dialect, Options, String, Option<String>) {
        let fields: Vec<&str> = line.split('\t').collect();
        let dialect = Dialect::from_id(fields[0]).expect("dialect");
        let options = Options {
            keyword_case: match fields[1] {
                "lower" => KeywordCase::Lower,
                "keep" => KeywordCase::Keep,
                _ => KeywordCase::Upper,
            },
            comma_first: fields[1].contains("comma"),
            break_before_close_bracket: fields[1].contains("bracket"),
            compact: fields[1] == "compact",
            delimiter_on_blank_lines: fields[1] == "blank",
            ..Options::new(dialect)
        };
        let expected = (fields[3] != "\\!").then(|| unescape(fields[3]));
        (dialect, options, unescape(fields[2]), expected)
    }

    #[test]
    fn layout_matches_java() {
        let mut differences = Vec::new();
        for line in CASES.lines() {
            let (dialect, options, sql, expected) = case(line);
            let actual = layout::java_format(dialect, &options, &sql).ok();
            if actual != expected {
                differences.push(format!(
                    "{dialect:?} {options:?}\n sql {sql:?}\njava {expected:?}\nrust {actual:?}"
                ));
            }
        }
        assert!(
            differences.is_empty(),
            "{} differences\n{}",
            differences.len(),
            differences[..differences.len().min(5)].join("\n")
        );
    }

    /// Whatever the input, a result is stable and keeps everything but blanks and case.
    #[test]
    fn results_are_stable_and_keep_the_tokens() {
        let mut formatted = 0;
        for line in CASES.lines() {
            let (dialect, options, sql, _) = case(line);
            let sql = sql.replace('\n', "\r\n");
            let Ok(first) = format(dialect, &sql, None, 0, &options) else {
                continue;
            };
            formatted += 1;
            let result = apply(&sql, &first.edits);
            let tokens = |text: &str| {
                let slices = Slices::new(text);
                significant(Grammar::from(dialect), text)
                    .expect("complete text")
                    .into_iter()
                    .map(|p| slices.get(p.start(), p.end()).to_lowercase())
                    .collect::<Vec<_>>()
            };
            // Only the option for empty lines adds a token, the delimiter.
            let (mut old, new) = (tokens(&sql), tokens(&result));
            if options.delimiter_on_blank_lines {
                for (next, token) in new.iter().enumerate() {
                    if old.get(next) != Some(token) {
                        assert_eq!(token, ";", "{sql:?} -> {result:?}");
                        old.insert(next, token.clone());
                    }
                }
            }
            assert_eq!(old, new, "{sql:?}");
            let second = format(dialect, &result, None, 0, &options);
            assert_eq!(
                second.map(|f| f.edits),
                Ok(Vec::new()),
                "{sql:?} -> {result:?}"
            );
        }
        // The fixtures hold many damaged statements; most texts must still format.
        println!("formatted {formatted} of {}", CASES.lines().count());
        assert!(formatted > CASES.lines().count() / 3);
    }
}
