//! A port of `SQLScriptParser`: statement boundaries, the statement at the cursor and parameters.

use crate::scanner::{Rules, Scanner, Token, java_trim, upper};
use crate::{Element, Kind, Parameter};

struct Block {
    header: bool,
    /// The text that closes a block opened by a toggle such as `$tag$`.
    toggle: Option<Vec<u16>>,
    begin: Vec<u16>,
}

impl Block {
    fn new(header: bool) -> Self {
        Block {
            header,
            toggle: None,
            begin: Vec::new(),
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Mode {
    pub script: bool,
    pub keep_delimiters: bool,
    pub batch_elements: bool,
    pub blank_lines: bool,
    pub line_feed_delimiter: bool,
}

fn equals_ignore_case(text: &[u16], word: &str) -> bool {
    text.len() == word.len()
        && text
            .iter()
            .zip(word.bytes())
            .all(|(&c, w)| upper(c.into()) == i32::from(w.to_ascii_uppercase()))
}

fn contains_ignore_case(words: &[String], text: &[u16]) -> bool {
    words.iter().any(|word| equals_ignore_case(text, word))
}

fn line_feeds(text: &[u16]) -> usize {
    text.iter().filter(|&&c| c == 10).count()
}

/// `SQLUtils.fixLineFeeds`: a lone `\r` gets a `\n` after it.
fn fix_line_feeds(text: &[u16]) -> Vec<u16> {
    let mut fixed = Vec::with_capacity(text.len());
    for (i, &c) in text.iter().enumerate() {
        fixed.push(c);
        let part_of_pair = (i > 0 && text[i - 1] == 10) || text.get(i + 1).is_none_or(|&n| n == 10);
        if c == 13 && !part_of_pair {
            fixed.push(10);
        }
    }
    fixed
}

fn needs_delimiter_after_block(rules: &Rules, first: Option<&[u16]>, last: Option<&[u16]>) -> bool {
    let profile = rules.profile;
    let Some(first) = first else {
        return false;
    };
    // SQL Server needs a delimiter after MERGE.
    if last.is_some() && contains_ignore_case(&profile.needs_delimiter, first) {
        return true;
    }
    if !profile.delimiter_after_block || !last.is_some_and(|l| equals_ignore_case(l, "END")) {
        return false;
    }
    let first = String::from_utf16_lossy(first).to_ascii_uppercase();
    profile.blocks.iter().any(|block| block[0] == first)
        || profile.block_headers.contains(&first)
        || profile.ddl.contains(&first)
}

/// Finds one element in `start..end`: the one that ends at or after `current`.
pub(crate) fn parse_query(
    scanner: &mut Scanner,
    rules: &Rules,
    mode: Mode,
    start: usize,
    end: usize,
    current: isize,
) -> Option<Element> {
    let text = scanner.text;
    let chars = rules.chars;
    if end <= start || end - start > text.len() || start > text.len() {
        return None;
    }
    let profile = rules.profile;
    scanner.set_range(start, end - start);
    scanner.unterminated = None;

    let mut statement_start = start;
    let mut has_valuable_tokens = false;
    let mut blocks: Vec<Block> = Vec::new();
    let mut has_blocks = false;
    let mut last_token_line_feeds = 0;
    let mut previous = Token::Other;
    let mut first_keyword: Option<&[u16]> = None;
    let mut last_keyword: Option<&[u16]> = None;
    let mut closed_case = false;
    // A token that was not looked at yet. A delimiter inside a block leaves it set, so that the
    // next comment or space is still treated as part of the block.
    let mut captured = false;
    loop {
        let token = scanner.next_token();
        // Set only by a command token and forgotten at the next token, as in Java.
        let mut is_control = false;
        // The token offset of the scanner is where the token started, the length stops at the range.
        let token_end = scanner.offset().max(scanner.token_start());
        let mut token_offset = scanner.token_start();
        let token_length = token_end - token_offset;
        let word = &text[token_offset.min(text.len())..token_end.min(text.len())];
        let whitespace = token == Token::Whitespace;
        let mut kind = token;
        if token_length > 0 && !whitespace && token != Token::Comment {
            captured = true;
        }

        let mut is_delimiter = matches!(kind, Token::Delimiter { .. })
            || (mode.line_feed_delimiter && whitespace && word.contains(&10));
        let mut delimiter_text: &[u16] = &[];
        if is_delimiter {
            delimiter_text = word;
        } else if mode.blank_lines && whitespace && token_length > 1 {
            is_delimiter = last_token_line_feeds + line_feeds(word) >= 2;
        }
        last_token_line_feeds = 0;
        if token_length == 1 {
            match word[0] {
                40 | 123 | 91 => blocks.push(Block::new(false)),
                41 | 125 | 93 => {
                    blocks.pop();
                }
                _ => {}
            }
        }
        // "END CASE" and "END LOOP" are one block end, not an end and a new begin.
        if kind == Token::BlockBegin && previous == Token::BlockEnd {
            kind = Token::Other;
        }
        // "BEGIN;" starts a transaction, not a block.
        if matches!(kind, Token::Delimiter { .. }) && previous == Token::BlockBegin {
            blocks.pop();
        }
        if profile.strip_comments_before_blocks
            && kind == Token::BlockHeader
            && previous == Token::Comment
        {
            statement_start = token_offset;
        }
        match kind {
            Token::BlockHeader => {
                blocks.push(Block::new(true));
                has_blocks = true;
            }
            Token::BlockToggle => {
                if blocks
                    .last()
                    .is_some_and(|b| b.toggle.as_deref() == Some(word))
                {
                    blocks.pop();
                } else {
                    let mut block = Block::new(false);
                    block.toggle = Some(word.to_vec());
                    blocks.push(block);
                    has_blocks = true;
                }
            }
            Token::BlockBegin => {
                // "DECLARE ... BEGIN ... END" is one block unless a word such as AS precedes BEGIN.
                if blocks.last().is_some_and(|b| b.header)
                    && !last_keyword
                        .is_some_and(|k| contains_ignore_case(&profile.inner_block_prefixes, k))
                {
                    blocks.pop();
                }
                let mut block = Block::new(false);
                block.begin = word.to_vec();
                blocks.push(block);
                has_blocks = true;
            }
            Token::BlockEnd => {
                if let Some(block) = blocks.last()
                    && block.toggle.is_none()
                {
                    // The END of a CASE expression does not end a statement block.
                    closed_case |= equals_ignore_case(&block.begin, "CASE");
                    blocks.pop();
                }
            }
            _ if is_delimiter && !blocks.is_empty() => {
                if !whitespace && token != Token::Eof {
                    previous = kind;
                }
                continue;
            }
            Token::SetDelimiter | Token::Control { .. } => {
                is_delimiter = true;
                // A command after a statement without a delimiter ends that statement.
                let cursor_inside =
                    current >= token_offset as isize && current <= token_end as isize;
                if !has_valuable_tokens || cursor_inside {
                    is_control = true;
                }
            }
            Token::Comment if token_length >= 2 => {
                last_token_line_feeds = line_feeds(&text[token_end - 2..token_end]);
            }
            _ => {}
        }

        if token_length > 0 && !whitespace {
            let keyword = match kind {
                Token::BlockEnd => !closed_case,
                Token::BlockBegin | Token::BlockToggle | Token::BlockHeader | Token::Keyword => {
                    true
                }
                // A block begin that was ignored after a block end.
                Token::Other => token == Token::BlockBegin,
                _ => false,
            };
            if keyword {
                last_keyword = Some(word);
                first_keyword = first_keyword.or(last_keyword);
            }
        }
        closed_case = false;

        // `true` is where Java says `continue`.
        let skip_rest = 'element: {
            // Nothing ends inside a block.
            if captured && token != Token::Eof {
                captured = false;
                if !blocks.is_empty() {
                    break 'element true;
                }
            }
            let cursor_inside = current >= token_offset as isize && current < token_end as isize;
            let batch = token == (Token::Delimiter { batch: true });
            if mode.batch_elements && batch && !has_valuable_tokens {
                return Some(Element::new(
                    Kind::BatchDelimiter,
                    word,
                    token_offset,
                    token_length,
                ));
            }
            if is_control
                && (((mode.script || cursor_inside) && !has_valuable_tokens)
                    || token == Token::Eof
                    || (is_delimiter && token_end as isize >= current))
            {
                if let Some(element) = control(rules, kind, word, token_offset, token_length) {
                    return Some(element);
                }
                is_control = false;
            }
            if has_valuable_tokens
                && (token == Token::Eof
                    || (is_delimiter && token_end as isize >= current)
                    || token_offset > end)
            {
                token_offset = token_offset.min(end).min(text.len());
                while statement_start < token_offset
                    && chars.whitespace.contains(text[statement_start].into())
                {
                    statement_start += 1;
                }
                if token_offset == statement_start {
                    if token == Token::Eof {
                        return None;
                    }
                    statement_start = token_end;
                    break 'element true;
                }
                if statement_start > token_offset {
                    return None;
                }
                let mut query = fix_line_feeds(&text[statement_start..token_offset]);
                let is_delimiter_token = matches!(kind, Token::Delimiter { .. });
                if is_delimiter
                    && (mode.keep_delimiters
                        || (has_blocks && profile.delimiter_after_query)
                        || needs_delimiter_after_block(rules, first_keyword, last_keyword))
                    && delimiter_text == [u16::from(b';')]
                {
                    query.push(u16::from(b';'));
                }
                let query_end = if is_delimiter_token && !(mode.batch_elements && batch) {
                    token_end
                } else {
                    token_offset
                };
                let mut element = Element::new(
                    Kind::Query {
                        ends_with_delimiter: is_delimiter_token,
                        parameters: Vec::new(),
                    },
                    &query,
                    statement_start,
                    query_end - statement_start,
                );
                element.complete =
                    blocks.is_empty() && scanner.unterminated.is_none_or(|at| at < statement_start);
                return Some(element);
            }
            false
        };
        if !skip_rest {
            if is_delimiter {
                statement_start = token_end;
                first_keyword = None;
                has_blocks = false;
                has_valuable_tokens = false;
            }
            if token == Token::Eof {
                return None;
            }
            if !has_valuable_tokens && !whitespace && !is_control && !is_delimiter {
                has_valuable_tokens = kind != Token::Comment || profile.comment_query;
            }
        }
        if !whitespace && token != Token::Eof {
            previous = kind;
        }
    }
}

/// A control command, if the word after the prefix names a known one.
fn control(
    rules: &Rules,
    token: Token,
    word: &[u16],
    offset: usize,
    length: usize,
) -> Option<Element> {
    const PREFIX: u16 = b'@' as u16;
    let text = java_trim(word);
    let mut rest = text;
    if rest.starts_with(&[PREFIX, PREFIX]) {
        // Java fails on a lone "@@"; nothing shorter than both prefixes is a command anyway.
        rest = rest
            .get(2..rest.len().saturating_sub(2))
            .unwrap_or_default();
    } else if rest.first() == Some(&PREFIX) {
        rest = &rest[1..];
    }
    let split = rest
        .iter()
        .position(|&c| !rules.chars.letter_or_digit(c.into()));
    let command = &rest[..split.unwrap_or(rest.len())];
    let parameter = split.map(|at| String::from_utf16_lossy(java_trim(&rest[at + 1..])));
    let command = String::from_utf16_lossy(command);
    let id = match token {
        Token::Control { mysql_source: true } => "mysql.source",
        _ => &command,
    };
    let known = token == Token::SetDelimiter || rules.profile.commands.iter().any(|c| c == id);
    known.then(|| Element::new(Kind::Control { command, parameter }, text, offset, length))
}

/// `${name}`, `$P{name}`, `$P!{name}` and `{{name}}` anywhere in the text, comments included.
fn variable_at(text: &[u16], at: usize) -> Option<(usize, usize, usize)> {
    let is = |i: usize, c: u8| text.get(i) == Some(&u16::from(c));
    let name_from = |mut i: usize| {
        while text.get(i).is_some_and(|&c| {
            u8::try_from(c).is_ok_and(|c| c.is_ascii_alphanumeric() || b"_.\"".contains(&c))
        }) {
            i += 1;
        }
        i
    };
    if is(at, b'$') {
        let mut i = at + 1;
        if is(i, b'P') || is(i, b'p') {
            i += 1;
            if is(i, b'!') {
                i += 1;
            }
        }
        let end = name_from(i + 1);
        (is(i, b'{') && end > i + 1 && is(end, b'}')).then_some((i + 1, end, end + 1))
    } else {
        let end = name_from(at + 2);
        (is(at, b'{') && is(at + 1, b'{') && end > at + 2 && is(end, b'}') && is(end + 1, b'}'))
            .then_some((at + 2, end, end + 2))
    }
}

fn strip_variable(name: &str) -> &str {
    for (open, close) in [("$P{", "}"), ("$P!{", "}"), ("${", "}"), ("{{", "}}")] {
        if let Some(inner) = name.strip_prefix(open).and_then(|n| n.strip_suffix(close)) {
            return inner;
        }
    }
    name
}

/// `DefaultSQLQueryParameterParser` with default preferences. Offsets are relative to the query.
pub(crate) fn parse_parameters(
    scanner: &mut Scanner,
    rules: &Rules,
    anonymous_enabled: bool,
    offset: usize,
    length: usize,
) -> Vec<Parameter> {
    let text = scanner.text;
    let profile = rules.profile;
    let length = length.min(text.len() - offset);
    let mut parameters: Vec<Parameter> = Vec::new();
    let mut first_keyword = true;
    let (mut ddl, mut execute, mut dollar_quote) = (false, false, false);
    scanner.set_range(offset, length);
    loop {
        let token = scanner.next_token();
        let token_offset = scanner.token_start();
        if token == Token::Eof || token_offset > offset + length {
            break;
        }
        if token == Token::Whitespace || token == Token::Comment {
            continue;
        }
        let word = &text[token_offset..scanner.offset().max(token_offset)];
        if first_keyword {
            ddl = contains_ignore_case(&profile.ddl, word);
            execute = !ddl && contains_ignore_case(&profile.execute, word);
            first_keyword = false;
        }
        if token == Token::BlockToggle {
            dollar_quote = !dollar_quote;
        }
        if token != Token::Parameter || word.is_empty() {
            continue;
        }
        let name = String::from_utf16_lossy(word);
        let anonymous = name == "?";
        let skipped = if anonymous {
            !anonymous_enabled || ddl || dollar_quote || execute
        } else {
            ddl || dollar_quote
        };
        if skipped {
            continue;
        }
        let mut prepared = strip_variable(&name);
        if !anonymous && prepared == name {
            for prefix in &profile.parameter_prefixes {
                if let Some(rest) = name.strip_prefix(prefix.as_str()) {
                    prepared = rest;
                    break;
                }
            }
        }
        parameters.push(Parameter {
            name: prepared.to_string(),
            offset: token_offset - offset,
            length: word.len(),
            ordinal: parameters.len(),
        });
    }

    let query = &text[offset..offset + length];
    let mut at = 0;
    while at < query.len() {
        let Some((name_start, name_end, end)) = variable_at(query, at) else {
            at += 1;
            continue;
        };
        if !parameters.iter().any(|p| p.offset == at) {
            let ordinal = parameters.iter().filter(|p| p.offset < at).count();
            parameters.insert(
                ordinal,
                Parameter {
                    name: String::from_utf16_lossy(&query[name_start..name_end]),
                    offset: at,
                    length: end - at,
                    ordinal,
                },
            );
        }
        at = end;
    }
    parameters
}

/// Lines as `org.eclipse.jface.text.Document` counts them.
struct Lines<'a> {
    text: &'a [u16],
    /// Start and length without the line break.
    lines: Vec<(usize, usize)>,
}

impl<'a> Lines<'a> {
    fn new(text: &'a [u16]) -> Self {
        let mut lines = Vec::new();
        let mut start = 0;
        let mut i = 0;
        while i < text.len() {
            if text[i] == 10 || text[i] == 13 {
                lines.push((start, i - start));
                i += if text[i] == 13 && text.get(i + 1) == Some(&10) {
                    2
                } else {
                    1
                };
                start = i;
            } else {
                i += 1;
            }
        }
        lines.push((start, text.len() - start));
        Lines { text, lines }
    }

