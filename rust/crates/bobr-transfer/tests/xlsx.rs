//! The workbook is read back by another library.

use std::collections::BTreeMap;
use std::io::Cursor;

use bobr_core::Error;
use bobr_data::{Date, LobSource, Value};
use bobr_transfer::Column;
use bobr_transfer::formats::{Context, Kind, create};
use calamine::{Data, Reader, Xlsx};

struct NoLobs;

impl LobSource for NoLobs {
    fn read(&mut self, _: u64, _: u64, _: &mut [u8]) -> Result<usize, Error> {
        Ok(0)
    }
}

fn workbook(properties: &[(&str, &str)], rows: &[Vec<Value>]) -> Xlsx<Cursor<Vec<u8>>> {
    let properties: BTreeMap<String, String> = properties
        .iter()
        .map(|(id, value)| ((*id).to_owned(), (*value).to_owned()))
        .collect();
    let context = Context {
        table: "t/1".into(),
        ..Context::default()
    };
    let mut format = create(Kind::Xlsx, &properties, context).unwrap();
    let columns = ["id", "note"].map(|name| Column { name: name.into() });
    let mut out = Vec::new();
    format.header(&columns, &mut out).unwrap();
    for row in rows {
        format.row(&columns, row, &mut NoLobs, &mut out).unwrap();
    }
    format.footer(&columns, &mut out).unwrap();
    Xlsx::new(Cursor::new(out)).unwrap()
}

fn text(value: &str) -> Value {
    Value::Text(value.into())
}

#[test]
fn values_keep_their_types_and_digits() {
    let date = Date::new(2026, 1, 31).unwrap();
    let rows = [
        vec![Value::Int(7), text("=1+1")],
        vec![Value::Int(1_234_567_890_123_456_789), text("007")],
        vec![Value::Double(1.5), Value::Bool(true)],
        vec![Value::Date(date), Value::Null],
        vec![
            Value::Date(Date::new(1899, 12, 31).unwrap()),
            Value::Array(vec![Value::Array(vec![Value::Int(1)])]),
        ],
        vec![Value::Int(0), text(&"я".repeat(40_000))],
    ];
    let mut book = workbook(&[], &rows);
    assert_eq!(book.sheet_names(), ["Sheet1"]);
    let sheet = book.worksheet_range("Sheet1").unwrap();
    let at = |row, column| sheet.get_value((row, column)).cloned().unwrap();
    assert_eq!(at(0, 1), Data::String("note".into()));
    assert_eq!(at(1, 0), Data::Float(7.0));
    assert_eq!(at(1, 1), Data::String("=1+1".into()));
    assert_eq!(at(2, 0), Data::String("1234567890123456789".into()));
    assert_eq!(at(2, 1), Data::String("007".into()));
    assert_eq!(at(3, 1), Data::Bool(true));
    assert!(matches!(at(4, 0), Data::DateTime(_)), "{:?}", at(4, 0));
    assert_eq!(at(5, 0), Data::String("1899-12-31".into()));
    assert!(matches!(at(6, 1), Data::String(s) if s.chars().count() == 32_767));
    assert!(
        book.worksheet_formula("Sheet1")
            .unwrap()
            .used_cells()
            .next()
            .is_none()
    );
}

#[test]
fn a_full_sheet_is_followed_by_another() {
    let rows: Vec<_> = (0..5).map(|i| vec![Value::Int(i), text("a")]).collect();
    let mut book = workbook(
        &[
            ("splitByRowCount", "3"),
            ("useDefaultSpreadsheetNames", "false"),
            ("rownumber", "true"),
        ],
        &rows,
    );
    assert_eq!(book.sheet_names(), ["t_1", "t_11", "t_12"]);
    let last = book.worksheet_range("t_12").unwrap();
    assert_eq!(last.height(), 2);
    assert_eq!(last.get_value((1, 1)), Some(&Data::Float(4.0)));
}

#[test]
fn an_empty_result_has_its_header() {
    let mut book = workbook(&[("nullString", "-")], &[]);
    let sheet = book.worksheet_range("Sheet1").unwrap();
    assert_eq!(sheet.get_value((0, 0)), Some(&Data::String("id".into())));
    assert_eq!(sheet.get_value((1, 0)), Some(&Data::String("-".into())));
}
