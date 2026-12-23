//! Splits a script while it is read, so that a long file is not held in memory whole.
//!
//! The splitter works on a window of the script. An element is given out only if the scanner
//! found it without running into the end of the window, which makes the result the same as that
//! of [`Splitter::split`] on the whole text. A statement with something that opens and never
//! closes is therefore read to the end of the script.

use std::collections::VecDeque;
use std::io::{self, Read};

use crate::{Element, Scanner, Splitter, Statements};

/// Bytes read at a time. A statement longer than this is read in doubling steps.
const CHUNK: usize = 64 * 1024;

impl Splitter {
    /// The elements of a script in UTF-8, read as they are asked for. Offsets are those of the
    /// whole script. Fails on text that is not UTF-8 and ends there.
    pub fn read<'a, R: Read>(&'a self, reader: R) -> Stream<'a, R> {
        self.read_by(reader, CHUNK)
    }

    fn read_by<'a, R: Read>(&'a self, reader: R, chunk: usize) -> Stream<'a, R> {
        Stream {
            splitter: self,
            reader,
            chunk,
            delimiters: Scanner::new(&self.rules, &[]).delimiters,
            window: Vec::new(),
            discarded: 0,
            offset: 0,
            partial: Vec::new(),
            ready: VecDeque::new(),
            end: false,
        }
    }
}

pub struct Stream<'a, R> {
    splitter: &'a Splitter,
    reader: R,
    chunk: usize,
    /// In force at `offset`: a `DELIMITER` command changes them.
    delimiters: Vec<Vec<u16>>,
    /// UTF-16 code units of the script that are still needed.
    window: Vec<u16>,
    /// Code units dropped before the window.
    discarded: usize,
    /// Where in the window the next element starts.
    offset: usize,
    /// The bytes of a character cut by the end of a read.
    partial: Vec<u8>,
    ready: VecDeque<Element>,
    end: bool,
}

impl<R: Read> Stream<'_, R> {
    /// Drops the text before the next element, except what the scanner looks back at: whether
    /// the element starts its line, or comes after blanks only.
    fn discard(&mut self) {
        let Some(mut keep) = self.offset.checked_sub(1) else {
            return;
        };
        let whitespace = &self.splitter.rules.chars.whitespace;
        while keep > 0
            && !matches!(self.window[keep - 1], 10 | 13)
            && whitespace.contains(self.window[keep].into())
        {
            keep -= 1;
        }
        self.window.drain(..keep);
        self.discarded += keep;
        self.offset -= keep;
    }

    /// Appends at least as much as the window already holds, so that one long statement is not
    /// scanned over and over.
    fn fill(&mut self) -> io::Result<()> {
        let wanted = self.chunk.max(self.window.len() * 2);
        let mut bytes = std::mem::take(&mut self.partial);
        let held = bytes.len();
        let read = (&mut self.reader)
            .take(wanted as u64)
            .read_to_end(&mut bytes)?;
        self.end = read == 0;
        let valid = match std::str::from_utf8(&bytes) {
            Ok(_) => bytes.len(),
            // Cut in the middle of a character: the rest comes with the next read.
            Err(error) if error.error_len().is_none() && read > 0 => error.valid_up_to(),
            Err(error) => return Err(io::Error::new(io::ErrorKind::InvalidData, error)),
        };
        debug_assert!(held <= bytes.len());
        self.partial = bytes.split_off(valid);
        let text = String::from_utf8(bytes)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        self.window.extend(text.encode_utf16());
        Ok(())
    }

    /// Splits the window from `offset` and keeps the elements that more text cannot change.
    fn split(&mut self) {
        let rules = &self.splitter.rules;
        let mut splitting = Scanner::new(rules, &self.window);
        splitting.eval = true;
        splitting.delimiters.clone_from(&self.delimiters);
        let mut statements = Statements {
            splitter: self.splitter,
            splitting,
            parameters: Scanner::new(rules, &self.window),
            offset: self.offset,
            done: self.offset >= self.window.len(),
            candidate: None,
            before: Vec::new(),
        };
        while let Some(mut element) = statements.next() {
            // Found without looking past the window, so more text cannot change it.
            if !self.end && statements.splitting.hit_end {
                break;
            }
            self.offset = element.offset + element.length;
            self.delimiters = match statements.candidate {
                Some(_) => statements.before.clone(),
                None => statements.splitting.delimiters.clone(),
            };
            element.offset += self.discarded;
            self.ready.push_back(element);
        }
    }
}