    fn line_of(&self, offset: usize) -> usize {
        self.lines.partition_point(|&(start, _)| start <= offset) - 1
    }

    fn get(&self, line: usize) -> &'a [u16] {
        let (start, length) = self.lines[line];
        &self.text[start..start + length]
    }

    fn is_empty(&self, line: usize) -> bool {
        java_trim(self.get(line)).is_empty()
    }
}

/// `extractQueryAtPosImpl`: the statement the editor would run with the cursor at `position`.
pub(crate) fn query_at(
    rules: &Rules,
    text: &[u16],
    mode: Mode,
    position: usize,
) -> Option<Element> {
    let chars = rules.chars;
    if text.is_empty() || position > text.len() {
        return None;
    }
    let partitions = Scanner::partitions(rules, text);
    let partition = |at: usize| {
        let next = partitions.partition_point(|p| p.0 <= at);
        next.checked_sub(1)
            .map(|i| partitions[i])
            .filter(|p| at < p.1)
    };
    // A single-line comment is a partition of the rule that stops at the end of a line.
    let line_comment = |at: usize| partition(at).is_some_and(|p| p.2 == Token::Comment && !p.3);
    let block_comment = |at: usize| partition(at).is_some_and(|p| p.2 == Token::Comment && p.3);
    let is_default = |at: usize| partition(at).is_none();
    let skip_comments_back = |mut at: isize, limit: usize| {
        while at >= limit as isize {
            if let Some(p) = partition(at as usize)
                && p.2 == Token::Comment
            {
                at = p.0 as isize - 1;
                continue;
            }
            if chars.letter.contains(text[at as usize].into()) {
                return Some(at as usize);
            }
            at -= 1;
        }
        None
    };

    let lines = Lines::new(text);
    let mut position = position;
    let cursor_line = lines.line_of(position);
    let (line_start, line_length) = lines.lines[cursor_line];
    let line_end = line_start + line_length;
    let mut in_tail_comment = line_comment(position);
    if !in_tail_comment
        && position >= line_end
        && lines
            .lines
            .get(cursor_line + 1)
            .is_none_or(|next| position < next.0)
    {
        // Java reads the partition at -1 for an empty first line and gives up.
        // An empty first line has no offset before its end: Java reads the default partition there.
        in_tail_comment = line_end.checked_sub(1).is_some_and(line_comment);
    }
    if in_tail_comment {
        let observable = position as isize - isize::from(position >= text.len());
        if let Some(letter) = skip_comments_back(observable, line_start) {
            position = letter;
        }
    }
    while position < text.len() && block_comment(position) {
        position += 1;
    }

    let last = if position >= text.len() {
        text.len() - 1
    } else {
        position
    };
    let mut current_line = lines.line_of(position);
    if mode.blank_lines && lines.is_empty(current_line) {
        if current_line == 0 {
            return None;
        }
        current_line -= 1;
        if lines.is_empty(current_line) {
            return None;
        }
    }

    let visible = |range: std::ops::RangeInclusive<usize>| {
        !range.is_empty()
            && range
                .into_iter()
                .any(|i| !chars.whitespace.contains(text[i].into()))
    };
    let mut start = 0;
    if !mode.line_feed_delimiter {
        let mut first_line = current_line;
        while first_line > 0 {
            if mode.blank_lines
                && lines.is_empty(first_line)
                && is_default(lines.lines[first_line].0)
            {
                break;
            }
            if current_line == first_line {
                for delimiter in &rules.statement_delimiters {
                    if delimiter
                        .first()
                        .is_none_or(|&c| chars.letter_or_digit(c.into()))
                    {
                        continue;
                    }
                    let Some(found) = find(lines.get(first_line), delimiter) else {
                        continue;
                    };
                    let after = lines.lines[first_line].0 + found + delimiter.len();
                    if is_default(after)
                        && position > start
                        && text.len() > after
                        && visible(after..=last)
                    {
                        start = after;
                        break;
                    }
                }
            }
            first_line -= 1;
        }
        if start == 0 {
            start = lines.lines[first_line].0;
        }
    }

    let (region, region_length) = lines.lines[current_line];
    let mut current = position as isize;
    if mode.line_feed_delimiter {
        start = region;
        current = region as isize;
    } else if region_length > 0 && position >= region {
        let head = &text[region..position];
        for delimiter in &rules.statement_delimiters {
            let Some(index) = head
                .windows(delimiter.len().max(1))
                .rposition(|w| w == delimiter.as_slice())
            else {
                continue;
            };
            let after = region + index + delimiter.len();
            // The cursor right behind a delimiter still belongs to the statement before it.
            if text[after.min(position)..position]
                .iter()
                .all(|&c| chars.whitespace.contains(c.into()))
            {
                current = (region + index) as isize - 1;
                break;
            }
        }
    }
    let mut scanner = Scanner::new(rules, text);
    let mode = Mode {
        script: false,
        keep_delimiters: false,
        batch_elements: false,
        ..mode
    };
    parse_query(&mut scanner, rules, mode, start, text.len(), current)
}

fn find(text: &[u16], pattern: &[u16]) -> Option<usize> {
    text.windows(pattern.len().max(1))
        .position(|w| w == pattern)
}
