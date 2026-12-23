//! The rule-based scanner: a port of `TPRuleBasedScanner` and of the rules `SQLRuleManager` loads.
//!
//! Positions are UTF-16 code units and the end of input is `-1`, as in Java. Several rules leave
//! the position in places that look odd; they are kept, because statement ranges depend on them.

use std::collections::{HashMap, HashSet};

use crate::Options;
use crate::profile::{Chars, Profile, profiles};

pub(crate) const EOF: i32 = -1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Token {
    Eof,
    Whitespace,
    /// Nothing matched, or a plain word.
    Other,
    /// Variables of SQL Server: the parser treats them as any other token.
    Variable,
    Comment,
    String,
    Quoted,
    Number,
    Delimiter {
        batch: bool,
    },
    SetDelimiter,
    /// A control command; the flag marks the `mysql.source` rule, which has its own id.
    Control {
        mysql_source: bool,
    },
    Parameter,
    Keyword,
    Function,
    BlockHeader,
    BlockBegin,
    BlockEnd,
    BlockToggle,
}

/// A literal or comment with a start and an end sequence (`PatternRule` and its subclasses).
#[derive(Clone, Debug)]
pub(crate) struct Pattern {
    start: Vec<u16>,
    end: Vec<u16>,
    token: Token,
    escape: i32,
    breaks_on_eol: bool,
    breaks_on_eof: bool,
    exclude_eol: bool,
    ignore_case: bool,
    /// A space in the start sequence matches any whitespace (`SQLCommandRule`).
    loose_space: bool,
    line_start_only: bool,
    nested: bool,
}

impl Pattern {
    fn new(start: &str, end: &str, token: Token, escape: u16) -> Self {
        Pattern {
            start: units(start),
            end: units(end),
            token,
            escape: i32::from(escape),
            breaks_on_eol: false,
            breaks_on_eof: true,
            exclude_eol: false,
            ignore_case: false,
            loose_space: false,
            line_start_only: false,
            nested: false,
        }
    }

    fn line(start: &str, token: Token) -> Self {
        let mut pattern = Pattern::new(start, "", token, 0);
        pattern.breaks_on_eol = true;
        pattern
    }
}

#[derive(Clone, Debug)]
enum Rule {
    Pattern(Pattern),
    /// The flag marks the copy that reads a whole literal for the partition scan.
    DollarQuote {
        partition: bool,
    },
    EscapeString,
    Variable,
    Parameter(u16),
    Whitespace,
    Number,
    Batch {
        delimiters: Vec<Vec<u16>>,
        go: bool,
    },
    Delimiter,
    DelimiterSet(Vec<u16>),
    MultiWord(Vec<Vec<u16>>),
    Word,
    TsqlVariable,
}

pub(crate) fn units(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
}

/// `Character.toUpperCase` for comparisons with ASCII delimiters and keywords.
pub(crate) fn upper(code: i32) -> i32 {
    match u32::try_from(code).ok().and_then(char::from_u32) {
        Some(c) => {
            let mut mapped = c.to_uppercase();
            match (mapped.next(), mapped.next()) {
                (Some(one), None) => one as i32,
                _ => code,
            }
        }
        None => code,
    }
}

/// The rules of one dialect, built once per parse.
pub(crate) struct Rules {
    pub profile: &'static Profile,
    pub chars: &'static Chars,
    anonymous_parameters: bool,
    rules: Vec<Rule>,
    partition_rules: Vec<Rule>,
    delimiters: Vec<Vec<u16>>,
    /// The delimiters of the syntax manager, batch delimiters included, as Java lists them.
    pub statement_delimiters: Vec<Vec<u16>>,
    words: HashMap<String, Token>,
    functions: HashSet<String>,
}

