//! SQL script splitting for the Bobr native client: statement boundaries, the statement at the
//! cursor, parameters and the offsets an editor needs.
//!
//! It gives the same boundaries as the Java parser (`SQLScriptParser`) for the dialects in
//! [`Dialect`]. Other dialects are not ported: [`Dialect::from_id`] returns `None` for them, and
//! the caller must not guess boundaries of its own.

pub mod analysis;
pub mod completion;
pub mod format;
pub mod generate;
mod profile;
mod scanner;
pub mod script;
pub mod semantics;
mod smart;
mod splitter;
mod stream;
pub mod translate;

/// The tree types of [`analysis::Analysis::tree`].
pub use sqlparser::ast;
pub use stream::Stream;

/// Whether a name cannot be written into a statement as it is.
fn needs_quotes(profile: &Profile, postgres: bool, name: &str) -> bool {
    let plain = name.chars().enumerate().all(|(i, c)| {
        c == '_'
            || c.is_alphabetic() && !(postgres && c.is_uppercase())
            || i > 0 && (c.is_ascii_digit() || c == '$')
    });
    !plain
        || profile
            .keywords
            .iter()
            .any(|keyword| keyword.eq_ignore_ascii_case(name))
}

/// The name as the dialect takes it, in quotes only where it needs them.
pub fn quote(dialect: Dialect, name: &str) -> String {
    let profile = dialect.profile();
    if !needs_quotes(profile, dialect == Dialect::PostgreSql, name) {
        return name.to_owned();
    }
    let [open, close] = match profile.identifier_quotes.first() {
        Some(pair) => [pair[0].as_str(), pair[1].as_str()],
        None => ["\"", "\""],
    };
    format!("{open}{}{close}", name.replace(close, &close.repeat(2)))
}

/// An alias of a table from the initials of its name, as `SQLUtils.generateEntityAlias` makes
/// it: `order_items` gives `oi`, and a second one `oi2`.
fn alias(name: &str, reserved: impl Fn(&str) -> bool, taken: impl Fn(&str) -> bool) -> String {
    let mut initials = String::new();
    let mut boundary = true;
    let mut previous = None::<char>;
    for c in name.chars() {
        if !c.is_alphabetic() {
            boundary = true;
        } else {
            let hump = previous.is_some_and(char::is_lowercase) && c.is_uppercase();
            if boundary || hump {
                initials.extend(c.to_lowercase());
            }
            boundary = false;
        }
        previous = Some(c);
    }
    if initials.is_empty() || reserved(&initials) {
        initials = "t".into();
    }
    std::iter::once(initials.clone())
        .chain((2..).map(|i| format!("{initials}{i}")))
        .find(|alias| !taken(alias))
        .unwrap_or(initials)
}

use profile::{Profile, profiles};
use scanner::{Rules, Scanner, units};
use splitter::Mode;

/// A dialect whose boundaries are checked against the Java parser.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dialect {
    /// The dialect of a connection without a dialect of its own.
    Basic,
    PostgreSql,
    MySql,
    SqlServer,
    Sqlite,
}

impl Dialect {
    /// Takes the dialect id of the Java registry.
    pub fn from_id(id: &str) -> Option<Self> {
        match id {
            "basic" => Some(Dialect::Basic),
            "postgresql" => Some(Dialect::PostgreSql),
            "mysql" => Some(Dialect::MySql),
            "sqlserver" => Some(Dialect::SqlServer),
            "sqlite" => Some(Dialect::Sqlite),
            _ => None,
        }
    }

    /// Whether a name has to be quoted because the dialect uses the word.
    pub fn is_keyword(self, name: &str) -> bool {
        self.profile()
            .keywords
            .iter()
            .any(|keyword| keyword.eq_ignore_ascii_case(name))
    }

    fn profile(self) -> &'static Profile {
        let id = match self {
            Dialect::Basic => "basic",
            Dialect::PostgreSql => "postgresql",
            Dialect::MySql => "mysql",
            Dialect::SqlServer => "sqlserver",
            Dialect::Sqlite => "sqlite",
        };
        profiles()
            .dialects
            .iter()
            .find(|profile| profile.name == id)
            .expect("every dialect has a profile")
    }
}

