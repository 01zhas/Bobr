//! The cases of `DataExporterCSVTest` and of `DataImporterCSV`.

use bobr_core::Error;
use bobr_data::{LobSource, Value};
use bobr_transfer::csv::{
    Brackets, CsvExport, CsvReader, ExportOptions, HeaderCase, HeaderPosition, HeaderQuoting,
    ImportOptions, QuoteStrategy, UTF_16LE,
};
use bobr_transfer::{Column, Format};

struct NoLobs;

impl LobSource for NoLobs {
    fn read(&mut self, _: u64, _: u64, _: &mut [u8]) -> Result<usize, Error> {
        Ok(0)
    }
}

fn text(value: &str) -> Value {
    Value::Text(value.into())
}

fn written(options: ExportOptions, names: &[&str], rows: &[Vec<Value>]) -> Vec<u8> {
    let columns: Vec<Column> = names
        .iter()
        .map(|name| Column {
            name: (*name).into(),
        })
        .collect();
    let mut format = CsvExport::new(options).unwrap();
    let mut out = Vec::new();
    format.header(&columns, &mut out).unwrap();
    for row in rows {
        format.row(&columns, row, &mut NoLobs, &mut out).unwrap();
    }
    format.footer(&columns, &mut out).unwrap();
    out
}

fn export(options: ExportOptions, names: &[&str], rows: &[Vec<Value>]) -> String {
    String::from_utf8(written(options, names, rows)).unwrap()
}

fn texts(row: &[&str]) -> Vec<Value> {
    row.iter().map(|value| text(value)).collect()
}

#[test]
fn header_as_in_the_java_test() {
    let upper = ExportOptions {
        header_case: HeaderCase::Upper,
        ..ExportOptions::default()
    };
    assert_eq!(
        export(upper, &["Identifier", "Name"], &[]),
        "\"IDENTIFIER\",\"NAME\"\n"
    );

    let when = ExportOptions {
        header_quoting: HeaderQuoting::WhenNecessary,
        ..ExportOptions::default()
    };
    let row = texts(&["hi, there", "dear john"]);
    assert_eq!(
        export(
            when.clone(),
            &["DEVICE1", "DEVICE2"],
            std::slice::from_ref(&row)
        ),
        "DEVICE1,DEVICE2\n\"hi, there\",dear john\n"
    );
    let all = ExportOptions {
        quote_strategy: QuoteStrategy::All,
        ..when
    };
    assert_eq!(
        export(all, &["PLAIN", "A,B", "A\"B", "A\nB"], &[]),
        "PLAIN,\"A,B\",\"A\"\"B\",\"A\nB\"\n"
    );

    let never = ExportOptions {
        header_quoting: HeaderQuoting::Never,
        ..ExportOptions::default()
    };
    assert_eq!(
        export(never, &["A,B", "A\"B"], &[row]),
        "A,B,A\"B\n\"hi, there\",dear john\n"
    );

    let bottom = ExportOptions {
        header: HeaderPosition::Bottom,
        ..ExportOptions::default()
    };
    assert_eq!(export(bottom, &["a"], &[texts(&["x"])]), "x\n\"a\"\n");
}

#[test]
fn rows_as_in_the_java_test() {
    let plain = ExportOptions {
        header: HeaderPosition::None,
        ..ExportOptions::default()
    };
    for (row, expected) in [
        (&["a", "b", "c"][..], "a,b,c\n"),
        (&["", "", ""], "\"\",\"\",\"\"\n"),
        (&["a,b", "c"], "\"a,b\",c\n"),
        (&["a\"b"], "\"a\"\"b\"\n"),
        (&["\""], "\"\"\"\"\n"),
        (&["a\nb", "c"], "\"a\nb\",c\n"),
        (&["\nab\n"], "\"'\nab\n\"\n"),
        (&["\rab\r"], "\"'\rab\r\"\n"),
        (&["=1", "1a", "a1"], "'=1,\"1a\",a1\n"),
    ] {
        assert_eq!(
            export(plain.clone(), &[], &[texts(row)]),
            expected,
            "{row:?}"
        );
    }

    let never = ExportOptions {
        quote: String::new(),
        ..plain.clone()
    };
    assert_eq!(export(never, &[], &[texts(&["a,b", "c"])]), "a,b,c\n");

    let breaks = ExportOptions {
        line_feed_escape: "\t".into(),
        ..plain.clone()
    };
    assert_eq!(
        export(breaks, &[], &[texts(&["\nab\n", "c"])]),
        "\"'\tab\t\",c\n"
    );

    let other = ExportOptions {
        delimiter: ";".into(),
        quote: "~".into(),
        row_delimiter: "\r\n".into(),
        ..plain.clone()
    };
    assert_eq!(
        export(other, &[], &[texts(&["a;b~", "c,d"])]),
        "~a;b~~~;c,d\r\n"
    );

    for delimiter in ["~", "~~"] {
        let options = ExportOptions {
            delimiter: delimiter.into(),
            quote: "~".into(),
            ..plain.clone()
        };
        assert!(CsvExport::new(options).is_err());
    }
}