impl Rules {
    pub fn new(profile: &'static Profile, options: &Options) -> Self {
        let mut rules: Vec<Rule> = Vec::new();
        if profile.has_rule("pg_dollar") {
            rules.push(Rule::DollarQuote { partition: false });
        }
        if profile.has_rule("pg_escape_string") {
            rules.push(Rule::EscapeString);
        }
        if profile.has_rule("mysql_source") {
            let mut source = Pattern::line("SOURCE", Token::Control { mysql_source: true });
            source.exclude_eol = false;
            source.line_start_only = true;
            rules.push(Rule::Pattern(source));
        }
        let control = Token::Control {
            mysql_source: false,
        };
        for command in &profile.commands {
            let mut line = Pattern::line(&format!("@{command} "), control);
            line.ignore_case = true;
            line.loose_space = true;
            rules.push(Rule::Pattern(line));
            let mut block = Pattern::new(&format!("@@{command} "), "@@", control, 0);
            block.breaks_on_eof = false;
            rules.push(Rule::Pattern(block));
        }
        rules.push(Rule::Variable);
        for prefix in &profile.parameter_prefixes {
            if let Some(first) = prefix.encode_utf16().next() {
                rules.push(Rule::Parameter(first));
            }
        }

        let escape = profile.escape;
        let mut double_quote = false;
        for [open, close] in &profile.identifier_quotes {
            double_quote |= close == "\"" && open == close;
            rules.push(Rule::Pattern(Pattern::new(
                open,
                close,
                Token::Quoted,
                escape,
            )));
        }
        for [open, close] in &profile.string_quotes {
            rules.push(Rule::Pattern(Pattern::new(
                open,
                close,
                Token::String,
                escape,
            )));
        }
        if !double_quote {
            rules.push(Rule::Pattern(Pattern::new(
                "\"",
                "\"",
                Token::Quoted,
                escape,
            )));
        }

        let mut line_comments = Vec::new();
        for comment in &profile.line_comments {
            let mut pattern = Pattern::line(comment, Token::Comment);
            pattern.exclude_eol = true;
            pattern.ignore_case = comment.starts_with('^');
            line_comments.push(Rule::Pattern(pattern));
        }
        rules.extend(line_comments);
        if let Some((open, close, nested)) = &profile.block_comment {
            let mut pattern = Pattern::new(open, close, Token::Comment, 0);
            pattern.nested = *nested;
            rules.push(Rule::Pattern(pattern));
        }
        rules.push(Rule::Whitespace);
        rules.push(Rule::Number);

        let mut statement_delimiters = profile.delimiters.clone();
        for extra in &options.extra_delimiters {
            if !statement_delimiters.contains(extra) {
                statement_delimiters.push(extra.clone());
            }
        }
        if !profile.batch_delimiters.is_empty() {
            let go = profile.has_rule("tsql_go")
                && profile
                    .batch_delimiters
                    .iter()
                    .any(|d| d.eq_ignore_ascii_case("go"));
            if go {
                rules.push(Rule::Batch {
                    delimiters: vec![units("GO")],
                    go: true,
                });
            }
            let rest: Vec<Vec<u16>> = profile
                .batch_delimiters
                .iter()
                .filter(|d| !(go && d.eq_ignore_ascii_case("go")))
                .map(|d| units(&d.to_uppercase()))
                .collect();
            if !rest.is_empty() {
                rules.push(Rule::Batch {
                    delimiters: rest,
                    go: false,
                });
            }
        }
        let delimiters: Vec<Vec<u16>> = statement_delimiters
            .iter()
            .filter(|d| {
                !profile
                    .batch_delimiters
                    .iter()
                    .any(|b| b.eq_ignore_ascii_case(d))
            })
            .map(|d| units(&d.to_uppercase()))
            .collect();
        rules.push(Rule::Delimiter);
        if let Some(redefiner) = &profile.delimiter_redefiner
            && !statement_delimiters.contains(redefiner)
        {
            rules.insert(0, Rule::DelimiterSet(units(redefiner)));
        }

        if profile.has_rule("tsql_begin_transaction") {
            for words in [
                &["BEGIN", "DISTRIBUTED", "TRANSACTION"][..],
                &["BEGIN", "DISTRIBUTED", "TRAN"],
                &["BEGIN", "TRANSACTION"],
                &["BEGIN", "TRAN"],
            ] {
                rules.push(Rule::MultiWord(words.iter().map(|w| units(w)).collect()));
            }
        }

        let mut words = HashMap::new();
        for word in &profile.keywords {
            words.insert(word.to_lowercase(), Token::Keyword);
        }
        for word in &profile.block_headers {
            words.insert(word.to_lowercase(), Token::BlockHeader);
        }
        for [begin, end] in &profile.blocks {
            words.insert(begin.to_lowercase(), Token::BlockBegin);
            words.insert(end.to_lowercase(), Token::BlockEnd);
        }
        let functions = profile.functions.iter().map(|f| f.to_lowercase()).collect();
        rules.push(Rule::Word);
        if profile.has_rule("tsql_variable") {
            rules.push(Rule::TsqlVariable);
        }

        // The editor splits a document into comments and literals with these rules, in this order.
        let mut partition_rules = Vec::new();
        if profile.has_rule("pg_dollar") {
            partition_rules.push(Rule::DollarQuote { partition: true });
        }
        if profile.has_rule("pg_escape_string") {
            partition_rules.push(Rule::EscapeString);
        }
        for wanted in [
            &[control, Token::Control { mysql_source: true }][..],
            &[Token::Comment],
            &[Token::Quoted],
            &[Token::String],
        ] {
            for rule in &rules {
                let token = match rule {
                    Rule::Pattern(pattern) => pattern.token,
                    Rule::DollarQuote { .. } | Rule::EscapeString => Token::String,
                    _ => continue,
                };
                if wanted.contains(&token) {
                    partition_rules.push(rule.clone());
                }
            }
        }

        Rules {
            profile,
            chars: &profiles().chars,
            anonymous_parameters: options.anonymous_parameters,
            rules,
            partition_rules,
            delimiters,
            statement_delimiters: statement_delimiters.iter().map(|d| units(d)).collect(),
            words,
            functions,
        }
    }
}

