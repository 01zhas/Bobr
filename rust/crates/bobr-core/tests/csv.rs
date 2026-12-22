//! Compares `encode_block` with the output that `RecordCsv.java` recorded from the Java original.

mod recorded;

use std::{env, fs};

use bobr_core::csv::{Block, Format, encode_block, max_len};
use recorded::unescape;

fn utf16(text: &str) -> Vec<u16> {
    unescape(text).encode_utf16().collect()
}

#[test]
fn matches_the_java_exporter() {
    // BOBR_CSV_CASES points to a longer recording, see rust/README.md.
    let path = env::var("BOBR_CSV_CASES").unwrap_or_else(|_| {
        concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/csv.tsv").to_owned()
    });
    let recorded = fs::read_to_string(path).unwrap();
    let mut cases = 0;
    for line in recorded.split_terminator('\n') {
        let fields: Vec<&str> = line.split('\t').collect();
        let settings: Vec<Vec<u16>> = fields[..4].iter().map(|field| utf16(field)).collect();
        let format = Format {
            quote: &settings[0],
            delimiter: &settings[1],
            row_delimiter: &settings[2],
            line_break: &settings[3],
        };
        let (mut chars, mut ends, mut flags) = (Vec::new(), Vec::new(), Vec::new());
        for cell in fields[5..].chunks(2) {
            flags.push(cell[0].parse().unwrap());
            chars.extend(utf16(cell[1]));
            ends.push(chars.len() as i32);
        }
        let block = Block {
            chars: &chars,
            ends: &ends,
            flags: &flags,
        };
        let mut out = vec![0; max_len(&format, &block).unwrap()];
        let len = encode_block(&format, &block, &mut out).unwrap();
        assert_eq!(
            String::from_utf16_lossy(&out[..len]),
            unescape(fields[4]),
            "{line}"
        );
        cases += 1;
    }
    assert!(cases > 200, "only {cases} cases");
}

/// Quotes only, the longest settings: nothing may be written past the promised length.
#[test]
fn worst_case_fits_max_len() {
    let quote = [b'\'' as u16];
    let line_break = [quote[0]; 16];
    let format = Format {
        quote: &quote,
        delimiter: &[b',' as u16; 16],
        row_delimiter: &[],
        line_break: &line_break,
    };
    let block = Block {
        chars: &[b'\n' as u16; 5],
        ends: &[5],
        flags: &[2],
    };
    let mut out = vec![0; max_len(&format, &block).unwrap()];
    let len = encode_block(&format, &block, &mut out).unwrap();
    assert_eq!(len, out.len());
}

/// Java strings may hold half of a surrogate pair.
#[test]
fn keeps_unpaired_surrogates() {
    let format = Format {
        quote: &[b'"' as u16],
        delimiter: &[b',' as u16],
        row_delimiter: &[b'\n' as u16],
        line_break: &[],
    };
    let block = Block {
        chars: &[0xD83D, 0xDE00, 0xDE00, 0xD83D],
        ends: &[1, 4],
        flags: &[0, 8],
    };
    let mut out = [0; 20];
    let len = encode_block(&format, &block, &mut out).unwrap();
    assert_eq!(
        out[..len],
        [0xD83D, b',' as u16, 0xDE00, 0xDE00, 0xD83D, b'\n' as u16]
    );
}

/// `line.contains("")` is true in Java. The exporter replaces an empty setting, so the recording has no such case.
#[test]
fn empty_delimiter_quotes_every_value() {
    let format = Format {
        quote: &[b'"' as u16],
        delimiter: &[],
        row_delimiter: &[],
        line_break: &[],
    };
    let block = Block {
        chars: &[b'a' as u16],
        ends: &[1],
        flags: &[0],
    };
    let mut out = [0; 10];
    let len = encode_block(&format, &block, &mut out).unwrap();
    assert_eq!(String::from_utf16_lossy(&out[..len]), "\"a\"");
}
