//! The rules of buffers, codes and panics are the ones of `rust/crates/bobr-ffi/src/lib.rs`.

use std::panic::{AssertUnwindSafe, catch_unwind};

use bobr_core::local_order::{Key, order};

const ERR_NULL: i32 = -1;
const ERR_LENGTH: i32 = -2;
const ERR_PANIC: i32 = -3;

/// Writes the indexes of `rows` rows to `out` in their new order and returns 0 or a negative error code.
///
/// `values` and `nulls` hold `rows` elements for each of `keys` columns, one column after another.
///
/// # Safety
///
/// `values` and `nulls` must be readable for `keys * rows` elements and `descending` for `keys`.
/// `out` must be writable for `rows` elements and must not overlap the others.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn order_rows(
    values: *const i64,
    nulls: *const u8,
    descending: *const u8,
    keys: usize,
    rows: usize,
    out: *mut i32,
) -> i32 {
    if values.is_null() || nulls.is_null() || descending.is_null() || out.is_null() {
        return ERR_NULL;
    }
    let cells = keys.checked_mul(rows);
    let Some(cells) = cells.filter(|&cells| cells <= isize::MAX as usize / 8) else {
        return ERR_LENGTH;
    };
    if rows > i32::MAX as usize || keys > i32::MAX as usize {
        return ERR_LENGTH;
    }
    catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: pointers are not null, lengths are in range, the rest is the caller's contract
        let (values, nulls, descending, out) = unsafe {
            (
                std::slice::from_raw_parts(values, cells),
                std::slice::from_raw_parts(nulls, cells),
                std::slice::from_raw_parts(descending, keys),
                std::slice::from_raw_parts_mut(out, rows),
            )
        };
        let keys: Vec<Key> = descending
            .iter()
            .enumerate()
            .map(|(key, &descending)| Key {
                values: &values[key * rows..(key + 1) * rows],
                nulls: &nulls[key * rows..(key + 1) * rows],
                descending: descending != 0,
            })
            .collect();
        order(&keys, out).map_or(ERR_LENGTH, |()| 0)
    }))
    .unwrap_or(ERR_PANIC)
}
