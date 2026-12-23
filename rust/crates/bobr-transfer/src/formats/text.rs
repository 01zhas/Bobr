//! `DataExporterMarkdownTable` and `DataExporterTXT`.

use std::io::Write;

use bobr_core::Error;
use bobr_data::{LobSource, Value};

use super::{Settings, Text, display, is_binary, names};
use crate::{Column, Format};

/// A cell on one line of a Markdown table.
fn markdown(out: &mut String, text: &str) {
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\r' => {
                chars.next_if_eq(&'\n');
                out.push_str("<br>");
            }
            '\n' => out.push_str("<br>"),
            '|' => out.push_str("&#124;"),
            c => out.push(c),
        }
    }
}

/// `escapeCellContent`: every part between line breaks and pipes becomes a code span, with more
/// backticks around it than it holds in a row.
fn code_spans(out: &mut String, text: &str) {
    fn close(out: &mut String, span: &mut String) {
        if span.is_empty() {
            return;
        }
        let longest = span
            .split(|c| c != '`')
            .map(str::len)
            .max()
            .unwrap_or_default();
        let fence = "`".repeat(longest + 1);
        out.push_str(&fence);
        out.push_str(span);
        out.push_str(&fence);
        span.clear();
    }
    let mut span = String::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\r' | '\n' => {
                if c == '\r' {
                    chars.next_if_eq(&'\n');
                }
                close(out, &mut span);
                out.push_str("<br>");
            }
            '|' => {
                close(out, &mut span);
                out.push_str("&#124;");
            }
            c => span.push(c),
        }
    }
    close(out, &mut span);
}

pub(super) struct Markdown {
    null_text: String,
    separator: bool,
    confluence: bool,
    code: bool,
    out: Text,
}

impl Markdown {
    pub(super) fn new(settings: &Settings, out: Text) -> Self {
        Self {
            null_text: settings.text("nullString").to_owned(),
            separator: settings.on("showHeaderSeparator"),
            confluence: settings.on("confluenceFormat"),
            code: settings.on("escapeCellContent"),
            out,
        }
    }
}

impl Format for Markdown {
    fn header(&mut self, columns: &[Column], out: &mut dyn Write) -> Result<(), Error> {
        let bar = if self.confluence { "||" } else { "|" };
        self.out.push(bar);
        for name in names(columns) {
            markdown(&mut self.out.text, name);
            self.out.push(bar);
        }
        self.out.push("\n");
        if self.separator && !self.confluence {
            self.out.push("|");
            for name in names(columns) {
                self.out.push(&"-".repeat(name.encode_utf16().count()));
                self.out.push("|");
            }
            self.out.push("\n");
        }
        self.out.flush(out)
    }

    fn row(
        &mut self,
        _columns: &[Column],
        row: &[Value],
        lobs: &mut dyn LobSource,
        out: &mut dyn Write,
    ) -> Result<(), Error> {
        self.out.push("|");
        for value in row {
            match display(value, lobs)? {
                None => self.out.push(&self.null_text.clone()),
                Some(text) if self.code && !is_binary(value) => {
                    code_spans(&mut self.out.text, &text);
                }
                Some(text) => markdown(&mut self.out.text, &text),
            }
            self.out.push("|");
        }
        self.out.push("\n");
        self.out.flush(out)
    }
}

/// Widths are counted as Java counts the length of a string.
fn width(text: &str) -> usize {
    text.encode_utf16().count()
}

/// At most `max` units, without half a character.
fn cut(mut text: String, max: usize) -> String {
    if max > 0 {
        let mut units = 0;
        if let Some((at, _)) = text.char_indices().find(|(_, c)| {
            units += c.len_utf16();
            units > max
        }) {
            text.truncate(at);
        }
    }
    text
}

