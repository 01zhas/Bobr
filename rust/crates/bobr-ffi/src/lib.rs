//! C ABI of the Bobr core for the existing Java client, version 1.
//!
//! All `unsafe` code of the workspace is here. The logic is in `bobr-core`.
//!
//! * The caller owns all buffers. They must stay valid for the whole call, and the output must not overlap the input.
//! * No pointer is kept after the call returns.
//! * Lengths are in elements of the buffer.
//! * On an error the caller must ignore the content of the output.
//! * A function that returns a length reports an error code as a negative number.
//! * A panic never crosses the boundary, it is reported as [`ERR_PANIC`].
//!
//! Any change to a signature, a code or a rule above needs a new [`ABI_VERSION`].
//!
//! The bridge is temporary. Callers, switches and removal: `BRIDGE.md`.

use std::panic::{AssertUnwindSafe, catch_unwind};

use bobr_core::csv::{Block, Format};

// With any other strategy catch_unwind does nothing and a panic stops the JVM
#[cfg(not(panic = "unwind"))]
compile_error!("bobr-ffi must be built with panic = \"unwind\"");

pub const ABI_VERSION: u32 = 1;

pub const OK: i32 = 0;
pub const ERR_NULL: i32 = 1;
pub const ERR_LENGTH: i32 = 2;
pub const ERR_PANIC: i32 = 3;

#[unsafe(no_mangle)]
pub extern "C" fn bobr_abi_version() -> u32 {
    ABI_VERSION
}

/// `dst_len` must be exactly `2 * src_len`.
///
/// # Safety
///
/// `src` must be readable for `src_len` bytes and `dst` writable for `dst_len` bytes,
/// and the two ranges must not overlap.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bobr_hex_encode_upper(
    src: *const u8,
    src_len: usize,
    dst: *mut u8,
    dst_len: usize,
) -> i32 {
    if src.is_null() || dst.is_null() {
        return ERR_NULL;
    }
    // Slices longer than isize::MAX are undefined behaviour, so check before creating them
    if src_len.checked_mul(2) != Some(dst_len) || dst_len > isize::MAX as usize {
        return ERR_LENGTH;
    }
    guard(|| {
        // SAFETY: pointers are not null, lengths are in range, the rest is the caller's contract
        let (src, dst) = unsafe {
            (
                std::slice::from_raw_parts(src, src_len),
                std::slice::from_raw_parts_mut(dst, dst_len),
            )
        };
        match bobr_core::hex::encode_upper(src, dst) {
            Ok(()) => OK,
            Err(_) => ERR_LENGTH,
        }
    })
}

/// Encodes a block of CSV cells and returns the number of written UTF-16 units or a negative error code.
///
/// `settings` holds the quote, the delimiter, the row delimiter and the line break replacement one after
/// another, `setting_ends` the four ends. Flags and the needed `out_len` are described in `bobr_core::csv`.
///
/// # Safety
///
/// `chars` must be readable for `chars_len` units, `ends` and `flags` for `cells` elements, `setting_ends`
/// for 4 elements and `settings` for as many units as its last element says. `out` must be writable for
/// `out_len` units and must not overlap the others.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bobr_csv_encode_block(
    chars: *const u16,
    chars_len: usize,
    ends: *const i32,
    flags: *const u8,
    cells: usize,
    settings: *const u16,
    setting_ends: *const i32,
    out: *mut u16,
    out_len: usize,
) -> i64 {
    if chars.is_null()
        || ends.is_null()
        || flags.is_null()
        || settings.is_null()
        || setting_ends.is_null()
        || out.is_null()
    {
        return -i64::from(ERR_NULL);
    }
    const MAX: usize = isize::MAX as usize;
    if chars_len > MAX / 2 || cells > MAX / 4 || out_len > MAX / 2 {
        return -i64::from(ERR_LENGTH);
    }
    let mut written = 0;
    let code = guard(|| {
        // SAFETY: pointers are not null, 4 elements are the caller's contract
        let &[quote, delimiter, row_delimiter, line_break] =
            unsafe { &*setting_ends.cast::<[i32; 4]>() };
        if quote < 0 || delimiter < quote || row_delimiter < delimiter || line_break < row_delimiter
        {
            return ERR_LENGTH;
        }
        // SAFETY: pointers are not null, lengths are in range, the rest is the caller's contract
        let (settings, block, out) = unsafe {
            (
                std::slice::from_raw_parts(settings, line_break as usize),
                Block {
                    chars: std::slice::from_raw_parts(chars, chars_len),
                    ends: std::slice::from_raw_parts(ends, cells),
                    flags: std::slice::from_raw_parts(flags, cells),
                },
                std::slice::from_raw_parts_mut(out, out_len),
            )
        };
        let format = Format {
            quote: &settings[..quote as usize],
            delimiter: &settings[quote as usize..delimiter as usize],
            row_delimiter: &settings[delimiter as usize..row_delimiter as usize],
            line_break: &settings[row_delimiter as usize..],
        };
        match bobr_core::csv::encode_block(&format, &block, out) {
            Ok(len) => {
                written = len as i64;
                OK
            }
            Err(_) => ERR_LENGTH,
        }
    });
    if code == OK {
        written
    } else {
        -i64::from(code)
    }
}

