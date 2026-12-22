//! Compares `matching_rows` with the rows that `RecordQuickFilter.java` recorded from the Java filter.

mod recorded;

use std::{env, fs};

use bobr_core::quick_filter::{Block, is_supported, matching_rows, matching_rows_ignoring_case};
use recorded::unescape;

fn utf16(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
}

type Search = fn(&[u16], &Block, &mut [i32]) -> Result<usize, bobr_core::Error>;

fn search(
    needle: &[u16],
    chars: &[u16],
    cell_ends: &[i32],
    row_ends: &[i32],
) -> Result<Vec<i32>, String> {
    search_with(matching_rows, needle, chars, cell_ends, row_ends)
}

fn search_with(
    matching_rows: Search,
    needle: &[u16],
    chars: &[u16],
    cell_ends: &[i32],
    row_ends: &[i32],
) -> Result<Vec<i32>, String> {
    let block = Block {
        chars,
        cell_ends,
        row_ends,
    };
    let mut out = vec![-1; row_ends.len()];
    match matching_rows(needle, &block, &mut out) {
        Ok(count) => {
            assert!(out[count..].iter().all(|row| *row == -1));
            out.truncate(count);
            Ok(out)
        }
        Err(error) => {
            assert!(out.iter().all(|row| *row == -1));
            Err(error.to_string())
        }
    }
}

#[test]
fn matches_the_java_filter() {
    // BOBR_QUICK_FILTER_CASES points to a longer recording, see rust/README.md.
    let path = env::var("BOBR_QUICK_FILTER_CASES").unwrap_or_else(|_| {
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/quick_filter.tsv"
        )
        .to_owned()
    });
    check_recording(path, matching_rows);
}

#[test]
fn matches_the_java_filter_that_ignores_case() {
    let path = env::var("BOBR_QUICK_FILTER_CASE_CASES").unwrap_or_else(|_| {
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/quick_filter_ignore_case.tsv"
        )
        .to_owned()
    });
    check_recording(path, matching_rows_ignoring_case);
}

/// Every code point that has another case, searched among all of them.
#[test]
fn finds_the_same_code_points_as_java() {
    let recorded = fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/quick_filter_case_pairs.tsv"
    ))
    .unwrap();
    let mut lines = recorded.split_terminator('\n');
    let codes: Vec<char> = lines.next().unwrap().chars().collect();
    for required in ['\u{130}', '\u{131}', 'ß', 'ſ', '\u{212a}', '\u{10400}'] {
        assert!(codes.contains(&required), "{required} is not recorded");
    }
    let mut cases = 0;
    for line in lines {
        let (needle, found) = line.split_once('\t').unwrap();
        // One row of one cell for each code point, with the same prefix as the searched text
        let prefix = if needle.chars().count() > 1 { "x" } else { "" };
        let (mut chars, mut cell_ends) = (Vec::new(), Vec::new());
        for code in &codes {
            chars.extend(utf16(&format!("{prefix}{code}")));
            cell_ends.push(chars.len() as i32);
        }
        let row_ends: Vec<i32> = (1..=codes.len() as i32).collect();
        let rows = search_with(
            matching_rows_ignoring_case,
            &utf16(needle),
            &chars,
            &cell_ends,
            &row_ends,
        )
        .unwrap();
        let rows: String = rows.iter().map(|row| codes[*row as usize]).collect();
        assert_eq!(rows, found, "{needle:?}");
        cases += 1;
    }
    assert_eq!(cases, 2 * codes.len());
}

#[test]
fn ignoring_case_keeps_unpaired_surrogates_and_checks_the_block() {
    // A lone high surrogate, a pair and a lone low surrogate around letters
    let chars = [
        0xD801,
        b'A' as u16,
        0xD801,
        0xDC00,
        0xDC00,
        b'B' as u16,
        0xD801,
    ];
    let found = search_with(
        matching_rows_ignoring_case,
        &utf16("\u{10428}"),
        &chars,
        &[2, 7],
        &[1, 2],
    );
    assert_eq!(found, Ok(vec![1]));
    let a = utf16("a");
    let broken = search_with(matching_rows_ignoring_case, &a, &a, &[2], &[1]);
    assert!(broken.is_err());
    let half = search_with(matching_rows_ignoring_case, &[0xD801], &a, &[1], &[1]);
    assert!(half.is_err());
}

