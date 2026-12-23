//! Parsing profiles of the supported dialects and the Java character classes.
//!
//! `data/profile.tsv` is written by the Java classes (`SQLScriptCorpusRecorder`), so keyword lists
//! and Unicode tables are exactly the ones the Java parser uses.

use std::sync::OnceLock;

/// Ranges of UTF-16 code units.
#[derive(Debug, Default)]
pub(crate) struct CharSet(Vec<(u16, u16)>);

impl CharSet {
    pub fn parse(ranges: &str) -> Self {
        let code = |hex: &str| u16::from_str_radix(hex, 16).expect("profile range");
        CharSet(
            ranges
                .split(' ')
                .map(|range| {
                    let (start, end) = range.split_once('-').expect("profile range");
                    (code(start), code(end))
                })
                .collect(),
        )
    }

    /// `false` for the end of input (`-1`) and for anything outside the BMP.
    pub fn contains(&self, code: i32) -> bool {
        let Ok(code) = u16::try_from(code) else {
            return false;
        };
        let next = self.0.partition_point(|&(start, _)| start <= code);
        next > 0 && code <= self.0[next - 1].1
    }
}

#[derive(Debug, Default)]
pub(crate) struct Chars {
    pub whitespace: CharSet,
    pub letter: CharSet,
    pub digit: CharSet,
    pub unicode_start: CharSet,
    pub unicode_part: CharSet,
    pub java_part: CharSet,
}

impl Chars {
    pub fn letter_or_digit(&self, code: i32) -> bool {
        self.letter.contains(code) || self.digit.contains(code)
    }
}

/// What the parser needs to know about one dialect, with default preferences.
#[derive(Debug, Default)]
pub(crate) struct Profile {
    pub name: String,
    pub escape: u16,
    pub identifier_quotes: Vec<[String; 2]>,
    pub string_quotes: Vec<[String; 2]>,
    pub line_comments: Vec<String>,
    pub block_comment: Option<(String, String, bool)>,
    pub delimiters: Vec<String>,
    pub batch_delimiters: Vec<String>,
    pub delimiter_redefiner: Option<String>,
    pub keywords: Vec<String>,
    pub functions: Vec<String>,
    pub block_headers: Vec<String>,
    pub blocks: Vec<[String; 2]>,
    pub inner_block_prefixes: Vec<String>,
    pub ddl: Vec<String>,
    pub execute: Vec<String>,
    pub parameter_prefixes: Vec<String>,
    pub delimiter_after_query: bool,
    pub delimiter_after_block: bool,
    pub comment_query: bool,
    pub strip_comments_before_blocks: bool,
    pub needs_delimiter: Vec<String>,
    pub word_start: CharSet,
    pub word_part: CharSet,
    pub identifier_part: CharSet,
    pub rules: Vec<String>,
    pub commands: Vec<String>,
    /// Upper-case words which may start a statement in the smart delimiter mode.
    pub starts: Vec<String>,
}

impl Profile {
    pub fn has_rule(&self, name: &str) -> bool {
        self.rules.iter().any(|rule| rule == name)
    }
}

pub(crate) struct Profiles {
    pub chars: Chars,
    pub dialects: Vec<Profile>,
}

/// Reverses the `\uXXXX` escapes of the recorder.
pub(crate) fn unescape(value: &str) -> String {
    let mut units = Vec::with_capacity(value.len());
    let mut rest = value;
    while let Some(at) = rest.find("\\u") {
        units.extend(rest[..at].encode_utf16());
        units.push(u16::from_str_radix(&rest[at + 2..at + 6], 16).expect("profile escape"));
        rest = &rest[at + 6..];
    }
    units.extend(rest.encode_utf16());
    String::from_utf16_lossy(&units)
}

pub(crate) fn profiles() -> &'static Profiles {
    static PROFILES: OnceLock<Profiles> = OnceLock::new();
    PROFILES.get_or_init(|| parse(include_str!("../data/profile.tsv")))
}

fn parse(data: &str) -> Profiles {
    let mut chars = Chars::default();
    let mut dialects: Vec<Profile> = Vec::new();
    for line in data.lines() {
        let fields: Vec<&str> = line.split('\t').collect();
        let value = || fields.get(1).map(|v| unescape(v)).unwrap_or_default();
        let pair = || [unescape(fields[1]), unescape(fields[2])];
        match fields[0] {
            "chars" => {}
            "whitespace" => chars.whitespace = CharSet::parse(fields[1]),
            "letter" => chars.letter = CharSet::parse(fields[1]),
            "digit" => chars.digit = CharSet::parse(fields[1]),
            "unicode_start" => chars.unicode_start = CharSet::parse(fields[1]),
            "unicode_part" => chars.unicode_part = CharSet::parse(fields[1]),
            "java_part" => chars.java_part = CharSet::parse(fields[1]),
            "dialect" => dialects.push(Profile {
                name: value(),
                ..Profile::default()
            }),
            key => {
                let dialect = dialects.last_mut().expect("profile dialect");
                match key {
                    "escape" => dialect.escape = value().parse().expect("profile escape"),
                    "quote_id" => dialect.identifier_quotes.push(pair()),
                    "quote_str" => dialect.string_quotes.push(pair()),
                    "line_comment" => dialect.line_comments.push(value()),
                    "block_comment" => {
                        let nested = fields.get(3) == Some(&"nested");
                        dialect.block_comment = Some((value(), unescape(fields[2]), nested));
                    }
                    "delimiter" => dialect.delimiters.push(value()),
                    "batch" => dialect.batch_delimiters.push(value()),
                    "redefiner" => dialect.delimiter_redefiner = Some(value()),
                    "keyword" => dialect.keywords.push(value()),
                    "function" => dialect.functions.push(value()),
                    "header" => dialect.block_headers.push(value()),
                    "block" => dialect.blocks.push(pair()),
                    "inner_prefix" => dialect.inner_block_prefixes.push(value()),
                    "ddl" => dialect.ddl.push(value()),
                    "execute" => dialect.execute.push(value()),
                    "param_prefix" => dialect.parameter_prefixes.push(value()),
                    "delimiter_after_query" => dialect.delimiter_after_query = true,
                    "delimiter_after_block" => dialect.delimiter_after_block = true,
                    "comment_query" => dialect.comment_query = true,
                    "strip_comments_before_blocks" => dialect.strip_comments_before_blocks = true,
                    "needs_delimiter" => dialect.needs_delimiter.push(value()),
                    "word_start" => dialect.word_start = CharSet::parse(fields[1]),
                    "word_part" => dialect.word_part = CharSet::parse(fields[1]),
                    "identifier_part" => dialect.identifier_part = CharSet::parse(fields[1]),
                    "rule" => dialect.rules.push(value()),
                    "command" => dialect.commands.push(value()),
                    "start" => dialect.starts.push(value()),
                    other => panic!("unknown profile key {other}"),
                }
            }
        }
    }
    Profiles { chars, dialects }
}
