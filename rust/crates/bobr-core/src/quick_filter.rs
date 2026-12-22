//! Quick filter of loaded rows: a row stays when the text of any of its cells contains the searched text.
//!
//! The exact search and the search that ignores case are here. Whole words and regular expressions follow
//! `java.util.regex` and stay in Java. Text is UTF-16 because that is what the Java client has.

use crate::{Error, ErrorCode};

mod fold_table;

use fold_table::FOLD;

/// [`FOLD`] of the first 65536 code points as a direct lookup.
static BMP: [u16; 0x10000] = bmp_table();

/// The only text that Java compares exactly when case is ignored: a single `ß` does not find `ẞ`, a longer text does.
const SHARP_S: u16 = 0xDF;

pub struct Block<'a> {
    /// Texts of all cells one after another. Cells without a value or with an empty text may be left out.
    pub chars: &'a [u16],
    /// The end of each cell in `chars`.
    pub cell_ends: &'a [i32],
    /// The end of each row in `cell_ends`.
    pub row_ends: &'a [i32],
}

/// Tells if [`matching_rows`] finds the same as the Java filter.
///
/// The same holds for [`matching_rows_ignoring_case`].
///
/// Java compares code points, so half of a surrogate pair does not match inside of a whole pair.
pub fn is_supported(needle: &[u16]) -> bool {
    !needle.is_empty() && char::decode_utf16(needle.iter().copied()).all(|char| char.is_ok())
}

/// Writes the indexes of matching rows to `out` in ascending order and returns their number.
///
/// `out` must have a place for every row and is not changed on an error.
pub fn matching_rows(needle: &[u16], block: &Block, out: &mut [i32]) -> Result<usize, Error> {
    if !is_supported(needle) {
        return Err(invalid("The searched text is empty or not valid UTF-16"));
    }
    check_ends(block.cell_ends, block.chars.len())?;
    check_ends(block.row_ends, block.cell_ends.len())?;
    if out.len() < block.row_ends.len() {
        return Err(invalid("The output for matching rows is too short"));
    }

    let (mut count, mut cell, mut row, mut from) = (0, 0, 0, 0);
    // The whole block is searched at once, borders are looked at only when something is found
    while let Some(start) = find(block.chars, needle, from) {
        while block.cell_ends[cell] as usize <= start {
            cell += 1;
        }
        if start + needle.len() > block.cell_ends[cell] as usize {
            // Begins in one cell and ends in another
            from = start + 1;
            continue;
        }
        while block.row_ends[row] as usize <= cell {
            row += 1;
        }
        out[count] = row as i32;
        count += 1;
        // The rest of the row does not matter
        from = block.cell_ends[block.row_ends[row] as usize - 1] as usize;
    }
    Ok(count)
}

/// [`matching_rows`] without regard to case, as Java does it with `CASE_INSENSITIVE | UNICODE_CASE`.
///
/// Two code points are equal when `toLowerCase(toUpperCase(c))` of Java is the same. The full case rules of
/// Unicode, which `str::to_lowercase` follows, give other rows.
pub fn matching_rows_ignoring_case(
    needle: &[u16],
    block: &Block,
    out: &mut [i32],
) -> Result<usize, Error> {
    if needle == [SHARP_S] {
        return matching_rows(needle, block, out);
    }
    // Folding keeps the length of every code point, so the ends of cells stay where they are
    let block = Block {
        chars: &fold(block.chars),
        ..*block
    };
    matching_rows(&fold(needle), &block, out)
}

/// The form under which Java compares a code point when case is ignored:
/// `Character.toLowerCase(Character.toUpperCase(c))`.
pub fn fold_char(c: char) -> char {
    let code = u32::from(c);
    let folded = if code < 0x10000 {
        u32::from(BMP[code as usize])
    } else {
        FOLD.binary_search_by_key(&code, |pair| pair.0)
            .map_or(code, |found| FOLD[found].1)
    };
    char::from_u32(folded).unwrap_or(c)
}