pub(crate) struct Scanner<'a> {
    pub text: &'a [u16],
    rules: &'a Rules,
    pos: isize,
    end: isize,
    token_start: isize,
    pub delimiters: Vec<Vec<u16>>,
    /// Set while a whole script is split: only then does `DELIMITER` change the delimiter.
    pub eval: bool,
    /// Offset of the last literal or comment that ran into the end of input without closing.
    pub unterminated: Option<usize>,
    /// Set once a read found no more input: what was split from then on depends on where the
    /// text ends.
    pub hit_end: bool,
}

impl<'a> Scanner<'a> {
    pub fn new(rules: &'a Rules, text: &'a [u16]) -> Self {
        Scanner {
            text,
            rules,
            pos: 0,
            end: text.len() as isize,
            token_start: 0,
            delimiters: rules.delimiters.clone(),
            eval: false,
            unterminated: None,
            hit_end: false,
        }
    }

    pub fn set_range(&mut self, start: usize, length: usize) {
        self.pos = start as isize;
        self.end = (start + length.min(self.text.len() - start)) as isize;
    }

    /// Position of the next token, limited to the range.
    pub fn offset(&self) -> usize {
        self.pos.clamp(0, self.end) as usize
    }

    /// Where the last token started.
    pub fn token_start(&self) -> usize {
        self.token_start.clamp(0, self.end) as usize
    }

    fn read(&mut self) -> i32 {
        let code = if self.pos >= 0 && self.pos < self.end {
            i32::from(self.text[self.pos as usize])
        } else {
            self.hit_end |= self.pos >= self.end;
            EOF
        };
        self.pos += 1;
        code
    }

    fn unread(&mut self) {
        self.pos -= 1;
    }

    fn peek_previous(&mut self) -> i32 {
        self.unread();
        self.read()
    }

    fn line_start(&self, offset: usize) -> usize {
        (1..=offset)
            .rev()
            .find(|&i| {
                self.text[i - 1] == 10 || (self.text[i - 1] == 13 && self.text.get(i) != Some(&10))
            })
            .unwrap_or(0)
    }

    fn column(&self) -> isize {
        match usize::try_from(self.pos) {
            Ok(pos) if pos <= self.text.len() => (pos - self.line_start(pos)) as isize,
            _ => -1,
        }
    }

    fn only_whitespace_before_on_line(&self) -> bool {
        let Ok(pos) = usize::try_from(self.pos) else {
            return false;
        };
        pos <= self.text.len()
            && self.text[self.line_start(pos)..pos]
                .iter()
                .all(|&c| self.rules.chars.whitespace.contains(c.into()))
    }

