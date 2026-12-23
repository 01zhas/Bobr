use std::cell::Cell;
use std::fs;
use std::io::{self, Read, Write};
use std::path::PathBuf;

use bobr_core::{Error, ErrorCode};
use bobr_data::{LobSource, Value};
use bobr_transfer::{Column, Destination, Format, Options, Source, run};

/// Numbers from 1, in batches; `fail_after` batches it fails.
struct Numbers {
    columns: Vec<Column>,
    next: i64,
    rows: i64,
    batch: i64,
    fail_after: Option<u32>,
}

fn numbers(rows: i64) -> Numbers {
    Numbers {
        columns: vec![Column { name: "n".into() }],
        next: 1,
        rows,
        batch: 4,
        fail_after: None,
    }
}

impl LobSource for Numbers {
    fn read(&mut self, _: u64, _: u64, _: &mut [u8]) -> Result<usize, Error> {
        Ok(0)
    }
}

impl Source for Numbers {
    fn columns(&self) -> &[Column] {
        &self.columns
    }

    fn next_rows(&mut self) -> Result<Option<Vec<Vec<Value>>>, Error> {
        if let Some(left) = &mut self.fail_after {
            if *left == 0 {
                return Err(Error::new(ErrorCode::Database, "lost"));
            }
            *left -= 1;
        }
        let end = (self.next + self.batch).min(self.rows + 1);
        if self.next >= end {
            return Ok(None);
        }
        let batch = (self.next..end).map(|n| vec![Value::Int(n)]).collect();
        self.next = end;
        Ok(Some(batch))
    }
}

/// `n` then the numbers then `.`, one line each.
struct Lines;

impl Format for Lines {
    fn header(&mut self, columns: &[Column], out: &mut dyn Write) -> Result<(), Error> {
        writeln!(out, "{}", columns[0].name).map_err(|_| broken())
    }

    fn row(
        &mut self,
        _: &[Column],
        row: &[Value],
        _: &mut dyn LobSource,
        out: &mut dyn Write,
    ) -> Result<(), Error> {
        let Value::Int(n) = row[0] else {
            return Err(broken());
        };
        writeln!(out, "{n}").map_err(|_| broken())
    }

    fn footer(&mut self, _: &[Column], out: &mut dyn Write) -> Result<(), Error> {
        writeln!(out, ".").map_err(|_| broken())
    }
}

fn broken() -> Error {
    Error::new(ErrorCode::Internal, "write failed")
}

struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Self {
        let path =
            std::env::temp_dir().join(format!("bobr-transfer-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn names(&self) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(&self.0)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    fn read(&self, name: &str) -> String {
        fs::read_to_string(self.0.join(name)).unwrap()
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn never() -> bool {
    false
}

fn to_file(source: &mut Numbers, folder: &Folder, options: &Options) -> Result<u64, String> {
    let target = Destination::File(folder.0.join("out.txt"));
    run(source, &mut Lines, target, options, &never, &mut |_| {})
        .map(|report| report.rows)
        .map_err(|failed| failed.error.to_string())
}

#[test]
fn empty_input_and_a_last_incomplete_batch() {
    let folder = Folder::new("empty");
    assert_eq!(
        to_file(&mut numbers(0), &folder, &Options::default()),
        Ok(0)
    );
    assert_eq!(folder.read("out.txt"), "n\n.\n");

    let folder = Folder::new("tail");
    assert_eq!(
        to_file(&mut numbers(6), &folder, &Options::default()),
        Ok(6)
    );
    assert_eq!(folder.read("out.txt"), "n\n1\n2\n3\n4\n5\n6\n.\n");
    assert_eq!(folder.names(), ["out.txt"]);
}

#[test]
fn a_full_file_ends_before_the_next_row() {
    let folder = Folder::new("split");
    // the prefix, 2 bytes of the header and 2 of a row reach the limit of 5
    let options = Options {
        split_bytes: Some(5),
        prefix: b"B".to_vec(),
        ..Options::default()
    };
    assert_eq!(to_file(&mut numbers(3), &folder, &options), Ok(3));
    assert_eq!(folder.names(), ["out.txt", "out_2.txt", "out_3.txt"]);
    assert_eq!(folder.read("out.txt"), "Bn\n1\n.\n");
    assert_eq!(folder.read("out_3.txt"), "Bn\n3\n.\n");
}

#[test]
fn an_old_file_survives_every_failure() {
    let folder = Folder::new("old");
    fs::write(folder.0.join("out.txt"), "old").unwrap();
    let replace = Options {
        replace: true,
        ..Options::default()
    };

    let error = to_file(&mut numbers(3), &folder, &Options::default()).unwrap_err();
    assert!(error.contains("exists already"), "{error}");

    let mut source = numbers(20);
    source.fail_after = Some(2);
    assert_eq!(to_file(&mut source, &folder, &replace), Err("lost".into()));

    // canceled while rows are written, and after the last one, before the file gets its name
    for after in [2, 7] {
        let asked = Cell::new(0);
        let cancel = || {
            asked.set(asked.get() + 1);
            asked.get() > after
        };
        let target = Destination::File(folder.0.join("out.txt"));
        let failed = run(
            &mut numbers(7),
            &mut Lines,
            target,
            &replace,
            &cancel,
            &mut |_| {},
        )
        .unwrap_err();
        assert!(failed.canceled);
        assert!(failed.report.files.is_empty());
    }

    assert_eq!(folder.read("out.txt"), "old");
    assert_eq!(folder.names(), ["out.txt"], "no temporary file is left");
    assert_eq!(to_file(&mut numbers(1), &folder, &replace), Ok(1));
    assert_eq!(folder.read("out.txt"), "n\n1\n.\n");
}

#[test]
fn a_zip_holds_one_entry_named_after_the_file() {
    let folder = Folder::new("zip");
    let options = Options {
        zip: true,
        ..Options::default()
    };
    assert_eq!(to_file(&mut numbers(2), &folder, &options), Ok(2));
    assert_eq!(folder.names(), ["out.txt.zip"]);
    let file = fs::File::open(folder.0.join("out.txt.zip")).unwrap();
    let mut archive = zip::ZipArchive::new(file).unwrap();
    assert_eq!(archive.len(), 1);
    let mut text = String::new();
    let mut entry = archive.by_name("out.txt").unwrap();
    entry.read_to_string(&mut text).unwrap();
    assert_eq!(text, "n\n1\n2\n.\n");
}

/// Takes `room` bytes and then fails.
struct Short {
    taken: Vec<u8>,
    room: usize,
    failures: u32,
}

impl Write for Short {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        if self.room == 0 {
            self.failures += 1;
            return Err(io::Error::other("broken pipe"));
        }
        let count = buffer.len().min(self.room);
        self.room -= count;
        self.taken.extend_from_slice(&buffer[..count]);
        Ok(count)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn a_broken_stream_reports_what_it_took_and_gets_nothing_twice() {
    let mut stream = Short {
        taken: Vec::new(),
        room: 5,
        failures: 0,
    };
    let failed = run(
        &mut numbers(3),
        &mut Lines,
        Destination::Stream(&mut stream),
        &Options::default(),
        &never,
        &mut |_| {},
    )
    .unwrap_err();
    assert_eq!(failed.report.bytes, 5);
    assert_eq!(stream.taken, b"n\n1\n2");
    assert_eq!(
        stream.failures, 1,
        "the rest of the block is not tried again"
    );
}
