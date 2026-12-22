//! Bytes as rows of hexadecimal digits: the cursor, the selection and the changes.

/// Bytes of one row.
pub const ROW: usize = 16;

/// The changes which can be undone.
const UNDO_LIMIT: usize = 1000;

/// What a key does to the bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Change {
    at: usize,
    removed: Vec<u8>,
    inserted: Vec<u8>,
}

#[derive(Clone, Debug, Default)]
pub struct HexEditor {
    pub bytes: Vec<u8>,
    /// The byte the next digit goes to; `bytes.len()` is after the last one.
    pub cursor: usize,
    /// The other end of the selection.
    anchor: usize,
    /// The next digit is the second one of its byte.
    low: bool,
    /// Digits add bytes and do not overwrite them.
    pub insert: bool,
    undo: Vec<Change>,
}

impl HexEditor {
    pub fn new(bytes: Vec<u8>) -> HexEditor {
        HexEditor {
            bytes,
            ..Default::default()
        }
    }

    /// Moves the cursor; `extend` keeps the other end of the selection.
    pub fn go(&mut self, to: usize, extend: bool) {
        self.cursor = to.min(self.bytes.len());
        if !extend {
            self.anchor = self.cursor;
        }
        self.low = false;
    }

    /// The selected bytes; without a selection the byte at the cursor, if there is one.
    pub fn selection(&self) -> std::ops::Range<usize> {
        let (from, to) = (self.cursor.min(self.anchor), self.cursor.max(self.anchor));
        from.min(self.bytes.len())..(to + 1).min(self.bytes.len())
    }

    fn apply(&mut self, change: Change) {
        let end = change.at + change.removed.len();
        self.bytes
            .splice(change.at..end, change.inserted.iter().copied());
        if self.undo.len() == UNDO_LIMIT {
            self.undo.remove(0);
        }
        self.undo.push(change);
    }

    fn replace(&mut self, range: std::ops::Range<usize>, inserted: Vec<u8>) {
        self.apply(Change {
            at: range.start,
            removed: self.bytes[range].to_vec(),
            inserted,
        });
    }

    /// Types one hexadecimal digit.
    pub fn digit(&mut self, digit: u8) {
        debug_assert!(digit < 16);
        let at = self.cursor;
        if self.low && at < self.bytes.len() {
            let byte = (self.bytes[at] & 0xF0) | digit;
            self.replace(at..at + 1, vec![byte]);
            self.go(at + 1, false);
        } else {
            let over = !self.insert && at < self.bytes.len();
            let old = if over { self.bytes[at] } else { 0 };
            self.replace(
                at..at + usize::from(over),
                vec![(digit << 4) | (old & 0x0F)],
            );
            self.anchor = at;
            self.low = true;
        }
    }

    /// Removes the selection.
    pub fn delete(&mut self) {
        let range = self.selection();
        if !range.is_empty() {
            let at = range.start;
            self.replace(range, Vec::new());
            self.go(at, false);
        }
    }

    pub fn undo(&mut self) -> bool {
        let Some(change) = self.undo.pop() else {
            return false;
        };
        let end = change.at + change.inserted.len();
        self.bytes.splice(change.at..end, change.removed);
        self.go(change.at, false);
        true
    }

    /// Selects the next place of `needle` after the cursor, going round to the start.
    pub fn find(&mut self, needle: &[u8]) -> bool {
        if needle.is_empty() || needle.len() > self.bytes.len() {
            return false;
        }
        let found = |from: usize| {
            self.bytes[from..]
                .windows(needle.len())
                .position(|window| window == needle)
                .map(|at| from + at)
        };
        let next = self.cursor.min(self.anchor) + 1;
        let Some(at) = found(next.min(self.bytes.len())).or_else(|| found(0)) else {
            return false;
        };
        // the cursor stays at the start, so the next search moves on
        self.go(at + needle.len() - 1, false);
        self.cursor = at;
        true
    }
}

/// The bytes a search text means: pairs of hexadecimal digits when it is only those and spaces,
/// else the text itself.
pub fn needle(search: &str) -> Vec<u8> {
    let digits: Vec<u8> = search
        .chars()
        .filter(|c| !c.is_whitespace())
        .map_while(|c| c.to_digit(16).map(|d| d as u8))
        .collect();
    let all = search.chars().filter(|c| !c.is_whitespace()).count();
    if all > 0 && all % 2 == 0 && digits.len() == all {
        digits
            .chunks(2)
            .map(|pair| (pair[0] << 4) | pair[1])
            .collect()
    } else {
        search.as_bytes().to_vec()
    }
}

/// The character column: printable ASCII, a dot for the rest.
pub fn printable(byte: u8) -> char {
    if byte.is_ascii_graphic() || byte == b' ' {
        byte as char
    } else {
        '.'
    }
}