    pub fn next_token(&mut self) -> Token {
        let rules = self.rules;
        self.token_start = self.pos;
        for rule in &rules.rules {
            let start = self.pos;
            if let Some(token) = self.apply(rule) {
                return token;
            }
            self.pos = start;
        }
        if self.read() == EOF {
            Token::Eof
        } else {
            Token::Other
        }
    }

    /// Splits the whole text into the comments, literals and commands the editor partitions it into.
    pub fn partitions(rules: &'a Rules, text: &'a [u16]) -> Vec<(usize, usize, Token, bool)> {
        let mut scanner = Scanner::new(rules, text);
        let mut result = Vec::new();
        // Unlike `next_token`, the Eclipse partition scanner does not move back after a rule that
        // failed, and a few rules fail away from where they started. The position stays theirs.
        while scanner.pos < scanner.end {
            let start = scanner.pos;
            let matched = rules.partition_rules.iter().find_map(|rule| {
                // A block marker is no partition, but the scan goes on behind it.
                let found = scanner.apply(rule).filter(|&t| t != Token::BlockToggle);
                found.map(|token| {
                    let block = matches!(rule, Rule::Pattern(p) if !p.breaks_on_eol);
                    (token, block)
                })
            });
            match matched {
                Some((token, block)) => {
                    result.push((start as usize, scanner.offset(), token, block));
                }
                None => {
                    scanner.read();
                }
            }
        }
        result
    }

    fn apply(&mut self, rule: &Rule) -> Option<Token> {
        match rule {
            Rule::Pattern(pattern) => self.pattern(pattern),
            Rule::DollarQuote { partition } => self.dollar_quote(*partition),
            Rule::EscapeString => self.escape_string(),
            Rule::Variable => self.script_variable(),
            Rule::Parameter(prefix) => self.parameter(*prefix),
            Rule::Whitespace => {
                let whitespace = &self.rules.chars.whitespace;
                let first = self.read();
                if !whitespace.contains(first) {
                    return None;
                }
                while whitespace.contains(self.read()) {}
                self.unread();
                Some(Token::Whitespace)
            }
            Rule::Number => self.number(),
            Rule::Batch { delimiters, go } => self.batch(delimiters, *go),
            Rule::Delimiter => {
                let delimiters = std::mem::take(&mut self.delimiters);
                let matched = self.delimiter(&delimiters);
                self.delimiters = delimiters;
                matched.then_some(Token::Delimiter { batch: false })
            }
            Rule::DelimiterSet(word) => self.delimiter_set(word),
            Rule::MultiWord(parts) => self.multi_word(parts),
            Rule::Word => self.word(),
            Rule::TsqlVariable => self.tsql_variable(),
        }
    }

    fn pattern(&mut self, rule: &Pattern) -> Option<Token> {
        if rule.line_start_only && self.pos > 0 {
            let previous = self.peek_previous();
            if previous != EOF && previous != 13 && previous != 10 {
                return None;
            }
        }
        let start = self.pos;
        let first = self.read();
        let expected = i32::from(*rule.start.first()?);
        // Only line comments compare the first character without case.
        let matches = if rule.ignore_case && rule.token == Token::Comment {
            upper(first) == upper(expected)
        } else {
            first == expected
        };
        if matches && self.start_sequence(rule) && self.end_sequence(rule, start as usize) {
            return Some(rule.token);
        }
        self.unread();
        None
    }

    fn start_sequence(&mut self, rule: &Pattern) -> bool {
        for i in 1..rule.start.len() {
            let c = self.read();
            let expected = i32::from(rule.start[i]);
            let same = if rule.loose_space && expected == 32 {
                self.rules.chars.whitespace.contains(c)
            } else if rule.ignore_case {
                upper(c) == upper(expected)
            } else {
                c == expected
            };
            if !same {
                for _ in 0..i {
                    self.unread();
                }
                return false;
            }
        }
        true
    }

    /// The rest of `sequence` after its first character; the end of input may complete it.
    fn sequence(&mut self, sequence: &[u16], eof_allowed: bool, ignore_case: bool) -> bool {
        for (i, &unit) in sequence.iter().enumerate().skip(1) {
            let c = self.read();
            if c == EOF && eof_allowed {
                return true;
            }
            let expected = i32::from(unit);
            let same = if ignore_case {
                upper(c) == upper(expected)
            } else {
                c == expected
            };
            if !same {
                for _ in 0..i {
                    self.unread();
                }
                return false;
            }
        }
        true
    }

