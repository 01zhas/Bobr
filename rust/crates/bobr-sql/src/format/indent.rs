//! Line breaks and indents (`IndentFormatter`). The branches follow the Java class one to one.

use super::gap::GapList;
use super::tokens::{Kind, Token};

const JOIN_BEGIN: [&str; 8] = [
    "LEFT", "RIGHT", "INNER", "OUTER", "FULL", "CROSS", "NATURAL", "JOIN",
];

/// One open bracket.
struct Bracket {
    indent: i32,
    function: bool,
    condition: bool,
    constraint: bool,
}

pub(super) struct Rules<'a> {
    pub indent: &'a str,
    pub comma_first: bool,
    pub break_before_close_bracket: bool,
    pub compact: bool,
    pub line_comments: &'a [String],
    pub block_comment_start: Option<&'a str>,
    pub block_headers: &'a [String],
    pub blocks: &'a [[String; 2]],
    pub redefiner: Option<String>,
    pub is_function: &'a dyn Fn(&str) -> bool,
    pub is_identifier: &'a dyn Fn(&str) -> bool,
}

pub(super) struct Indenter<'a> {
    rules: Rules<'a>,
    delimiters: Vec<String>,
    tokens: GapList<Token>,
    indent: i32,
    brackets: Vec<Bracket>,
    /// How many of the open brackets belong to a function; inside one nothing breaks.
    functions: usize,
    between: bool,
    first_condition_in_brackets: bool,
    /// The id of the first `WHERE`, `ON` or `HAVING`: a bracket after it holds a condition.
    first_condition: usize,
}

fn is(text: &str, word: &str) -> bool {
    text.eq_ignore_ascii_case(word)
}

impl<'a> Indenter<'a> {
    pub fn new(rules: Rules<'a>, delimiters: Vec<String>, tokens: GapList<Token>) -> Self {
        let first_condition = (0..tokens.len())
            .map(|i| &tokens[i])
            .find(|t| {
                t.kind == Kind::Keyword && ["WHERE", "ON", "HAVING"].iter().any(|w| is(&t.text, w))
            })
            .map_or(usize::MAX, |t| t.id);
        Indenter {
            rules,
            delimiters,
            tokens,
            indent: 0,
            brackets: Vec::new(),
            functions: 0,
            between: false,
            first_condition_in_brackets: false,
            first_condition,
        }
    }

    fn is_delimiter(&self, upper: &str) -> bool {
        self.delimiters.iter().any(|d| d == upper)
    }

    pub fn run(mut self) -> GapList<Token> {
        // The token before the current one, found again by its id after insertions.
        let mut previous: Option<usize> = None;
        let mut index = 0;
        while index < self.tokens.len() {
            let token = &self.tokens[index];
            let (kind, id) = (token.kind, token.id);
            let upper = token.text.to_uppercase();
            let at = index;
            index = match kind {
                Kind::Symbol => self.symbol(&upper, at, previous),
                Kind::Keyword => self.keyword(&upper, at),
                Kind::Comment => self.comment(at),
                Kind::Command => self.command(at),
                Kind::Space | Kind::Name | Kind::Value | Kind::Unknown => {
                    let mut next = at;
                    if kind == Kind::Space && self.space(at) {
                        next -= 1;
                    }
                    if self.is_delimiter(&upper) {
                        self.indent = 0;
                        next += self.newline(at + 1, 0);
                    }
                    next
                }
            };
            previous = Some(id);
            index += 1;
        }
        self.tokens
    }

    /// The text of the token with this id, which is at most a few positions before `index`.
    fn text_of(&self, id: Option<usize>, index: usize) -> String {
        match id {
            None => " ".to_owned(),
            Some(id) => (0..index)
                .rev()
                .map(|i| &self.tokens[i])
                .find(|t| t.id == id)
                .map_or_else(|| " ".to_owned(), |t| t.text.clone()),
        }
    }

