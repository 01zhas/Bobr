//! The rules of buffers, codes and panics are the ones of `rust/crates/bobr-ffi/src/lib.rs`.

use std::panic::{AssertUnwindSafe, catch_unwind};

use bobr_core::quick_filter::{Block, matching_rows, matching_rows_ignoring_case};

const ERR_NULL: i64 = -1;
const ERR_LENGTH: i64 = -2;
const ERR_PANIC: i64 = -3;

/// Writes the indexes of matching rows to `out` and returns their number or a negative error code.
/// Case is ignored when `ignore_case` is not zero.
///
/// # Safety
///
/// `needle` must be readable for `needle_len` units, `chars` for `chars_len` units, `cell_ends` for `cells`
/// and `row_ends` for `rows` elements. `out` must be writable for `rows` elements and must not overlap the others.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quick_filter_block(
    needle: *const u16,
    needle_len: usize,
    chars: *const u16,
    chars_len: usize,
    cell_ends: *const i32,
    cells: usize,
    row_ends: *const i32,
    rows: usize,
    out: *mut i32,
    ignore_case: i32,
) -> i64 {
    if needle.is_null()
        || chars.is_null()
        || cell_ends.is_null()
        || row_ends.is_null()
        || out.is_null()
    {
        return ERR_NULL;
    }
    const MAX: usize = isize::MAX as usize / 4;
    if needle_len > MAX || chars_len > MAX || cells > MAX || rows > MAX {
        return ERR_LENGTH;
    }
    catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: pointers are not null, lengths are in range, the rest is the caller's contract
        let (needle, block, out) = unsafe {
            (
                std::slice::from_raw_parts(needle, needle_len),
                Block {
                    chars: std::slice::from_raw_parts(chars, chars_len),
                    cell_ends: std::slice::from_raw_parts(cell_ends, cells),
                    row_ends: std::slice::from_raw_parts(row_ends, rows),
                },
                std::slice::from_raw_parts_mut(out, rows),
            )
        };
        let search = if ignore_case == 0 {
            matching_rows
        } else {
            matching_rows_ignoring_case
        };
        search(needle, &block, out).map_or(ERR_LENGTH, |count| count as i64)
    }))
    .unwrap_or(ERR_PANIC)
}