#[test]
fn nulls_numbers_and_strategies() {
    let row = vec![Value::Int(-5), Value::Null, text("x"), text("")];
    let with = |quote_strategy, null_string: &str| {
        let options = ExportOptions {
            header: HeaderPosition::None,
            quote_strategy,
            null_string: null_string.into(),
            ..ExportOptions::default()
        };
        export(options, &[], std::slice::from_ref(&row))
    };
    assert_eq!(with(QuoteStrategy::Disabled, ""), "-5,,x,\"\"\n");
    assert_eq!(with(QuoteStrategy::Strings, "NULL"), "-5,NULL,\"x\",\"\"\n");
    assert_eq!(
        with(QuoteStrategy::AllButNumbers, "NULL"),
        "-5,\"NULL\",\"x\",\"\"\n"
    );
    assert_eq!(with(QuoteStrategy::All, ""), "\"-5\",,\"x\",\"\"\n");
    assert_eq!(
        with(QuoteStrategy::AllIncludingNulls, ""),
        "\"-5\",\"\",\"x\",\"\"\n"
    );

    let square = ExportOptions {
        header: HeaderPosition::None,
        brackets: Brackets::Square,
        ..ExportOptions::default()
    };
    let array = Value::Array(vec![Value::Int(1), Value::Int(2)]);
    assert_eq!(export(square, &[], &[vec![array]]), "\"['1','2']\"\n");
}

#[test]
fn encodings() {
    let windows = ExportOptions {
        encoding: bobr_transfer::csv::Encoding::for_label(b"windows-1251").unwrap(),
        header: HeaderPosition::None,
        ..ExportOptions::default()
    };
    assert_eq!(written(windows, &[], &[texts(&["Я€中"])]), b"\xDF\x88?\n");
    let wide = ExportOptions {
        encoding: UTF_16LE,
        header: HeaderPosition::None,
        ..ExportOptions::default()
    };
    assert_eq!(written(wide, &[], &[texts(&["a"])]), b"a\0\n\0");
}

type Lines = Vec<(u64, Vec<Option<String>>)>;

fn read(input: &[u8], options: ImportOptions) -> Result<Lines, Error> {
    let mut reader = CsvReader::new(input, options)?;
    let mut records = Vec::new();
    while let Some(record) = reader.record()? {
        records.push((record.line, record.cells));
    }
    Ok(records)
}

fn cells(values: &[Option<&str>]) -> Vec<Option<String>> {
    values.iter().map(|v| v.map(str::to_owned)).collect()
}

#[test]
fn reads_marks_line_breaks_and_short_rows() {
    let input = "\u{FEFF}a,b\r\n\"x\r\ny\",\"q\"\"q\\\"z\"\rshort\nlong,2,3\nlast,row";
    let records = read(input.as_bytes(), ImportOptions::default()).unwrap();
    assert_eq!(
        records,
        [
            (2, cells(&[Some("x\ny"), Some("q\"q\"z")])),
            (4, cells(&[Some("short"), None])),
            (5, cells(&[Some("long"), Some("2")])),
            (6, cells(&[Some("last"), Some("row")])),
        ]
    );
    let reader = CsvReader::new(input.as_bytes(), ImportOptions::default()).unwrap();
    assert_eq!(reader.header(), ["a", "b"]);

    let strict = ImportOptions {
        strict: true,
        ..ImportOptions::default()
    };
    let error = read(input.as_bytes(), strict).unwrap_err().to_string();
    assert!(error.contains("Line 4"), "{error}");

    let error = read(b"a\n\"open\nnever", ImportOptions::default())
        .unwrap_err()
        .to_string();
    assert!(error.contains("Line 2"), "{error}");
}

/// A reader which gives one byte at a time splits every character and every CR LF.
struct Trickle<'a>(&'a [u8]);

impl std::io::Read for Trickle<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        let count = self.0.len().min(1);
        buffer[..count].copy_from_slice(&self.0[..count]);
        self.0 = &self.0[count..];
        Ok(count)
    }
}

#[test]
fn what_is_exported_comes_back() {
    let rows = [
        vec![text("a;\"b\""), Value::Null, text("")],
        vec![text("line\r\nbreak"), text("Ж\t"), text("NULL2")],
        vec![text("back\\"), text(" 1 "), text("12")],
    ];
    let export_options = ExportOptions {
        delimiter: ";".into(),
        null_string: "NULL".into(),
        escape_formulas: false,
        ..ExportOptions::default()
    };
    let out = written(export_options, &["a", "b", "c"], &rows);
    let options = ImportOptions {
        delimiter: ";".into(),
        null_string: "NULL".into(),
        escape: String::new(),
        ..ImportOptions::default()
    };
    let mut reader = CsvReader::new(Trickle(&out), options).unwrap();
    for row in &rows {
        let record = reader.record().unwrap().unwrap();
        let expected: Vec<Option<String>> = row
            .iter()
            // the reader ends lines with LF, as in Java
            .map(|value| value.text().map(|t| t.replace("\r\n", "\n")))
            .collect();
        assert_eq!(record.cells, expected);
    }
    assert!(reader.record().unwrap().is_none());
}