    fn symbol(&mut self, symbol: &str, index: usize, previous: Option<usize>) -> usize {
        let mut result = index;
        match symbol {
            "(" => {
                let constraint = self.is_constraint_bracket(index);
                let before = self.text_of(previous, index);
                let function =
                    (self.rules.is_function)(&before) || (self.rules.is_identifier)(&before);
                self.brackets.push(Bracket {
                    indent: self.indent,
                    function,
                    condition: self.first_condition < self.tokens[index].id,
                    constraint,
                });
                self.functions += usize::from(function);
                self.first_condition_in_brackets = true;
                if !self.rules.compact && !constraint && self.rules.break_before_close_bracket {
                    self.indent += 1;
                    // Java does not move past this break.
                    self.newline(index + 1, self.indent);
                }
            }
            ")" => {
                if let Some(bracket) = self.brackets.last() {
                    let constraint = bracket.constraint;
                    let function = bracket.function;
                    self.indent = bracket.indent;
                    // The bracket still counts while its closing line is decided.
                    if !self.rules.compact && !constraint && self.rules.break_before_close_bracket {
                        result += self.newline(index, self.indent);
                    }
                    self.functions -= usize::from(function);
                    self.brackets.pop();
                }
            }
            "," => {
                let function = self.brackets.last().is_some_and(|b| b.function);
                let after_in = !self.brackets.is_empty()
                    && self.previous_keyword(index).is_some_and(|k| is(k, "IN"));
                let constraint = self.brackets.last().is_some_and(|b| b.constraint);
                if !self.rules.compact && !function && !after_in && !constraint {
                    let at = if self.rules.comma_first {
                        index
                    } else {
                        index + 1
                    };
                    result += self.newline(at, self.indent);
                }
            }
            _ => {
                if self.is_delimiter(symbol) {
                    self.indent = 0;
                    result += self.newline(index, 0);
                }
            }
        }
        result
    }

    fn keyword(&mut self, word: &str, index: usize) -> usize {
        let mut result = index;
        if self.is_delimiter(word) {
            self.indent = 0;
            if index > 0 {
                result += self.newline(index - 1, 0);
            }
            return result + self.newline(index + 1, 0);
        }
        let starts_block = self.rules.blocks.iter().any(|b| is(word, &b[0]))
            && !self
                .previous_dml_keyword(index)
                .is_some_and(|k| is(k, "SELECT"));
        if self.rules.block_headers.iter().any(|h| h == word) || starts_block {
            if index > 0 {
                result += self.newline(index, self.indent - 1);
            }
            self.indent += 1;
            return result + self.newline(index + 1, self.indent);
        }
        if self.rules.blocks.iter().any(|b| is(word, &b[1])) {
            self.indent -= 1;
            return result + self.newline(index, self.indent);
        }
        match word {
            "CREATE" => {
                if !self.rules.compact
                    && let Some(next) = self.next_keyword(index).filter(|&i| i > 0)
                    && is(&self.tokens[next].text, "OR")
                    && let Some(next) = self.next_keyword(next).filter(|&i| i > 0)
                    && is(&self.tokens[next].text, "REPLACE")
                {
                    self.newline(next + 1, self.indent);
                }
            }
            "DELETE" | "SELECT" | "UPDATE" | "INSERT" | "INTO" | "TRUNCATE"
                if !self.rules.compact =>
            {
                if !self.brackets.is_empty() {
                    result += self.newline(index, self.indent);
                } else if index > 0 {
                    self.indent = 0;
                    result += self.newline(index - 1, 0);
                }
                self.indent += 1;
                result += self.newline(result + 1, self.indent);
            }
            "CASE" if !self.rules.compact => {
                self.indent += 1;
                result += self.newline(index + 1, self.indent);
            }
            "END" if !self.rules.compact => {
                self.indent -= 1;
                result += self.newline(index, self.indent);
            }
            "FROM" | "WHERE" | "START WITH" | "CONNECT BY" | "ORDER BY" | "GROUP BY" | "HAVING" => {
                result += self.newline(index, self.indent - 1);
                if !self.rules.compact {
                    result += self.newline(index + 1, self.indent);
                }
                self.first_condition_in_brackets = false;
            }
            "LEFT" | "RIGHT" | "INNER" | "OUTER" | "FULL" | "CROSS" | "NATURAL" | "JOIN" => {
                if self.is_join_start(index) {
                    result += self.newline(index, self.indent - 1);
                }
            }
            "VALUES" | "LIMIT" => {
                self.indent -= 1;
                result += self.newline(index, self.indent);
            }
            "OR" => {
                if !self
                    .previous_keyword(index)
                    .is_some_and(|k| is(k, "CREATE"))
                {
                    if self.first_condition_in_brackets {
                        result = self.condition_depth(result, index);
                    }
                    if !self.previous_keyword(index).is_some_and(|k| is(k, "CASE")) {
                        result += self.newline(index, self.indent);
                    }
                }
            }
            "WHEN" => {
                if !self.previous_keyword(index).is_some_and(|k| is(k, "CASE")) {
                    result += self.newline(index, self.indent);
                }
            }
            "ELSE" => result += self.newline(index, self.indent),
            "SET" => {
                let update = match self.previous_keyword(index) {
                    Some(k) if is(k, "CHARACTER") => return result,
                    previous => previous.is_some_and(|k| is(k, "UPDATE")),
                };
                if index > 1 && update {
                    result += self.newline(index, self.indent - 1);
                }
                result += self.newline(index + 1, self.indent);
            }
            "ON" => result += self.newline(index + 1, self.indent),
            "USING" => result += self.newline(index, self.indent + 1),
            "TOP" => {
                result += self.newline(index, self.indent);
                if self.tokens.len() < index + 3 {
                    result += self.newline(index + 3, self.indent);
                }
            }
            "UNION" | "INTERSECT" | "EXCEPT" => {
                self.indent -= 2;
                result += self.newline(index, self.indent);
                self.indent += 1;
            }
            "BETWEEN" => self.between = true,
            "AND" => {
                if !self.between {
                    result += self.newline(index, self.indent);
                    if self.first_condition_in_brackets {
                        result = self.condition_depth(result, index);
                    }
                }
                self.between = false;
            }
            _ => {}
        }
        result
    }

