//! CSV rules of a block of cells: formula protection, line breaks, quotes and delimiters.
//!
//! Text is UTF-16 because that is what the Java client has. Unpaired surrogates pass unchanged.

use crate::{Error, ErrorCode};

/// The cell is quoted whatever its text is.
pub const FORCE_QUOTES: u8 = 1;
/// The text gets an apostrophe when it starts like a formula.
pub const CHECK_FORMULA: u8 = 2;
/// There is no value, only the delimiter is written.
pub const NO_VALUE: u8 = 4;
/// The cell is the last one of its row.
pub const ROW_END: u8 = 8;

const LF: u16 = b'\n' as u16;
const CR: u16 = b'\r' as u16;

pub struct Format<'a> {
    /// Empty turns quotes off. Only a single unit is doubled inside of a value.
    pub quote: &'a [u16],
    /// Empty means that every value needs quotes, the Java original does the same.
    pub delimiter: &'a [u16],
    pub row_delimiter: &'a [u16],
    /// Replaces LF and CR LF inside of values. Empty keeps them.
    pub line_break: &'a [u16],
}

pub struct Block<'a> {
    /// Texts of all cells one after another.
    pub chars: &'a [u16],
    /// The end of each cell in `chars`.
    pub ends: &'a [i32],
    pub flags: &'a [u8],
}

/// Writes the block to `out` and returns the number of written units.
///
/// `out` must hold the largest possible result, see [`max_len`], and is not changed on an error.
pub fn encode_block(format: &Format, block: &Block, out: &mut [u16]) -> Result<usize, Error> {
    check(block)?;
    if max_len(format, block).is_none_or(|len| len > out.len()) {
        return Err(invalid("The CSV output buffer is too short"));
    }
    let mut out = Out {
        buffer: out,
        len: 0,
    };
    let mut start = 0;
    for (&end, &flags) in block.ends.iter().zip(block.flags) {
        let end = end as usize;
        if flags & NO_VALUE == 0 {
            write_cell(format, &block.chars[start..end], flags, &mut out);
        }
        out.extend(if flags & ROW_END == 0 {
            format.delimiter
        } else {
            format.row_delimiter
        });
        start = end;
    }
    Ok(out.len)
}

/// The largest result for this many characters and cells, or `None` when it does not fit `usize`.
///
/// Every character, the apostrophe included, can become a line break replacement made of quotes.
pub fn max_len(format: &Format, block: &Block) -> Option<usize> {
    let cell = 2 * format.quote.len() + format.delimiter.len().max(format.row_delimiter.len()) + 2;
    let char = format.line_break.len().max(1).checked_mul(2)?;
    let chars = block.chars.len().checked_mul(char)?;
    chars.checked_add(block.ends.len().checked_mul(cell)?)
}

fn check(block: &Block) -> Result<(), Error> {
    if block.ends.len() != block.flags.len() {
        return Err(invalid(
            "The CSV block has different numbers of ends and flags",
        ));
    }
    let mut previous = 0;
    for &end in block.ends {
        if end < previous {
            return Err(invalid("The CSV cell ends must not decrease"));
        }
        previous = end;
    }
    if previous as usize != block.chars.len() {
        return Err(invalid("The last CSV cell must end where the text ends"));
    }
    if block.flags.iter().any(|flags| *flags > 0b1111) {
        return Err(invalid("Unknown CSV cell flag"));
    }
    Ok(())
}

fn invalid(message: &str) -> Error {
    Error::new(ErrorCode::InvalidArgument, message)
}

fn write_cell(format: &Format, text: &[u16], flags: u8, out: &mut Out) {
    let start = out.len;
    // The final text decides about quotes, so the opening one is written first and removed if not needed
    out.extend(format.quote);
    let body = out.len;

    let double = match format.quote {
        [quote] => Some(*quote),
        _ => None,
    };
    let mut quoted = flags & FORCE_QUOTES != 0;
    if flags & CHECK_FORMULA != 0 && starts_like_formula(text) {
        quoted |= out.push(u16::from(b'\''), double);
    }
    let replace = !format.line_break.is_empty() && text.contains(&LF);
    if replace || double.is_some_and(|quote| text.contains(&quote)) {
        quoted |= replace;
        let mut units = text.iter().copied().peekable();
        while let Some(unit) = units.next() {
            if replace && (unit == LF || unit == CR && units.next_if_eq(&LF).is_some()) {
                for &unit in format.line_break {
                    quoted |= out.push(unit, double);
                }
            } else {
                quoted |= out.push(unit, double);
            }
        }
    } else {
        out.extend(text);
    }

    if format.quote.is_empty() {
        return;
    }
    if quoted || needs_quotes(&out.buffer[body..out.len], format.delimiter) {
        out.extend(format.quote);
    } else {
        out.buffer.copy_within(body..out.len, start);
        out.len -= body - start;
    }
}

/// See <https://owasp.org/www-community/attacks/CSV_Injection>, the last four are full-width forms.
fn starts_like_formula(text: &[u16]) -> bool {
    const SIGNS: [char; 11] = [
        '=', '+', '-', '@', '\t', '\r', '\n', '\u{FF1D}', '\u{FF0B}', '\u{FF0D}', '\u{FF20}',
    ];
    text.first().is_some_and(|unit| {
        SIGNS
            .iter()
            .any(|sign| u32::from(*sign) == u32::from(*unit))
    })
}

fn needs_quotes(text: &[u16], delimiter: &[u16]) -> bool {
    let delimited = match delimiter {
        [] => true,
        [unit] => text.contains(unit),
        _ => text.windows(delimiter.len()).any(|part| part == delimiter),
    };
    delimited || text.is_empty() || text.contains(&LF) || text.contains(&CR)
}

struct Out<'a> {
    buffer: &'a mut [u16],
    len: usize,
}

impl Out<'_> {
    fn extend(&mut self, units: &[u16]) {
        let end = self.len + units.len();
        self.buffer[self.len..end].copy_from_slice(units);
        self.len = end;
    }

    /// Writes the unit, twice when it is a quote. Tells if it was one.
    fn push(&mut self, unit: u16, quote: Option<u16>) -> bool {
        let is_quote = quote == Some(unit);
        if is_quote {
            self.extend(&[unit]);
        }
        self.extend(&[unit]);
        is_quote
    }
}