/// Settings of the Java parser; the defaults are the default preferences.
#[derive(Clone, Debug)]
pub struct Options {
    /// A blank line ends the statement at the cursor, and every statement outside script mode.
    pub blank_lines: bool,
    /// The "smart" delimiter mode: blank lines end statements in scripts too, and a part which
    /// does not start like a statement is joined to the one before it.
    pub smart: bool,
    pub anonymous_parameters: bool,
    /// Statement delimiters besides those of the dialect. `"\n"` ends a statement at every line.
    pub extra_delimiters: Vec<String>,
    /// Split as for running a whole script.
    pub script_mode: bool,
    pub keep_delimiters: bool,
    /// Report batch delimiters such as `GO` that follow no statement.
    pub batch_elements: bool,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            blank_lines: true,
            smart: false,
            anonymous_parameters: false,
            extra_delimiters: Vec::new(),
            script_mode: true,
            keep_delimiters: false,
            batch_elements: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Kind {
    Query {
        ends_with_delimiter: bool,
        parameters: Vec<Parameter>,
    },
    /// A client command such as `@set` or `DELIMITER`.
    Control {
        command: String,
        parameter: Option<String>,
    },
    BatchDelimiter,
}

/// A parameter or variable. Offsets are UTF-16 code units from the start of the statement.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Parameter {
    pub name: String,
    pub offset: usize,
    pub length: usize,
    pub ordinal: usize,
}

/// One part of a script. `offset` and `length` are UTF-16 code units of the script and include the
/// delimiter, while `text` is what would be sent to the database.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Element {
    pub kind: Kind,
    pub text: String,
    pub offset: usize,
    pub length: usize,
    /// `false` when a literal, comment or block was still open at the end of the text, so the
    /// boundary is a guess and the statement must not run without the user asking for it.
    pub complete: bool,
}

impl Element {
    fn new(kind: Kind, text: &[u16], offset: usize, length: usize) -> Self {
        Element {
            kind,
            text: String::from_utf16_lossy(text),
            offset,
            length,
            complete: true,
        }
    }
}

/// An element chosen in one revision of a document.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Selection {
    pub revision: u64,
    pub element: Element,
}

impl Selection {
    /// The text to run, unless the document changed since or the boundary is a guess.
    pub fn runnable(&self, current_revision: u64) -> Option<&str> {
        (self.revision == current_revision && self.element.complete).then_some(&*self.element.text)
    }
}

/// Splits scripts of one dialect.
pub struct Splitter {
    rules: Rules,
    options: Options,
}

impl Splitter {
    pub fn new(dialect: Dialect, options: Options) -> Self {
        Splitter {
            rules: Rules::new(dialect.profile(), &options),
            options,
        }
    }

    fn mode(&self) -> Mode {
        Mode {
            script: self.options.script_mode,
            keep_delimiters: self.options.keep_delimiters,
            batch_elements: self.options.batch_elements,
            // In script mode only the smart mode looks at blank lines.
            blank_lines: if self.options.script_mode {
                self.options.smart
            } else {
                self.options.blank_lines
            },
            line_feed_delimiter: self.options.extra_delimiters.iter().any(|d| d == "\n"),
        }
    }

    /// The elements of a script, one at a time, so that a long script can be given up midway.
    pub fn statements<'a>(&'a self, script: &'a Script) -> Statements<'a> {
        let mut splitting = Scanner::new(&self.rules, &script.units);
        splitting.eval = true;
        Statements {
            splitter: self,
            splitting,
            parameters: Scanner::new(&self.rules, &script.units),
            offset: 0,
            done: script.units.is_empty(),
            candidate: None,
            before: Vec::new(),
        }
    }

    pub fn split(&self, text: &str) -> Vec<Element> {
        self.statements(&Script::new(text)).collect()
    }

    /// Fills the parameters of an element that [`Splitter::statement_at`] found.
    fn parameters(&self, script: &Script, element: &mut Element) {
        if let Kind::Query { parameters, .. } = &mut element.kind {
            *parameters = splitter::parse_parameters(
                &mut Scanner::new(&self.rules, &script.units),
                &self.rules,
                self.options.anonymous_parameters,
                element.offset,
                element.length,
            );
        }
    }