    /// Restores the indent of a name that follows a comment. The compact format drops the blank
    /// after a list comma or a clause word; returns whether it did.
    fn space(&mut self, index: usize) -> bool {
        if index == 0 || index + 1 >= self.tokens.len() {
            return false;
        }
        const NO_SPACE: [&str; 7] = [",", "SELECT", "UPDATE", "INSERT", "DELETE", "FROM", "WHERE"];
        if self.rules.compact && NO_SPACE.iter().any(|w| is(&self.tokens[index - 1].text, w)) {
            self.tokens.remove(index);
            return true;
        }
        if self.tokens[index - 1].kind != Kind::Comment || self.tokens[index + 1].kind != Kind::Name
        {
            return false;
        }
        let indentation = self.indentation(self.indent);
        let token = &mut self.tokens[index];
        if let Some(last) = token.text.rfind('\n') {
            token.text.truncate(last + 1);
            token.text.push_str(&indentation);
        }
        false
    }

    fn command(&mut self, mut index: usize) -> usize {
        let text = self.tokens[index].text.clone();
        self.indent = 0;
        if index > 0 {
            index += self.newline(index, 0);
        }
        index += self.newline(index + 1, 0);
        if let Some(redefiner) = &self.rules.redefiner
            && text.starts_with(redefiner.as_str())
        {
            let command = text.trim().to_uppercase();
            if let Some((_, delimiter)) = command.rsplit_once(' ')
                && !delimiter.trim().is_empty()
            {
                self.delimiters = vec![delimiter.trim().to_owned()];
            }
        }
        index
    }

    fn comment(&mut self, index: usize) -> usize {
        let text = &self.tokens[index].text;
        let line = self
            .rules
            .line_comments
            .iter()
            .any(|c| text.starts_with(c.as_str()));
        if line {
            index + self.newline(index, self.indent)
        } else if self
            .rules
            .block_comment_start
            .is_some_and(|start| text.starts_with(start))
        {
            index + self.newline(index + 1, self.indent)
        } else {
            index
        }
    }

    fn indentation(&self, depth: i32) -> String {
        self.rules
            .indent
            .repeat(usize::try_from(depth).unwrap_or(0))
    }