    fn end_sequence(&mut self, rule: &Pattern, start: usize) -> bool {
        if rule.nested {
            return self.nested_end(rule, start);
        }
        let mut count = 1;
        loop {
            let mut c = self.read();
            if c == EOF {
                break;
            }
            if c == rule.escape {
                self.read();
            } else if rule.end.first().is_some_and(|&e| c == i32::from(e)) {
                if self.sequence(&rule.end, rule.breaks_on_eof, rule.ignore_case) {
                    return true;
                }
            } else if rule.breaks_on_eol && (c == 10 || c == 13) {
                if c == 13 {
                    c = self.read();
                    if c != 10 && c != EOF {
                        self.unread();
                    }
                    if rule.exclude_eol && c == 10 {
                        self.unread();
                    }
                }
                if rule.exclude_eol {
                    self.unread();
                }
                return true;
            }
            count += 1;
        }
        if rule.breaks_on_eof {
            if !rule.breaks_on_eol {
                self.unterminated = Some(start);
            }
            return true;
        }
        for _ in 0..count {
            self.unread();
        }
        false
    }

    fn nested_end(&mut self, rule: &Pattern, start: usize) -> bool {
        let mut level = 1;
        loop {
            let c = self.read();
            if c == i32::from(rule.start[0]) {
                if self.sequence(&rule.start, true, false) {
                    level += 1;
                }
            } else if rule.end.first().is_some_and(|&e| c == i32::from(e)) {
                if self.sequence(&rule.end, true, false) {
                    level -= 1;
                }
            } else if c == EOF {
                self.unterminated = Some(start);
                return true;
            }
            if level <= 0 {
                return true;
            }
        }
    }

    fn read_dollar_quote(&mut self) -> Option<Vec<u16>> {
        let start = self.pos;
        if self.read() == 36 {
            let first = self.read();
            if first == 36 {
                return Some(units("$$"));
            }
            if self.rules.chars.letter.contains(first) || first == 95 {
                let mut name = vec![36, first as u16];
                loop {
                    let c = self.read();
                    if c == EOF {
                        break;
                    }
                    name.push(c as u16);
                    if c == 36 {
                        return Some(name);
                    }
                    if !self.rules.chars.letter_or_digit(c) && c != 95 {
                        break;
                    }
                }
            }
        }
        self.pos = start;
        None
    }

    /// With default preferences a named quote is a block marker and `$$` too, except in the
    /// partition scan: there everything up to the closing quote is one literal.
    fn dollar_quote(&mut self, partition: bool) -> Option<Token> {
        let start = self.pos;
        let quote = self.read_dollar_quote()?;
        if !partition {
            return Some(Token::BlockToggle);
        }
        let mut c = self.read();
        while c != EOF {
            if c == 36 {
                self.unread();
                let before = self.pos;
                match self.read_dollar_quote() {
                    Some(end) if end == quote => return Some(Token::String),
                    // It may be followed by the real closing quote.
                    Some(_) => self.unread(),
                    None => {
                        self.pos = before + 1;
                    }
                }
            }
            c = self.read();
        }
        self.pos = start;
        None
    }

    fn escape_string(&mut self) -> Option<Token> {
        let start = self.pos;
        let first = self.read();
        if first != i32::from(b'e') && first != i32::from(b'E') {
            self.unread();
            return None;
        }
        self.unread();
        if self.column() > 0 {
            let previous = self.peek_previous();
            if self.rules.chars.letter_or_digit(previous) || previous == 95 {
                return None;
            }
        }
        let e = self.read();
        if e != i32::from(b'e') && e != i32::from(b'E') {
            self.unread();
            return None;
        }
        if self.read() != 39 {
            self.pos -= 2;
            return None;
        }
        loop {
            let mut c = self.read();
            if c == 92 {
                c = self.read();
            } else if c == 39 {
                c = self.read();
                if c != 39 && c != EOF {
                    self.unread();
                    return Some(Token::String);
                }
            }
            if c == EOF {
                break;
            }
        }
        self.pos = start;
        None
    }