fn guard(call: impl FnOnce() -> i32) -> i32 {
    catch_unwind(AssertUnwindSafe(call)).unwrap_or(ERR_PANIC)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_through_abi() {
        let src = [0x00, 0x0A, 0xFF, 0x01];
        let mut dst = [0; 4];
        let code = unsafe { bobr_hex_encode_upper(src[1..].as_ptr(), 2, dst.as_mut_ptr(), 4) };
        assert_eq!(code, OK);
        assert_eq!(&dst, b"0AFF");
    }

    #[test]
    fn rejects_bad_arguments_without_touching_memory() {
        let src = [1; 2];
        let mut dst = [b'?'; 4];
        let (s, d) = (src.as_ptr(), dst.as_mut_ptr());
        unsafe {
            assert_eq!(bobr_hex_encode_upper(std::ptr::null(), 2, d, 4), ERR_NULL);
            assert_eq!(
                bobr_hex_encode_upper(s, 2, std::ptr::null_mut(), 4),
                ERR_NULL
            );
            assert_eq!(bobr_hex_encode_upper(s, 2, d, 3), ERR_LENGTH);
            assert_eq!(bobr_hex_encode_upper(s, usize::MAX, d, 4), ERR_LENGTH);
            // 2 * src_len fits usize but not isize
            let half = usize::MAX / 4 + 1;
            assert_eq!(bobr_hex_encode_upper(s, half, d, half * 2), ERR_LENGTH);
        }
        assert_eq!(dst, [b'?'; 4]);
    }

    #[test]
    fn encodes_csv_through_abi() {
        let encode = |chars: &str, ends: &[i32], flags: &[u8], setting_ends: [i32; 4], space| {
            let chars: Vec<u16> = chars.encode_utf16().collect();
            let settings: Vec<u16> = "\",\n".encode_utf16().collect();
            let mut out = vec![0; space];
            let len = unsafe {
                bobr_csv_encode_block(
                    chars.as_ptr(),
                    chars.len(),
                    ends.as_ptr(),
                    flags.as_ptr(),
                    ends.len(),
                    settings.as_ptr(),
                    setting_ends.as_ptr(),
                    out.as_mut_ptr(),
                    out.len(),
                )
            };
            usize::try_from(len)
                .map(|len| String::from_utf16(&out[..len]).unwrap())
                .map_err(|_| len)
        };
        // The example from the block contract in BOBR-51
        let (chars, ends, flags) = ("say \"hi\"42=1+1a,b", [8, 10, 10, 14, 17], [2, 0, 4, 2, 10]);
        let good = [1, 2, 3, 3];
        assert_eq!(
            encode(chars, &ends, &flags, good, 59).as_deref(),
            Ok("\"say \"\"hi\"\"\",42,,'=1+1,\"a,b\"\n")
        );
        let error = Err(-i64::from(ERR_LENGTH));
        assert_eq!(encode(chars, &ends, &flags, good, 58), error);
        assert_eq!(encode(chars, &ends, &flags, [1, 0, 3, 3], 59), error);
        assert_eq!(encode(chars, &ends, &flags, [-1, 2, 3, 3], 59), error);
        assert_eq!(encode(chars, &[8, 7, 10, 14, 17], &flags, good, 59), error);
        assert_eq!(encode(chars, &[8, 10, 10, 14, 18], &flags, good, 59), error);
        assert_eq!(encode(chars, &ends, &[2, 0, 4, 2, 16], good, 59), error);
    }

    #[test]
    fn rejects_null_and_huge_csv_arguments() {
        let (chars, ends, flags, mut out) = ([0; 4], [0; 4], [0; 4], [7; 4]);
        let (c, e, f, o) = (
            chars.as_ptr(),
            ends.as_ptr(),
            flags.as_ptr(),
            out.as_mut_ptr(),
        );
        let null = std::ptr::null();
        let huge = usize::MAX / 2;
        unsafe {
            for len in [
                bobr_csv_encode_block(null, 0, e, f, 1, c, e, o, 4),
                bobr_csv_encode_block(c, 0, std::ptr::null(), f, 1, c, e, o, 4),
                bobr_csv_encode_block(c, 0, e, std::ptr::null(), 1, c, e, o, 4),
                bobr_csv_encode_block(c, 0, e, f, 1, null, e, o, 4),
                bobr_csv_encode_block(c, 0, e, f, 1, c, std::ptr::null(), o, 4),
                bobr_csv_encode_block(c, 0, e, f, 1, c, e, std::ptr::null_mut(), 4),
            ] {
                assert_eq!(len, -i64::from(ERR_NULL));
            }
            for len in [
                bobr_csv_encode_block(c, huge, e, f, 1, c, e, o, 4),
                bobr_csv_encode_block(c, 0, e, f, huge, c, e, o, 4),
                bobr_csv_encode_block(c, 0, e, f, 1, c, e, o, huge),
            ] {
                assert_eq!(len, -i64::from(ERR_LENGTH));
            }
        }
        assert_eq!(out, [7; 4]);
    }

    #[test]
    fn turns_panic_into_code() {
        assert_eq!(guard(|| panic!("expected by the test")), ERR_PANIC);
    }
}