/// The other characters which are equal to `c` when case is ignored.
pub fn case_variants(c: char) -> Vec<char> {
    let folded = fold_char(c);
    let sources = FOLD
        .iter()
        .filter(|pair| pair.1 == u32::from(folded))
        .filter_map(|pair| char::from_u32(pair.0));
    std::iter::once(folded)
        .chain(sources)
        .filter(|other| *other != c)
        .collect()
}

/// The characters outside of `range` which Java takes for it when case is ignored: those whose
/// upper case, or the lower case of that, lies inside. It is not [`case_variants`] of every
/// member: `[A-Z]` does not match `İ`, although `i` does.
pub fn range_case_variants(range: std::ops::RangeInclusive<char>) -> Vec<char> {
    // Character.toUpperCase maps one character to one
    let upper = |c: char| {
        let mut mapped = c.to_uppercase();
        match (mapped.next(), mapped.next()) {
            (Some(one), None) => one,
            _ => c,
        }
    };
    let mut variants: Vec<char> = FOLD
        .iter()
        .flat_map(|pair| [pair.0, pair.1])
        .filter_map(char::from_u32)
        .filter(|c| {
            !range.contains(c) && (range.contains(&upper(*c)) || range.contains(&fold_char(*c)))
        })
        .collect();
    variants.sort_unstable();
    variants.dedup();
    variants
}

/// Replaces every code point by its folded form. Unpaired surrogates pass unchanged.
fn fold(text: &[u16]) -> Vec<u16> {
    let mut folded: Vec<u16> = text.iter().map(|unit| BMP[*unit as usize]).collect();
    // Code points above the BMP take two units, the table left them as they are
    let mut index = 0;
    while index + 1 < text.len() {
        let (high, low) = (text[index], text[index + 1]);
        if (0xD800..0xDC00).contains(&high) && (0xDC00..0xE000).contains(&low) {
            let code = 0x10000 + ((u32::from(high) - 0xD800) << 10) + (u32::from(low) - 0xDC00);
            if let Ok(found) = FOLD.binary_search_by_key(&code, |pair| pair.0) {
                let code = FOLD[found].1 - 0x10000;
                folded[index] = 0xD800 + (code >> 10) as u16;
                folded[index + 1] = 0xDC00 + (code & 0x3FF) as u16;
            }
            index += 2;
        } else {
            index += 1;
        }
    }
    folded
}

const fn bmp_table() -> [u16; 0x10000] {
    let mut table = [0; 0x10000];
    let mut unit = 0;
    while unit < table.len() {
        table[unit] = unit as u16;
        unit += 1;
    }
    let mut pair = 0;
    while pair < FOLD.len() && FOLD[pair].0 < 0x10000 {
        table[FOLD[pair].0 as usize] = FOLD[pair].1 as u16;
        pair += 1;
    }
    table
}

fn check_ends(ends: &[i32], len: usize) -> Result<(), Error> {
    if ends.first().is_some_and(|end| *end < 0) || !ends.is_sorted() {
        return Err(invalid("The ends must not decrease"));
    }
    if ends.last().map_or(0, |end| *end as usize) != len {
        return Err(invalid("The last end must be the end of the data"));
    }
    Ok(())
}

fn invalid(message: &str) -> Error {
    Error::new(ErrorCode::InvalidArgument, message)
}

/// Finds the first occurrence that starts at `from` or later.
///
/// Compares the first and the last unit at many positions at once. The compiler turns the inner loop into SIMD.
fn find(text: &[u16], needle: &[u16], from: usize) -> Option<usize> {
    const STEP: usize = 32;
    let (first, last) = (needle[0], needle[needle.len() - 1]);
    let text = &text[from..];
    let starts = (text.len() + 1).checked_sub(needle.len())?;
    let (heads, tails) = (&text[..starts], &text[needle.len() - 1..]);
    for (index, (heads, tails)) in heads.chunks(STEP).zip(tails.chunks(STEP)).enumerate() {
        let hit = heads
            .iter()
            .zip(tails)
            .fold(false, |hit, (a, b)| hit | ((*a == first) & (*b == last)));
        if hit {
            let base = index * STEP;
            for start in base..base + heads.len() {
                if text[start..].starts_with(needle) {
                    return Some(from + start);
                }
            }
        }
    }
    None
}