    fn script_variable(&mut self) -> Option<Token> {
        let start = self.pos;
        let braces = match self.read() {
            36 => {
                let mut c = self.read();
                if c == i32::from(b'P') {
                    c = self.read();
                    if c == i32::from(b'!') {
                        c = self.read();
                    }
                }
                (c == 123).then_some(1)
            }
            123 => (self.read() == 123).then_some(2),
            _ => None,
        }?;
        let mut length = 0;
        let mut c = self.read();
        while c != 125 && c != EOF && !self.rules.chars.whitespace.contains(c) {
            length += 1;
            c = self.read();
        }
        if length > 0 && c == 125 && (braces == 1 || self.read() == 125) {
            return Some(Token::Parameter);
        }
        self.pos = start;
        None
    }

    fn identifier_quote(&self, c: i32, open: bool, close: bool) -> bool {
        c == 34
            || self
                .rules
                .profile
                .identifier_quotes
                .iter()
                .any(|[o, e]| (open && is_unit(o, c)) || (close && is_unit(e, c)))
    }

    fn parameter(&mut self, prefix: u16) -> Option<Token> {
        // The anonymous parameter mark is '?', the default preference.
        const MARK: i32 = 63;
        let java_part = &self.rules.chars.java_part;
        let prefix = i32::from(prefix);
        let previous = self.peek_previous();
        if java_part.contains(previous)
            || previous == prefix
            || previous == MARK
            || previous == 92
            || previous == 47
            || (previous == 91 && prefix == 58)
        {
            return None;
        }
        let mut c = self.read();
        if c == EOF || (c != MARK && c != prefix) {
            return None;
        }
        let mut buffer = vec![c];
        c = self.read();
        if self.identifier_quote(c, true, false) {
            loop {
                buffer.push(c);
                c = self.read();
                if self.identifier_quote(c, false, true) {
                    buffer.push(c);
                    // One character past the quote is read, and unread below.
                    self.read();
                    break;
                }
                if c == EOF {
                    break;
                }
            }
        } else {
            while c != EOF && java_part.contains(c) {
                buffer.push(c);
                c = self.read();
            }
        }
        self.unread();

        if self.rules.anonymous_parameters && buffer == [MARK] {
            return Some(Token::Parameter);
        }
        if buffer[0] == prefix && buffer.len() > 1 {
            let quoted = self.identifier_quote(buffer[1], true, false)
                && self.identifier_quote(buffer[buffer.len() - 1], false, true)
                && buffer.len() > 3;
            if quoted || buffer[1..].iter().all(|&c| java_part.contains(c)) {
                return Some(Token::Parameter);
            }
        }
        None
    }

    fn number(&mut self) -> Option<Token> {
        // `CommonUtils.isDigit`: ASCII only.
        let is_digit =
            |c: i32, radix: u32| u8::try_from(c).is_ok_and(|c| (c as char).is_digit(radix));
        let start = self.pos;
        let mut c = self.read();
        if !is_digit(c, 10) {
            return None;
        }
        let mut radix = 10;
        let mut seen_point = false;
        let mut seen_exponent = false;
        if c == 48 {
            let next = self.read();
            if next == i32::from(b'x') || next == i32::from(b'X') {
                if !is_digit(self.text_at(self.pos), 16) {
                    self.pos = start;
                    return None;
                }
                self.pos += 1;
                radix = 16;
                c = 48;
            } else {
                self.unread();
            }
        }
        loop {
            if radix == 10 && c == 46 {
                if seen_point {
                    break;
                }
                c = self.read();
                if !(48..=57).contains(&c) {
                    break;
                }
                seen_point = true;
                continue;
            }
            if radix == 10 && (c == i32::from(b'e') || c == i32::from(b'E')) {
                if seen_exponent {
                    break;
                }
                c = self.read();
                if c == i32::from(b'+') || c == i32::from(b'-') {
                    c = self.read();
                }
                if !(48..=57).contains(&c) {
                    break;
                }
                seen_exponent = true;
                continue;
            }
            if !is_digit(c, radix) {
                self.unread();
                return Some(Token::Number);
            }
            c = self.read();
        }
        self.pos = start;
        None
    }