    /// The statement the editor runs with the cursor at `cursor`, in UTF-16 code units.
    pub fn statement_at(&self, script: &Script, cursor: usize) -> Option<Element> {
        let mode = Mode {
            blank_lines: self.options.blank_lines,
            ..self.mode()
        };
        let element = splitter::query_at(&self.rules, &script.units, mode, cursor)?;
        if !self.options.smart {
            return Some(element);
        }
        let mut element = smart::expand(&self.rules, &script.units, mode, element);
        self.parameters(script, &mut element);
        Some(element)
    }
}

/// A script and the conversions between its offsets.
pub struct Script {
    units: Vec<u16>,
    /// Byte offset of every UTF-16 code unit, and the length of the text.
    bytes: Vec<usize>,
}

impl Script {
    pub fn new(text: &str) -> Self {
        let mut bytes = Vec::with_capacity(text.len() + 1);
        for (at, c) in text.char_indices() {
            bytes.extend(std::iter::repeat_n(at, c.len_utf16()));
        }
        bytes.push(text.len());
        Script {
            units: units(text),
            bytes,
        }
    }

    /// The UTF-8 byte offset of a UTF-16 offset.
    pub fn byte_offset(&self, offset: usize) -> usize {
        self.bytes[offset.min(self.bytes.len() - 1)]
    }

    /// Zero-based line and column of a UTF-16 offset, the column in UTF-16 code units.
    pub fn line_column(&self, offset: usize) -> (usize, usize) {
        let head = &self.units[..offset.min(self.units.len())];
        let mut line = 0;
        let mut start = 0;
        for (i, &c) in head.iter().enumerate() {
            if c == 10 || (c == 13 && self.units.get(i + 1) != Some(&10)) {
                line += 1;
                start = i + 1;
            }
        }
        (line, head.len() - start)
    }
}

pub struct Statements<'a> {
    splitter: &'a Splitter,
    splitting: Scanner<'a>,
    parameters: Scanner<'a>,
    offset: usize,
    done: bool,
    /// Read while looking for continuations of the element before it.
    candidate: Option<Element>,
    /// The delimiters before `candidate` was read, which may have been `DELIMITER`.
    before: Vec<Vec<u16>>,
}

impl Statements<'_> {
    /// The next part as the delimiters give it, without its parameters.
    fn read(&mut self) -> Option<Element> {
        if self.done {
            return None;
        }
        let rules = &self.splitter.rules;
        let end = self.splitting.text.len();
        // Only a continuation is read ahead.
        if self.splitter.options.smart {
            self.before.clone_from(&self.splitting.delimiters);
        }
        let found = splitter::parse_query(
            &mut self.splitting,
            rules,
            self.splitter.mode(),
            self.offset,
            end,
            self.offset as isize,
        );
        let Some(element) = found else {
            self.done = true;
            return None;
        };
        let next = element.offset + element.length;
        self.done = next <= self.offset;
        self.offset = next;
        Some(element)
    }
}

impl Iterator for Statements<'_> {
    type Item = Element;

    fn next(&mut self) -> Option<Element> {
        let mut element = match self.candidate.take() {
            Some(element) => element,
            None => self.read()?,
        };
        let rules = &self.splitter.rules;
        if self.splitter.options.smart && matches!(element.kind, Kind::Query { .. }) {
            let mut tail = element.clone();
            while let Some(next) = self.read() {
                if !smart::is_continuation(rules, &tail, &next) {
                    self.candidate = Some(next);
                    break;
                }
                tail = next;
            }
            if tail.offset != element.offset {
                element = smart::join(self.splitting.text, &element, &tail);
            }
        }
        if let Kind::Query { parameters, .. } = &mut element.kind {
            *parameters = splitter::parse_parameters(
                &mut self.parameters,
                rules,
                self.splitter.options.anonymous_parameters,
                element.offset,
                element.length,
            );
        }
        Some(element)
    }
}
