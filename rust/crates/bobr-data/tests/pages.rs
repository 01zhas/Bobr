use std::io::Read;

use bobr_core::Error;
use bobr_data::{Change, Lob, LobPreview, LobSource, Refused, RowId, Table, Value};

fn rows(range: std::ops::Range<i64>) -> Vec<Vec<Value>> {
    range
        .map(|i| vec![Value::Int(i), Value::Text(format!("row {i}"))])
        .collect()
}

/// Two pages of three rows.
fn table() -> Table {
    let mut table = Table::new(2, 1 << 20);
    table.append(rows(0..3)).unwrap();
    table.append(rows(3..6)).unwrap();
    table
}

fn text(value: &str) -> Value {
    Value::Text(value.into())
}

fn edited(table: &Table) -> Vec<(RowId, usize, Value, bool)> {
    table
        .changes()
        .into_iter()
        .flat_map(|change| match change {
            Change::Edited(row, cells) => cells
                .into_iter()
                .map(|c| (row, c.column, c.value.clone(), c.conflict))
                .collect(),
            _ => Vec::new(),
        })
        .collect()
}

#[test]
fn a_full_table_returns_the_rows_and_takes_them_after_an_unload() {
    let mut table = Table::new(2, 100);
    table.append(rows(0..3)).unwrap();
    let used = table.used();
    let Err(Refused::Full(back)) = table.append(rows(3..6)) else {
        panic!("the limit is not kept");
    };
    assert_eq!(back, rows(3..6));
    assert_eq!((table.used(), table.received()), (used, 3));
    table.unload(0);
    assert_eq!(table.used(), 0);
    table.append(back).unwrap();
    assert_eq!((table.loaded_pages(), table.received()), (1, 6));
}

#[test]
fn a_row_with_a_wrong_number_of_values_changes_nothing() {
    let mut table = table();
    let result = table.append(vec![vec![Value::Null]]);
    assert!(matches!(result, Err(Refused::Invalid(_))));
    assert_eq!((table.received(), table.order().len()), (6, 6));
}

#[test]
fn the_total_is_unknown_until_somebody_says() {
    let mut table = table();
    assert_eq!(table.total(), None);
    table.finish();
    assert_eq!(table.total(), Some(6));
    table.set_total(100);
    assert_eq!(table.total(), Some(100));
}

#[test]
fn unload_reload_and_more_pages_keep_edits_on_their_rows() {
    let mut table = table();
    let first: Vec<_> = table.page_rows(0).collect();
    table.set(first[1], 1, text("mine")).unwrap();
    table.remove(first[2]).unwrap();
    table.unload(0);
    assert_eq!(table.row(first[1]), None);
    table.append(rows(6..9)).unwrap();
    assert_eq!(table.reload(0, rows(0..3)).unwrap(), []);
    assert_eq!(table.row(first[0]).unwrap(), rows(0..1)[0]);
    assert_eq!(table.row(first[1]).unwrap(), [Value::Int(1), text("mine")]);
    assert_eq!(table.original(first[1]).unwrap(), rows(1..2)[0]);
    assert!(table.is_removed(first[2]));
    assert_eq!(edited(&table), [(first[1], 1, text("mine"), false)]);
}

#[test]
fn a_reload_needs_an_unloaded_page_of_the_same_size() {
    let mut table = table();
    assert!(table.reload(0, rows(0..3)).is_err());
    table.unload(0);
    assert!(table.reload(0, rows(0..2)).is_err());
    assert!(table.reload(2, rows(0..3)).is_err());
}

#[test]
fn a_sorted_order_does_not_move_edits() {
    let mut table = table();
    let ids = table.order().to_vec();
    table.set(ids[0], 1, text("mine")).unwrap();
    let reversed: Vec<_> = ids.iter().rev().copied().collect();
    table.set_order(reversed.clone()).unwrap();
    assert_eq!(table.order(), reversed);
    assert_eq!(table.row(ids[0]).unwrap()[1], text("mine"));
    assert!(table.set_order(vec![ids[0], ids[0]]).is_err());
    assert_eq!(table.order(), reversed);
    table.append(rows(6..7)).unwrap();
    assert_eq!(table.order().len(), 7);
}

#[test]
fn the_original_value_removes_the_edit() {
    let mut table = table();
    let row = table.order()[1];
    assert!(!table.set(row, 0, Value::Int(1)).unwrap());
    assert!(table.set(row, 0, Value::Int(2)).unwrap());
    // 1.00 is the number 1, as compareDataValues says
    let one = Value::parse_number("1.00", bobr_data::NumberKind::Decimal).unwrap();
    assert!(table.set(row, 0, one).unwrap());
    assert!(!table.is_dirty());
    assert!(table.set(row, 1, text("")).unwrap());
    assert!(table.set(row, 1, Value::Null).unwrap());
    assert_eq!(table.row(row).unwrap()[1], Value::Null);
    table.reset(row, 1);
    assert!(!table.is_dirty());
}