    fn text_at(&self, pos: isize) -> i32 {
        if pos >= 0 && pos < self.end {
            i32::from(self.text[pos as usize])
        } else {
            EOF
        }
    }

    /// `SQLDelimiterRule`: matches the delimiters character by character, all at once.
    fn delimiter(&mut self, delimiters: &[Vec<u16>]) -> bool {
        let longest = delimiters.iter().map(Vec::len).max().unwrap_or(0);
        let mut buffer = vec![0; longest];
        let mut i = 0;
        loop {
            let c = self.read();
            let mut matches = false;
            if c != EOF {
                let c = upper(c);
                for delimiter in delimiters {
                    if i < delimiter.len() && i32::from(delimiter[i]) == c {
                        buffer[i] = c as u16;
                        if i == delimiter.len() - 1 && buffer.starts_with(delimiter) {
                            if self.rules.chars.letter_or_digit(c) {
                                let next = self.read();
                                self.unread();
                                if self.rules.chars.unicode_part.contains(next) {
                                    continue;
                                }
                            }
                            return true;
                        }
                        matches = true;
                        break;
                    }
                }
            }
            if !matches {
                for _ in 0..=i {
                    self.unread();
                }
                return false;
            }
            i += 1;
        }
    }

    fn batch(&mut self, delimiters: &[Vec<u16>], go: bool) -> Option<Token> {
        let start = self.pos;
        if !self.delimiter(delimiters) {
            return None;
        }
        if go {
            // "GO 5" repeats the batch; "GO 0" is not a delimiter suffix.
            let suffix = self.pos;
            let mut c = self.read();
            while self.inline_whitespace(c) {
                c = self.read();
            }
            let mut positive = false;
            while self.rules.chars.digit.contains(c) {
                positive |= c != 48;
                c = self.read();
            }
            if positive {
                self.unread();
            } else {
                self.pos = suffix;
            }
        }
        let end = self.pos;
        let valid = self.valid_line_ending();
        self.pos = start;
        if !valid || !self.only_whitespace_before_on_line() {
            return None;
        }
        self.pos = end;
        Some(Token::Delimiter { batch: true })
    }

    fn inline_whitespace(&self, c: i32) -> bool {
        c != 13 && c != 10 && self.rules.chars.whitespace.contains(c)
    }

    fn valid_line_ending(&mut self) -> bool {
        let mut c = self.read();
        while self.inline_whitespace(c) {
            c = self.read();
        }
        let at_line_end =
            self.end as usize >= self.text.len() || matches!(self.text[self.end as usize], 10 | 13);
        if c == 13 || c == 10 || (c == EOF && at_line_end) {
            return true;
        }
        self.unread();
        let comment = self.pos;
        let rules = self.rules;
        for rule in &rules.rules {
            if matches!(rule, Rule::Pattern(p) if p.token == Token::Comment && p.breaks_on_eol) {
                if self.apply(rule).is_some() {
                    return true;
                }
                self.pos = comment;
            }
        }
        false
    }

    fn delimiter_set(&mut self, word: &[u16]) -> Option<Token> {
        if self.pos > 0 {
            let previous = self.peek_previous();
            if previous != EOF && previous != 13 && previous != 10 {
                return None;
            }
        }
        for &expected in word {
            if upper(self.read()) != i32::from(expected) {
                return None;
            }
        }
        let mut buffer: Vec<u16> = Vec::new();
        let mut length = 0;
        let mut c = self.read();
        if c == EOF || c == 10 || c == 13 {
            self.unread();
        } else {
            if !self.rules.chars.whitespace.contains(c) {
                return None;
            }
            loop {
                c = self.read();
                if c == EOF || c == 10 || c == 13 {
                    break;
                }
                if length == 0 && !buffer.is_empty() && self.rules.chars.whitespace.contains(c) {
                    length = buffer.len();
                }
                buffer.push(c as u16);
            }
            self.unread();
        }
        if self.eval {
            if length > 0 {
                buffer.truncate(length);
            }
            self.change_delimiter(java_trim(&buffer));
        }
        Some(Token::SetDelimiter)
    }