    /// Puts a line break before the token at `at`; returns how many positions that added.
    fn newline(&mut self, at: usize, depth: i32) -> usize {
        if at >= self.tokens.len() || self.functions > 0 {
            return 0;
        }
        let after_line_comment = at > 0 && {
            let before = &self.tokens[at - 1];
            before.kind == Kind::Comment
                && self
                    .rules
                    .line_comments
                    .iter()
                    .any(|c| before.text.starts_with(c.as_str()))
        };
        let first_comment = at == 0 && self.tokens[at].kind == Kind::Comment;
        let mut text = if after_line_comment || first_comment {
            String::new()
        } else {
            "\n".to_owned()
        };
        text.push_str(&self.indentation(depth));

        if self.tokens[at].kind == Kind::Space {
            if !self.tokens[at].text.contains(&text) {
                self.tokens[at].text = text;
            }
            return 0;
        }
        let delimiter = self.is_delimiter(&self.tokens[at].text.to_uppercase());
        if !delimiter {
            if at > 0 && self.tokens[at - 1].kind == Kind::Space {
                self.tokens[at - 1].text = text;
                return 0;
            }
            self.tokens.insert(at, Token::new(Kind::Space, text));
        } else if at + 1 < self.tokens.len() {
            let blank = Token::new(Kind::Space, text.repeat(2));
            if self.tokens[at + 1].kind == Kind::Space {
                self.tokens[at + 1] = blank;
            } else {
                self.tokens.insert(at + 1, blank);
            }
        }
        1
    }

    fn is_join_start(&self, index: usize) -> bool {
        let join = |t: &Token| JOIN_BEGIN.iter().any(|w| is(&t.text, w));
        let skipped = |t: &Token| matches!(t.kind, Kind::Space | Kind::Symbol);
        if !join(&self.tokens[index]) {
            return false;
        }
        let before = (0..index)
            .rev()
            .map(|i| &self.tokens[i])
            .find(|t| !skipped(t));
        if before.is_some_and(join) {
            return false;
        }
        for token in (index..self.tokens.len()).map(|i| &self.tokens[i]) {
            if skipped(token) {
                continue;
            }
            if is(&token.text, "JOIN") {
                return true;
            }
            if !join(token) {
                return false;
            }
        }
        false
    }

    fn previous_keyword(&self, index: usize) -> Option<&str> {
        (0..index)
            .rev()
            .map(|i| &self.tokens[i])
            .find(|t| t.kind == Kind::Keyword)
            .map(|t| t.text.as_str())
    }

    fn previous_dml_keyword(&self, index: usize) -> Option<&str> {
        (0..index)
            .rev()
            .map(|i| &self.tokens[i])
            .find(|t| {
                t.kind == Kind::Keyword
                    && ["SELECT", "UPDATE", "INSERT", "DELETE"]
                        .iter()
                        .any(|w| is(&t.text, w))
            })
            .map(|t| t.text.as_str())
    }

    fn next_keyword(&self, index: usize) -> Option<usize> {
        (index + 1..self.tokens.len()).find(|&i| self.tokens[i].kind == Kind::Keyword)
    }

    fn previous_significant(&self, index: usize) -> Option<usize> {
        (0..index)
            .rev()
            .find(|&i| self.tokens[i].kind != Kind::Space)
    }

    fn is_constraint_bracket(&self, index: usize) -> bool {
        let Some(last) = self.previous_significant(index) else {
            return false;
        };
        let previous = &self.tokens[last].text;
        if is(previous, "UNIQUE") {
            return true;
        }
        let Some(before) = self.previous_significant(last) else {
            return false;
        };
        let before = &self.tokens[before].text;
        is(before, "REFERENCES")
            || (is(previous, "KEY") && (is(before, "PRIMARY") || is(before, "FOREIGN")))
    }

    fn condition_depth(&mut self, mut result: usize, index: usize) -> usize {
        if self.brackets.last().is_some_and(|b| b.condition) {
            self.indent += 1;
            result += self.newline(index, self.indent);
            self.first_condition_in_brackets = false;
        }
        result
    }
}
