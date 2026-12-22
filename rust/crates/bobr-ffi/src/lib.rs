//! C ABI of the Bobr core for the existing Java client, version 1.
//!
//! All `unsafe` code of the workspace is here. The logic is in `bobr-core`.
//!
//! * The caller owns both buffers. They must stay valid for the whole call and must not overlap.
//! * No pointer is kept after the call returns.
//! * Lengths are in bytes and `dst_len` must be exactly `2 * src_len`.
//! * On any code other than [`OK`] the caller must ignore the content of `dst`.
//! * A panic never crosses the boundary, it is reported as [`ERR_PANIC`].
//!
//! Any change to a signature, a code or a rule above needs a new [`ABI_VERSION`].
//!
//! The bridge is temporary. Callers, switches and removal: `BRIDGE.md`.

use std::panic::{AssertUnwindSafe, catch_unwind};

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
    fn turns_panic_into_code() {
        assert_eq!(guard(|| panic!("expected by the test")), ERR_PANIC);
    }
}
