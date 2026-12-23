//! What is done to values before a format writes them: dates and numbers in the form the user
//! chose, and large values as files beside the result, as the formatting and large value settings
//! of an export of CE.

use std::fs;
use std::io::Write as _;
use std::path::PathBuf;

use bobr_core::Error;
use bobr_data::{LobSource, Pattern, Value};

use crate::pipeline::io_error;
use crate::{Column, Source};

/// A text longer than this goes to a file of its own, when large values do.
pub const LARGE_TEXT: usize = 64 * 1024;

/// Empty settings change nothing. Patterns are those of Java, such as `dd.MM.yyyy HH:mm`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Conversion {
    pub date: String,
    pub time: String,
    pub timestamp: String,
    /// Put in place of the point of a number which is not an integer.
    pub decimal_separator: String,
    /// Binary values and long texts are written to files, and their cells name them.
    pub large_to_files: bool,
}

/// A source whose values are converted.
pub struct Converted<'a> {
    source: &'a mut dyn Source,
    date: Option<Pattern>,
    time: Option<Pattern>,
    timestamp: Option<Pattern>,
    separator: String,
    /// Where large values go, and whether files which exist are replaced.
    folder: Option<(PathBuf, bool)>,
    rows: u64,
}

impl<'a> Converted<'a> {
    /// `folder` is used only when large values go to files.
    pub fn new(
        source: &'a mut dyn Source,
        conversion: &Conversion,
        folder: PathBuf,
        replace: bool,
    ) -> Result<Self, Error> {
        let pattern = |text: &str| match text.trim() {
            "" => Ok(None),
            text => Pattern::new(text).map(Some),
        };
        Ok(Self {
            source,
            date: pattern(&conversion.date)?,
            time: pattern(&conversion.time)?,
            timestamp: pattern(&conversion.timestamp)?,
            separator: conversion.decimal_separator.clone(),
            folder: conversion.large_to_files.then_some((folder, replace)),
            rows: 0,
        })
    }

    fn convert(&self, value: &mut Value, column: usize) -> Result<(), Error> {
        let pattern = match value {
            Value::Date(_) => &self.date,
            Value::Time(_) | Value::TimeTz(..) => &self.time,
            Value::Timestamp(_) | Value::TimestampTz { .. } => &self.timestamp,
            Value::Decimal(_) | Value::Float(_) | Value::Double(_)
                if !self.separator.is_empty() =>
            {
                if let Some(text) = value.text() {
                    *value = Value::Text(text.replacen('.', &self.separator, 1));
                }
                return Ok(());
            }
            Value::Bytes(bytes) => {
                if let Some(name) = self.file(column, "bin", bytes)? {
                    *value = Value::Text(name);
                }
                return Ok(());
            }
            Value::Text(text) if text.len() > LARGE_TEXT => {
                if let Some(name) = self.file(column, "txt", text.as_bytes())? {
                    *value = Value::Text(name);
                }
                return Ok(());
            }
            _ => return Ok(()),
        };
        if let Some(pattern) = pattern {
            *value = Value::Text(pattern.format(value, None)?);
        }
        Ok(())
    }

    /// Writes one value and returns its name relative to the result, `<folder>/<row>_<column>`.
    fn file(&self, column: usize, extension: &str, bytes: &[u8]) -> Result<Option<String>, Error> {
        let Some((folder, replace)) = &self.folder else {
            return Ok(None);
        };
        let name = format!("{}_{}.{extension}", self.rows, column + 1);
        let path = folder.join(&name);
        let failed = |error: std::io::Error| io_error(&path.display().to_string(), &error);
        fs::create_dir_all(folder).map_err(failed)?;
        let mut options = fs::OpenOptions::new();
        options.write(true);
        match replace {
            true => options.create(true).truncate(true),
            false => options.create_new(true),
        };
        options
            .open(&path)
            .and_then(|mut file| file.write_all(bytes))
            .map_err(failed)?;
        let folder = folder.file_name().unwrap_or_default().to_string_lossy();
        Ok(Some(format!("{folder}/{name}")))
    }
}

impl LobSource for Converted<'_> {
    fn read(&mut self, id: u64, offset: u64, buffer: &mut [u8]) -> Result<usize, Error> {
        self.source.read(id, offset, buffer)
    }
}

impl Source for Converted<'_> {
    fn columns(&self) -> &[Column] {
        self.source.columns()
    }

    fn next_rows(&mut self) -> Result<Option<Vec<Vec<Value>>>, Error> {
        let Some(mut rows) = self.source.next_rows()? else {
            return Ok(None);
        };
        for row in &mut rows {
            self.rows += 1;
            for (column, value) in row.iter_mut().enumerate() {
                self.convert(value, column)?;
            }
        }
        Ok(Some(rows))
    }
}

#[cfg(test)]
mod tests {
    use bobr_data::Date;

    use super::*;

    struct Rows(Vec<Column>, Option<Vec<Vec<Value>>>);

    impl LobSource for Rows {
        fn read(&mut self, _: u64, _: u64, _: &mut [u8]) -> Result<usize, Error> {
            Ok(0)
        }
    }

    impl Source for Rows {
        fn columns(&self) -> &[Column] {
            &self.0
        }

        fn next_rows(&mut self) -> Result<Option<Vec<Vec<Value>>>, Error> {
            Ok(self.1.take())
        }
    }

    #[test]
    fn dates_numbers_and_large_values_take_the_chosen_form() {
        let folder =
            std::env::temp_dir().join(format!("bobr-convert-{}_files", std::process::id()));
        let _ = fs::remove_dir_all(&folder);
        let row = vec![
            Value::Date(Date::new(2026, 3, 5).unwrap()),
            Value::Double(1.5),
            Value::Int(7),
            Value::Bytes(vec![0, 255]),
            Value::Text("short".to_owned()),
        ];
        let conversion = Conversion {
            date: "dd.MM.yyyy".to_owned(),
            decimal_separator: ",".to_owned(),
            large_to_files: true,
            ..Default::default()
        };
        let mut rows = Rows(Vec::new(), Some(vec![row.clone()]));
        let mut converted = Converted::new(&mut rows, &conversion, folder.clone(), false).unwrap();
        let text = |value: &str| Value::Text(value.to_owned());
        let name = format!("{}/1_4.bin", folder.file_name().unwrap().to_str().unwrap());
        assert_eq!(
            converted.next_rows().unwrap().unwrap()[0],
            [
                text("05.03.2026"),
                text("1,5"),
                Value::Int(7),
                text(&name),
                text("short")
            ]
        );
        assert_eq!(fs::read(folder.join("1_4.bin")).unwrap(), [0, 255]);
        // a file which exists is not replaced unasked
        let mut rows = Rows(Vec::new(), Some(vec![row]));
        let mut again = Converted::new(&mut rows, &conversion, folder.clone(), false).unwrap();
        assert!(again.next_rows().is_err());
        fs::remove_dir_all(folder).unwrap();
    }
}