fn check_recording(path: String, search_in_rust: Search) {
    let recorded = fs::read_to_string(path).unwrap();
    let (mut cases, mut kept) = (0, 0);
    for line in recorded.split_terminator('\n') {
        let fields: Vec<&str> = line.split('\t').collect();
        let expected: Vec<i32> = fields[1]
            .split_terminator(',')
            .map(|row| row.parse().unwrap())
            .collect();
        let (mut chars, mut cell_ends, mut row_ends) = (Vec::new(), Vec::new(), Vec::new());
        for row in &fields[2..] {
            for cell in unescape(row).split('\u{1f}') {
                chars.extend(utf16(cell));
                cell_ends.push(chars.len() as i32);
            }
            row_ends.push(cell_ends.len() as i32);
        }
        let needle = utf16(&unescape(fields[0]));
        let found = search_with(search_in_rust, &needle, &chars, &cell_ends, &row_ends);
        assert_eq!(found.as_ref(), Ok(&expected), "{line}");
        cases += 1;
        kept += expected.len();
    }
    assert!(cases > 200, "only {cases} cases");
    assert!(kept > 50, "only {kept} rows are kept");
}

#[test]
fn does_not_join_cells_or_rows() {
    // "ab" is split between cells and between rows, only the last row has it in one cell
    let chars = utf16("xaabbaab");
    let found = search(&utf16("ab"), &chars, &[3, 4, 5, 6, 8], &[1, 2, 4, 5]);
    assert_eq!(found, Ok(vec![3]));
}

#[test]
fn finds_text_at_every_position() {
    // Longer than one step of the search, the text is at each place and nowhere else
    for len in [1, 2, 3, 40] {
        let needle: Vec<u16> = (0..len).map(|unit| 0x430 + unit % 5).collect();
        for start in 0..100 {
            let mut chars = vec![0x430; 150];
            if len == 1 {
                chars.fill(b' ' as u16);
            }
            chars[start..start + needle.len()].copy_from_slice(&needle);
            let end = (start + needle.len()) as i32;
            // The border before the last unit: only a text of one unit is still whole, in the second cell
            let expected = if len == 1 { vec![1] } else { vec![] };
            let found = search(&needle, &chars, &[end - 1, 150], &[1, 2]);
            assert_eq!(found, Ok(expected), "{len} at {start}");
            let found = search(&needle, &chars, &[end, 150], &[1, 2]);
            assert_eq!(found, Ok(vec![0]), "{len} at {start}");
        }
    }
}

#[test]
fn empty_rows_and_blocks_have_no_matches() {
    let a = utf16("a");
    assert_eq!(search(&a, &[], &[], &[]), Ok(vec![]));
    assert_eq!(search(&a, &[], &[0, 0], &[0, 2, 2]), Ok(vec![]));
    assert_eq!(search(&a, &a, &[0, 1, 1], &[0, 0, 3, 3]), Ok(vec![2]));
}

#[test]
fn rejects_what_java_must_do() {
    assert!(!is_supported(&[]));
    assert!(!is_supported(&[0xD83D]));
    assert!(!is_supported(&[b'a' as u16, 0xDE00]));
    assert!(is_supported(&[0xD83D, 0xDE00]));
    assert!(search(&[], &[], &[], &[]).is_err());
}

#[test]
fn rejects_broken_blocks() {
    let text = utf16("abc");
    for (cells, rows) in [
        (&[2, 1, 3][..], &[3][..]),
        (&[-1, 3], &[2]),
        (&[2], &[1]),
        (&[4], &[1]),
        (&[3], &[]),
        (&[3], &[2]),
        (&[3], &[-1, 1]),
        (&[3], &[1, 0]),
    ] {
        assert!(
            search(&text, &text, cells, rows).is_err(),
            "{cells:?} {rows:?}"
        );
    }
    let block = Block {
        chars: &text,
        cell_ends: &[3],
        row_ends: &[1],
    };
    assert!(matching_rows(&text, &block, &mut []).is_err());
}
