//! Local ordering of loaded rows by integer columns, as `ResultSetModel.resetOrderingImpl` does it.
//!
//! Only integer keys are here: text, decimals, floating point and comparators of value handlers
//! follow Java rules and stay in Java.

use std::cmp::Ordering;

use crate::{Error, ErrorCode};

/// One ordering column.
pub struct Key<'a> {
    pub values: &'a [i64],
    /// Not zero means that the row has no value, its entry in `values` is not looked at.
    pub nulls: &'a [u8],
    pub descending: bool,
}

/// Writes the indexes of the rows to `out` in their new order.
///
/// Rows come in their original order, rows with equal keys keep it. NULL is after all values,
/// and before them when the key is descending. `out` is not changed on an error.
pub fn order(keys: &[Key], out: &mut [i32]) -> Result<(), Error> {
    let rows = out.len();
    if i32::try_from(rows).is_err()
        || keys
            .iter()
            .any(|key| key.values.len() != rows || key.nulls.len() != rows)
    {
        return Err(Error::new(
            ErrorCode::InvalidArgument,
            "Every ordering key must have one value for each row",
        ));
    }
    for (index, place) in out.iter_mut().enumerate() {
        *place = index as i32;
    }
    // The index breaks ties, so the sort needs no extra memory to be stable
    out.sort_unstable_by(|&a, &b| compare(keys, a as usize, b as usize).then(a.cmp(&b)));
    Ok(())
}

fn compare(keys: &[Key], a: usize, b: usize) -> Ordering {
    for key in keys {
        let order = match (key.nulls[a] != 0, key.nulls[b] != 0) {
            (true, true) => Ordering::Equal,
            (true, false) => Ordering::Greater,
            (false, true) => Ordering::Less,
            (false, false) => key.values[a].cmp(&key.values[b]),
        };
        if order != Ordering::Equal {
            return if key.descending {
                order.reverse()
            } else {
                order
            };
        }
    }
    Ordering::Equal
}