    fn change_delimiter(&mut self, mut new: &[u16]) {
        if new.is_empty() {
            self.delimiters = self.rules.delimiters.clone();
            return;
        }
        for old in &self.delimiters {
            if new == old.as_slice() {
                return;
            }
            // The old delimiter ends the command itself, unless it is part of the new one.
            if new.ends_with(old) {
                if new.len() > old.len() && old.first() == Some(&new[new.len() - old.len() - 1]) {
                    continue;
                }
                new = java_trim(&new[..new.len() - old.len()]);
            }
        }
        let upper_case = String::from_utf16_lossy(new).to_uppercase();
        self.delimiters = vec![units(&upper_case)];
    }

    fn multi_word(&mut self, parts: &[Vec<u16>]) -> Option<Token> {
        let chars = self.rules.chars;
        let mut c = self.read();
        'parts: for (index, part) in parts.iter().enumerate() {
            if c == EOF || !chars.unicode_start.contains(c) {
                break;
            }
            for &expected in part {
                if c == EOF || !chars.unicode_part.contains(c) || upper(expected.into()) != upper(c)
                {
                    break 'parts;
                }
                c = self.read();
            }
            if index == parts.len() - 1 && !chars.unicode_part.contains(c) {
                self.unread();
                return Some(Token::Keyword);
            }
            if c == EOF || !chars.whitespace.contains(c) {
                break;
            }
            while c != EOF && chars.whitespace.contains(c) {
                c = self.read();
            }
        }
        None
    }

    fn word(&mut self) -> Option<Token> {
        let profile = self.rules.profile;
        let mut c = self.read();
        if c == EOF || !profile.word_start.contains(c) {
            return None;
        }
        let mut buffer = Vec::new();
        loop {
            let previous = c;
            buffer.push(c as u16);
            c = self.read();
            if c == EOF || !self.word_part(c, previous, &mut buffer) {
                break;
            }
        }
        self.unread();

        let word = String::from_utf16_lossy(&buffer).to_lowercase();
        let token = self.rules.words.get(&word).copied();
        if self.rules.functions.contains(&word) {
            let mut length = 0;
            while c != EOF && self.rules.chars.whitespace.contains(c) {
                c = self.read();
                length += 1;
            }
            self.pos -= length;
            if c == 40 || token.is_none() {
                return Some(Token::Function);
            }
        }
        Some(token.unwrap_or(Token::Other))
    }

    fn word_part(&mut self, c: i32, previous: i32, buffer: &mut Vec<u16>) -> bool {
        if !self.rules.profile.word_part.contains(c) && c != 36 {
            return false;
        }
        if c == 36 && previous == 36 {
            // The first of the two dollars is not part of the word either.
            self.unread();
            buffer.pop();
            return false;
        }
        for i in 0..self.delimiters.len() {
            let first = self.delimiters[i].first().copied().map_or(EOF, i32::from);
            if self.rules.chars.letter.contains(c) || c != first {
                continue;
            }
            let length = self.delimiters[i].len();
            if length == 1 {
                return false;
            }
            let mut read = 0;
            let mut matches = true;
            for j in 1..length {
                let next = self.read();
                read += 1;
                if next == EOF {
                    break;
                }
                if next != i32::from(self.delimiters[i][j]) {
                    matches = false;
                    break;
                }
            }
            self.pos -= read;
            if matches {
                return false;
            }
        }
        true
    }

    fn tsql_variable(&mut self) -> Option<Token> {
        let part = &self.rules.profile.identifier_part;
        if part.contains(self.peek_previous()) {
            return None;
        }
        let mut read = 1;
        if self.read() == i32::from(b'@') {
            loop {
                let c = self.read();
                read += 1;
                if !part.contains(c) {
                    break;
                }
            }
            if read > 2 {
                self.unread();
                return Some(Token::Variable);
            }
        }
        None
    }
}

fn is_unit(text: &str, c: i32) -> bool {
    let mut units = text.encode_utf16();
    units.next().map(i32::from) == Some(c) && units.next().is_none()
}

/// `String.trim`: drops characters up to U+0020.
pub(crate) fn java_trim(mut text: &[u16]) -> &[u16] {
    while text.first().is_some_and(|&c| c <= 32) {
        text = &text[1..];
    }
    while text.last().is_some_and(|&c| c <= 32) {
        text = &text[..text.len() - 1];
    }
    text
}