/// A table of aligned columns. The widths come from the rows of one batch and only grow.
pub(super) struct Txt {
    batch: usize,
    min: usize,
    max: usize,
    nulls: bool,
    header: bool,
    header_line: bool,
    leading: bool,
    trailing: bool,
    between: String,
    widths: Vec<usize>,
    queue: Vec<Vec<String>>,
    /// The first row of the queue is the header.
    header_queued: bool,
    line_due: bool,
    out: Text,
}

impl Txt {
    pub(super) fn new(settings: &Settings, out: Text) -> Self {
        let min = settings.number("minColumnLength").max(1);
        let max = settings.number("maxColumnLength");
        Self {
            batch: settings.number("batchSize").max(200),
            min,
            max: if max > 0 { max.max(min) } else { 0 },
            nulls: settings.on("showNulls"),
            header: settings.on("showHeader"),
            header_line: settings.on("delimHeader"),
            leading: settings.on("delimLeading"),
            trailing: settings.on("delimTrailing"),
            between: settings.text("delimBetween").to_owned(),
            widths: Vec::new(),
            queue: Vec::new(),
            header_queued: false,
            line_due: false,
            out,
        }
    }

    /// One line. `None` draws the line under the header.
    fn line(&mut self, cells: Option<&[String]>) {
        let fill = if cells.is_some() { ' ' } else { '-' };
        if self.leading {
            self.out.push("|");
        }
        let count = self.widths.len();
        for (i, column) in self.widths.iter().enumerate() {
            let cell = cells.map_or("", |cells| cells[i].as_str());
            self.out.push(cell);
            if i + 1 < count || self.trailing || fill != ' ' {
                for _ in width(cell)..*column {
                    self.out.text.push(fill);
                }
            }
            if i + 1 < count {
                self.out.push(&self.between.clone());
            }
        }
        if self.trailing {
            self.out.push("|");
        }
        self.out.push("\n");
    }

    fn write_queue(&mut self, out: &mut dyn Write) -> Result<(), Error> {
        let queue = std::mem::take(&mut self.queue);
        for row in &queue {
            for (column, cell) in self.widths.iter_mut().zip(row) {
                *column = (*column).max(width(cell));
                if self.max > 0 {
                    *column = (*column).min(self.max);
                }
            }
        }
        for (i, row) in queue.iter().enumerate() {
            let is_header = i == 0 && self.header_queued;
            if self.line_due && !self.header_queued {
                self.line_due = false;
                self.line(None);
            }
            self.line(Some(row));
            if is_header && self.line_due {
                self.line_due = false;
                self.line(None);
            }
            self.out.flush(out)?;
        }
        self.header_queued = false;
        Ok(())
    }

    fn push(&mut self, row: Vec<String>, out: &mut dyn Write) -> Result<(), Error> {
        if self.queue.len() == self.batch {
            self.write_queue(out)?;
        }
        self.queue.push(row);
        Ok(())
    }
}

impl Format for Txt {
    fn header(&mut self, columns: &[Column], out: &mut dyn Write) -> Result<(), Error> {
        self.widths = vec![self.min; columns.len()];
        self.queue.clear();
        self.line_due = self.header_line;
        self.header_queued = self.header;
        if self.header {
            let row = names(columns)
                .map(|name| cut(name.to_owned(), self.max))
                .collect();
            self.push(row, out)?;
        }
        Ok(())
    }

    fn row(
        &mut self,
        _columns: &[Column],
        row: &[Value],
        lobs: &mut dyn LobSource,
        out: &mut dyn Write,
    ) -> Result<(), Error> {
        let mut cells = Vec::with_capacity(row.len());
        for value in row {
            let text = match display(value, lobs)? {
                None if self.nulls => "[NULL]".to_owned(),
                None => String::new(),
                Some(text) => text
                    .replace('\n', "\u{b6}")
                    .replace('\r', "")
                    .replace(['\t', '\0'], " "),
            };
            cells.push(cut(text, self.max));
        }
        self.push(cells, out)
    }

    fn footer(&mut self, _columns: &[Column], out: &mut dyn Write) -> Result<(), Error> {
        self.write_queue(out)
    }
}
