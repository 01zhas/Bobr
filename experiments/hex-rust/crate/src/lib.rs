//! Upper-case hex encoding for Bobr.
//!
//! This file holds the safe logic. The C ABI, and all `unsafe` code, is in [`ffi`].

pub mod ffi;

/// The output buffer is not exactly twice as long as the input.
#[derive(Debug, PartialEq, Eq)]
pub struct BadOutputLength;

/// Writes two upper-case ASCII hex digits to `dst` for each byte of `src`.
///
/// `dst` is not changed when the lengths do not match.
pub fn encode_upper(src: &[u8], dst: &mut [u8]) -> Result<(), BadOutputLength> {
    if src.len().checked_mul(2) != Some(dst.len()) {
        return Err(BadOutputLength);
    }
    const_hex::encode_to_slice_upper(src, dst).map_err(|_| BadOutputLength)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reference(src: &[u8]) -> Vec<u8> {
        src.iter()
            .flat_map(|b| format!("{b:02X}").into_bytes())
            .collect()
    }

    fn encode(src: &[u8]) -> Vec<u8> {
        let mut dst = vec![0; src.len() * 2];
        encode_upper(src, &mut dst).unwrap();
        dst
    }

    #[test]
    fn encodes_every_byte_value() {
        let src: Vec<u8> = (0..=255).collect();
        assert_eq!(encode(&src), reference(&src));
    }

    #[test]
    fn matches_reference_around_simd_block_sizes() {
        // xorshift with a fixed seed: no dependency is needed for test data
        let mut state = 0x9E37_79B9_7F4A_7C15_u64;
        let data: Vec<u8> = (0..600)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                state as u8
            })
            .collect();
        for start in 0..33 {
            for len in 0..300 {
                let src = &data[start..start + len];
                assert_eq!(encode(src), reference(src), "start {start}, len {len}");
            }
        }
    }

    #[test]
    fn rejects_wrong_output_length() {
        let mut dst = [b'?'; 5];
        assert_eq!(encode_upper(&[1, 2], &mut dst), Err(BadOutputLength));
        assert_eq!(dst, [b'?'; 5]);
    }
}
