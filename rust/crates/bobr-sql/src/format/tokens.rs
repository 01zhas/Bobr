//! The tokens of the Java formatter (`SQLTokensParser`), quirks included.

use super::words::Words;
use crate::profile::{Chars, Profile};

/// The struct and catalog separator of every ported dialect.
const SEPARATOR: char = '.';

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Space,
    Symbol,
    Keyword,
    Name,
    Value,
    Comment,
    Command,
    Unknown,
}

#[derive(Debug)]
pub(super) struct Token {
    pub kind: Kind,
    pub text: String,
    /// Position among the read tokens; inserted spaces have none.
    pub id: usize,
}

impl Token {
    pub fn new(kind: Kind, text: impl Into<String>) -> Self {
        Token {
            kind,
            text: text.into(),
            id: usize::MAX,
        }
    }
}

pub(super) struct Lexer<'a> {
    pub chars: &'a Chars,
    pub profile: &'a Profile,
    pub words: &'a Words,
}

/// An unterminated comment or a lone `/` at the end, where the Java formatter throws.
#[derive(Debug)]
pub(super) struct Incomplete;

fn is_symbol(c: char) -> bool {
    "\"?%&'()|*+,-./:;<=>!~`[]#".contains(c)
}

impl Lexer<'_> {
    fn has(&self, set: &crate::profile::CharSet, c: char) -> bool {
        set.contains(i32::try_from(u32::from(c)).unwrap_or(-1))
    }

    fn is_space(&self, c: char) -> bool {
        self.has(&self.chars.whitespace, c)
    }

    fn is_digit(&self, c: char) -> bool {
        self.has(&self.chars.digit, c)
    }

    fn is_letter(&self, c: char) -> bool {
        !self.is_space(c) && !self.is_digit(c) && !is_symbol(c)
    }

    pub fn tokens(&self, sql: &str) -> Result<Vec<Token>, Incomplete> {
        let text: Vec<char> = sql.chars().collect();
        let mut tokens = Vec::new();
        let mut at = 0;
        while at < text.len() {
            let (mut token, next) = self.next(&text, at)?;
            token.id = tokens.len();
            tokens.push(token);
            at = next;
        }
        Ok(tokens)
    }

    fn next(&self, text: &[char], start: usize) -> Result<(Token, usize), Incomplete> {
        let take = |kind, end: usize| {
            let end = end.min(text.len());
            Ok((
                Token::new(kind, text[start..end].iter().collect::<String>()),
                end,
            ))
        };
        let c = text[start];
        let following = text.get(start + 1).copied();
        if self.is_space(c) {
            let mut end = start + 1;
            while end < text.len() && self.is_space(text[end]) {
                end += 1;
            }
            return take(Kind::Space, end);
        }
        if c == ';' {
            return take(Kind::Symbol, start + 1);
        }
        if self.is_digit(c) {
            return self.number(text, start);
        }
        if self
            .profile
            .line_comments
            .iter()
            .any(|comment| comment.starts_with(c))
        {
            let Some(comment) = self.profile.line_comments.iter().find(|comment| {
                comment
                    .chars()
                    .enumerate()
                    .all(|(i, expected)| text.get(start + i) == Some(&expected))
            }) else {
                return take(Kind::Symbol, start + 1);
            };
            let mut end = start + comment.chars().count();
            while end < text.len()
                && !(text[end] == '\n' || (text[end] == '\r' && text.get(end + 1) == Some(&'\n')))
            {
                end += 1;
            }
            return take(Kind::Comment, end);
        }
        if c == '@' && following == Some('?') {
            return take(Kind::Symbol, start + 2);
        }
        if self.is_letter(c) {
            return Ok(self.word(text, start));
        }
        if c == '/' {
            match following {
                None => return Err(Incomplete),
                Some('*') => {}
                Some(_) => return take(Kind::Symbol, start + 1),
            }
            let mut end = start + 2;
            let mut previous = '/';
            loop {
                let Some(&next) = text.get(end) else {
                    return Err(Incomplete);
                };
                end += 1;
                if previous == '*' && next == '/' {
                    return take(Kind::Comment, end);
                }
                previous = next;
            }
        }
        let quotes = &self.profile.identifier_quotes;
        if c == '\'' || quotes.iter().any(|quote| quote[0].starts_with(c)) {
            return Ok(self.quoted(text, start));
        }
        if is_symbol(c) {
            const PAIRS: [&str; 8] = ["<>", "<=", ">=", "||", "()", "!=", ":=", ".*"];
            let pair =
                following.is_some_and(|next| PAIRS.iter().any(|pair| pair.chars().eq([c, next])));
            return take(Kind::Symbol, start + 1 + usize::from(pair));
        }
        take(Kind::Unknown, start + 1)
    }

    fn number(&self, text: &[char], start: usize) -> Result<(Token, usize), Incomplete> {
        let mut c = text[start];
        let mut at = start;
        let mut hex = false;
        let mut digits = String::new();
        while self.is_digit(c) || (hex && c.is_ascii_hexdigit()) || (!hex && ".eE".contains(c)) {
            digits.push(c);
            at += 1;
            if at >= text.len() {
                break;
            }
            if c == '0' && at + 1 < text.len() {
                c = text[at];
                if c == 'x' || c == 'X' {
                    hex = true;
                    digits.push(c);
                    at += 1;
                }
            }
            c = text[at];
        }
        if self.is_letter(c)
            && (self.words.digit_start || self.has(&self.chars.letter, text[start]))
        {
            let (word, end) = self.read_word(text, start);
            return Ok((Token::new(Kind::Name, word), end));
        }
        Ok((Token::new(Kind::Value, digits), at))
    }

    fn read_word(&self, text: &[char], start: usize) -> (String, usize) {
        let mut at = start;
        let mut word = String::new();
        while let Some(&c) = text.get(at) {
            let part = self.is_letter(c)
                || self.is_digit(c)
                || (c == '*' && at > 0 && text[at - 1] == SEPARATOR)
                || c == SEPARATOR;
            if !part || (c == '@' && text.get(at + 1) == Some(&'?')) {
                break;
            }
            word.push(c);
            at += 1;
        }
        (word, at)
    }

    fn word(&self, text: &[char], start: usize) -> (Token, usize) {
        let (mut word, mut end) = self.read_word(text, start);
        let upper = word.to_uppercase();
        let redefiner = self.profile.delimiter_redefiner.as_deref();
        if redefiner.is_some_and(|command| {
            command.to_uppercase() == upper && !self.profile.delimiters.iter().any(|d| d == command)
        }) {
            while end < text.len() && text[end] != '\n' && text[end] != '\r' {
                word.push(text[end]);
                end += 1;
            }
            return (Token::new(Kind::Command, word), end);
        }
        let kind = if self.words.keywords.contains(&upper) {
            Kind::Keyword
        } else {
            Kind::Name
        };
        (Token::new(kind, word), end)
    }

    /// A literal or quoted name. Without the closing quote only the opening one is taken.
    fn quoted(&self, text: &[char], start: usize) -> (Token, usize) {
        let open = text[start];
        let close = self
            .profile
            .identifier_quotes
            .iter()
            .find(|quote| quote[0].starts_with(open))
            .and_then(|quote| quote[1].chars().next())
            .unwrap_or(open);
        let escape = char::from_u32(u32::from(self.profile.escape));
        let mut at = start + 1;
        let mut value = String::from(open);
        while at < text.len() {
            let c = text[at];
            value.push(c);
            at += 1;
            // Java does not look at the last character here, so a doubled quote at the very end
            // closes the literal.
            let next = if at + 1 >= text.len() { '\0' } else { text[at] };
            if (c == close || Some(c) == escape) && next == close {
                value.push(next);
                at += 1;
                continue;
            }
            if c == close {
                return (Token::new(Kind::Value, value), at);
            }
        }
        (Token::new(Kind::Symbol, open), start + 1)
    }
}