#[test]
fn new_and_removed_rows() {
    let mut table = table();
    let kept = table.order()[0];
    let new = table.add(1, vec![Value::Null, Value::Null]).unwrap();
    assert_eq!(table.order()[1], new);
    table.set(new, 1, text("new")).unwrap();
    assert!(matches!(&table.changes()[..], [Change::Added(row, values)]
        if *row == new && values[1] == text("new")));
    table.remove(new).unwrap();
    assert_eq!((table.order().len(), table.is_dirty()), (6, false));

    table.set(kept, 1, text("mine")).unwrap();
    table.remove(kept).unwrap();
    assert!(table.set(kept, 1, text("other")).is_err());
    assert!(matches!(&table.changes()[..], [Change::Removed(row)] if *row == kept));
    table.reset_row(kept);
    assert!(!table.is_dirty());

    table.add(0, vec![Value::Null, Value::Null]).unwrap();
    table.set(kept, 1, text("mine")).unwrap();
    table.reset_all();
    assert_eq!((table.order().len(), table.is_dirty()), (6, false));
}

#[test]
fn a_refresh_shows_conflicts_and_keeps_the_edit() {
    let mut table = table();
    let row = table.order()[4];
    table.set(row, 1, text("mine")).unwrap();
    // Nothing changed in the database
    assert_eq!(table.refresh_row(row, rows(4..5).remove(0)).unwrap(), []);
    let theirs = vec![Value::Int(4), text("theirs")];
    assert_eq!(table.refresh_row(row, theirs.clone()).unwrap(), [(row, 1)]);
    assert_eq!(table.original(row).unwrap(), theirs);
    assert_eq!(edited(&table), [(row, 1, text("mine"), true)]);
    // The user chooses again
    table.set(row, 1, text("mine")).unwrap();
    assert_eq!(edited(&table), [(row, 1, text("mine"), false)]);
    // The database holds the same as the edit: nothing is left to write
    let saved = vec![Value::Int(4), text("mine")];
    assert_eq!(table.refresh_row(row, saved).unwrap(), []);
    assert!(!table.is_dirty());
    assert_eq!(table.row(table.order()[3]).unwrap(), rows(3..4)[0]);
}

/// Serves bytes `id` repeated `length` times and counts what was asked.
struct Source {
    length: u64,
    reads: usize,
    largest: usize,
}

impl LobSource for Source {
    fn read(&mut self, id: u64, offset: u64, buffer: &mut [u8]) -> Result<usize, Error> {
        self.reads += 1;
        self.largest = self.largest.max(buffer.len());
        let count = buffer.len().min((self.length - offset) as usize);
        buffer[..count].fill(id as u8);
        Ok(count)
    }
}

fn lob(id: u64) -> Value {
    Value::Lob(Lob {
        id,
        length: Some(1 << 30),
        preview: LobPreview::Bytes(vec![id as u8; 8]),
    })
}

#[test]
fn a_preview_reads_nothing_and_the_content_comes_in_pieces() {
    let mut table = Table::new(2, 1 << 20);
    let nested = Value::Array(vec![lob(8)]);
    table.append(vec![vec![lob(7), nested]]).unwrap();
    let row = table.order()[0];
    let mut source = Source {
        length: 20_000,
        reads: 0,
        largest: 0,
    };
    let Some(Value::Lob(shown)) = table.row(row).map(|mut r| r.remove(0)) else {
        panic!("not a LOB");
    };
    assert_eq!(shown.preview, LobPreview::Bytes(vec![7; 8]));
    assert!(table.used() < 200, "the page holds only the preview");
    assert_eq!(source.reads, 0);

    let mut stream = table.open_lob(row, 0, &mut source).unwrap();
    let mut piece = [0; 4096];
    let mut total = 0;
    loop {
        let count = stream.read(&mut piece).unwrap();
        if count == 0 {
            break;
        }
        assert!(piece[..count].iter().all(|b| *b == 7));
        total += count;
    }
    assert_eq!((total, source.largest), (20_000, 4096));
    assert!(table.open_lob(row, 1, &mut source).is_none());

    assert!(table.take_released().is_empty());
    table.unload(0);
    assert_eq!(table.take_released(), [7, 8]);
    assert!(table.open_lob(row, 0, &mut source).is_none());
}

#[test]
fn handles_are_released_on_refresh_and_close() {
    let mut table = Table::new(1, 1 << 20);
    table.append(vec![vec![lob(1)], vec![lob(2)]]).unwrap();
    let row = table.order()[0];
    table.refresh_row(row, vec![lob(3)]).unwrap();
    assert_eq!(table.take_released(), [1]);
    assert_eq!(table.close(), [3, 2]);
}

#[test]
fn a_lob_edit_is_in_conflict_after_a_refresh() {
    let mut table = Table::new(1, 1 << 20);
    table.append(vec![vec![lob(1)]]).unwrap();
    let row = table.order()[0];
    table.set(row, 0, Value::Bytes(vec![0])).unwrap();
    // Equal previews do not prove equal content
    assert_eq!(table.refresh_row(row, vec![lob(1)]).unwrap(), [(row, 0)]);
}

#[test]
fn an_unknown_value_cannot_be_edited() {
    let mut table = Table::new(1, 1 << 20);
    let opaque = Value::Opaque(bobr_data::Opaque {
        provider: "p".into(),
        type_name: "t".into(),
        text: None,
    });
    table.append(vec![vec![opaque]]).unwrap();
    let row = table.order()[0];
    assert!(table.set(row, 0, Value::Null).is_err());
    assert!(table.set(row, 1, Value::Null).is_err());
}