impl<R: Read> Iterator for Stream<'_, R> {
    type Item = io::Result<Element>;

    fn next(&mut self) -> Option<io::Result<Element>> {
        loop {
            if let Some(element) = self.ready.pop_front() {
                return Some(Ok(element));
            }
            if self.end {
                return None;
            }
            self.discard();
            if let Err(error) = self.fill() {
                self.end = true;
                return Some(Err(error));
            }
            self.split();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Dialect, Options};

    fn unescape(value: &str) -> String {
        let mut units = Vec::new();
        let mut rest = value;
        while let Some(at) = rest.find("\\u") {
            units.extend(rest[..at].encode_utf16());
            units.push(u16::from_str_radix(&rest[at + 2..at + 6], 16).unwrap());
            rest = &rest[at + 6..];
        }
        units.extend(rest.encode_utf16());
        String::from_utf16_lossy(&units)
    }

    /// Every script of the Java corpus, and runs of them as long scripts, against the splitting
    /// of the whole text with reads so small that every boundary falls on the edge of a window.
    #[test]
    fn the_same_as_the_whole_text() {
        let cases: Vec<(&str, &str, String)> = include_str!("../tests/fixtures/java.tsv")
            .lines()
            .filter(|line| !line.starts_with('#'))
            .map(|line| {
                let fields: Vec<&str> = line.split('\t').collect();
                (fields[0], fields[1], unescape(fields[3]))
            })
            .collect();
        assert!(cases.len() > 1000);
        let mut compared = 0;
        for (start, (dialect, options, _)) in cases.iter().enumerate() {
            let script: String = cases[start..]
                .iter()
                .take(1 + start % 7)
                .map(|(_, _, text)| text.as_str())
                .collect::<Vec<_>>()
                .join(["\n", ";\n", "\n\n", " ", "\r\n"][start % 5]);
            let splitter = Splitter::new(
                Dialect::from_id(dialect).unwrap(),
                Options {
                    blank_lines: *options != "no-blank-lines",
                    anonymous_parameters: *options == "anonymous",
                    smart: *options == "smart",
                    ..Options::default()
                },
            );
            let whole = splitter.split(&script);
            for chunk in [1, 7, 64] {
                let read: Vec<Element> = splitter
                    .read_by(script.as_bytes(), chunk)
                    .map(Result::unwrap)
                    .collect();
                assert_eq!(read, whole, "{dialect} {options} {chunk}: {script:?}");
                compared += 1;
            }
        }
        assert!(compared > 3000);
    }

    #[test]
    fn a_long_script_stays_in_a_small_window() {
        let splitter = Splitter::new(Dialect::PostgreSql, Options::default());
        let script = "insert into t values ('значение €😀'); -- строка\n".repeat(20_000);
        let mut stream = splitter.read(script.as_bytes());
        let mut count = 0;
        while let Some(element) = stream.next() {
            element.unwrap();
            count += 1;
            assert!(stream.window.len() <= 4 * CHUNK);
        }
        assert_eq!(count, splitter.split(&script).len());
    }

    #[test]
    fn text_that_is_not_utf8_fails() {
        let splitter = Splitter::new(Dialect::Basic, Options::default());
        let read: Vec<_> = splitter.read(&b"select 1;\nselect '\xff';"[..]).collect();
        assert!(matches!(&read[..], [Err(error)] if error.kind() == io::ErrorKind::InvalidData));
    }
}
