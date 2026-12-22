//! Quick filter of loaded rows: a row stays when the text of any of its cells contains the searched text.
//!
//! Only the exact search is here. Ignoring case, whole words and regular expressions follow `java.util.regex`
//! and stay in Java. Text is UTF-16 because that is what the Java client has.

use crate::{Error, ErrorCode};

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
