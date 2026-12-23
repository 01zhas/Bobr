//! `DataExporterXLSX`. The library keeps the written rows in temporary files and builds the
//! workbook at the end, so nothing reaches `out` before the footer.

use std::collections::HashMap;
use std::io::Write;

use bobr_core::{Error, ErrorCode};
use bobr_data::{Date, LobSource, Time, Value};
use rust_xlsxwriter::{
    ExcelDateTime, Format as Style, FormatBorder, FormatUnderline, Workbook, XlsxError,
};

use super::{Context, Settings, display, names};
use crate::pipeline::io_error;
use crate::{Column, Format};

/// Rows of a sheet, and characters of a cell, which Excel takes.
const MAX_ROWS: u32 = 1_048_576;
const MAX_CHARACTERS: usize = 32_767;
/// Digits which a number of Excel, a double, keeps.
const MAX_DIGITS: usize = 15;

fn failed(cause: XlsxError) -> Error {
    Error::new(ErrorCode::Internal, "The workbook cannot be written").with_cause(&cause)
}

#[derive(Clone, Copy)]
struct Sheet {
    index: usize,
    row: u32,
}

struct Styles {
    cell: Style,
    header: Style,
    date: Style,
    time: Style,
}

pub(super) struct Xlsx {
    table: String,
    row_numbers: bool,
    header: bool,
    null_text: String,
    truth: [String; 2],
    trim: bool,
    rows_per_sheet: u32,
    split_column: usize,
    default_names: bool,
    pattern: String,
    styles: Styles,
    workbook: Workbook,
    names: Vec<String>,
    /// The sheet which rows of one value of the split column go to.
    sheets: HashMap<String, Sheet>,
    rows: u64,
}

impl Xlsx {
    pub(super) fn new(settings: &Settings, context: Context) -> Self {
        let mut cell = Style::new();
        cell = match settings.text("border") {
            "NONE" => cell,
            "THICK" => cell.set_border(FormatBorder::Thick),
            _ => cell.set_border(FormatBorder::Thin),
        };
        let header = match settings.text("headerfont") {
            "BOLD" => cell.clone().set_bold(),
            "ITALIC" => cell.clone().set_italic(),
            "STRIKEOUT" => cell.clone().set_font_strikethrough(),
            "UNDERLINE" => cell.clone().set_underline(FormatUnderline::Single),
            _ => cell.clone(),
        };
        let pattern = match settings.text("dateFormat") {
            "" => "MM/dd/yy",
            pattern => pattern,
        };
        let styles = Styles {
            date: cell.clone().set_num_format(pattern),
            time: cell.clone().set_num_format("h:mm:ss"),
            header,
            cell,
        };
        let rows = settings
            .text("splitByRowCount")
            .trim()
            .parse()
            .unwrap_or(MAX_ROWS - 1);
        Self {
            table: context.table,
            row_numbers: settings.on("rownumber"),
            header: matches!(settings.text("header"), "label" | "both"),
            null_text: settings.text("nullString").to_owned(),
            truth: [
                settings.text("falseString").to_owned(),
                settings.text("trueString").to_owned(),
            ],
            trim: settings.on("trimString"),
            rows_per_sheet: rows.clamp(2, MAX_ROWS),
            split_column: settings.number("splitByColNum"),
            default_names: settings.on("useDefaultSpreadsheetNames"),
            pattern: settings.text("sheetNamePattern").to_owned(),
            styles,
            workbook: Workbook::new(),
            names: Vec::new(),
            sheets: HashMap::new(),
            rows: 0,
        }
    }

    fn cut(&self, text: &str) -> String {
        let mut units = 0;
        let text: String = text
            .chars()
            .take_while(|c| {
                units += c.len_utf16();
                units <= MAX_CHARACTERS
            })
            .collect();
        if self.trim {
            text.trim().to_owned()
        } else {
            text
        }
    }

    /// `XlsxWorksheetUtils.makeUniqueSheetName`.
    fn sheet_name(&self) -> String {
        let number = self.names.len() + 1;
        let wanted = if !self.pattern.is_empty() {
            self.pattern
                .replace("${n}", &number.to_string())
                .replace("${table}", &self.table)
        } else if self.default_names {
            format!("Sheet{number}")
        } else {
            self.table.clone()
        };
        let clean = wanted.replace(['\\', '/', '*', '[', ']', ':', '?'], "_");
        let mut name: String = clean.trim().trim_matches('\'').chars().take(31).collect();
        if name.trim().is_empty() || name == "History" {
            name = "CustomQuery".to_owned();
        }
        let taken = |name: &str| {
            let lower = name.to_lowercase();
            self.names.iter().any(|used| used.to_lowercase() == lower)
        };
        let mut unique = name.clone();
        let mut suffix = 1;
        while taken(&unique) {
            let end = suffix.to_string();
            unique = name.chars().take(31 - end.len()).collect::<String>() + &end;
            suffix += 1;
        }
        unique
    }

    fn create_sheet(&mut self, columns: &[Column]) -> Result<Sheet, Error> {
        let name = self.sheet_name();
        let index = self.names.len();
        let sheet = self
            .workbook
            .add_worksheet_with_constant_memory()
            .map_err(failed)?;
        sheet.set_name(&name).map_err(failed)?;
        self.names.push(name);
        let mut row = 0;
        if self.header {
            let offset = usize::from(self.row_numbers);
            if self.row_numbers {
                sheet
                    .write_blank(0, 0, &self.styles.header)
                    .map_err(failed)?;
            }
            for (i, column) in names(columns).enumerate() {
                sheet
                    .write_string_with_format(
                        0,
                        column_of(i + offset)?,
                        column,
                        &self.styles.header,
                    )
                    .map_err(failed)?;
            }
            row = 1;
        }
        Ok(Sheet { index, row })
    }

    fn cell(
        &mut self,
        at: (Sheet, u16),
        value: &Value,
        lobs: &mut dyn LobSource,
    ) -> Result<(), Error> {
        let (Sheet { index, row }, column) = at;
        let cell = match value {
            Value::Null => Cell::Text(self.null_text.clone()),
            Value::Bool(v) if self.truth != ["false", "true"] => {
                Cell::Text(self.truth[usize::from(*v)].clone())
            }
            Value::Bool(v) => Cell::Bool(*v),
            Value::Int(_) | Value::Decimal(_) | Value::Float(_) | Value::Double(_) => {
                number(value.text().unwrap_or_default())
            }
            Value::Date(date) => dated(Some(*date), None, value),
            Value::Time(time) => dated(None, Some(*time), value),
            Value::Timestamp(at) => dated(Some(at.date), Some(at.time), value),
            Value::TimestampTz { local, .. } => dated(Some(local.date), Some(local.time), value),
            _ => Cell::Text(display(value, lobs)?.unwrap_or_default()),
        };
        let text = match &cell {
            Cell::Text(text) => Some(self.cut(text)),
            _ => None,
        };
        let sheet = self.workbook.worksheet_from_index(index).map_err(failed)?;
        let style = &self.styles.cell;
        match cell {
            Cell::Text(_) => {
                let text = text.unwrap_or_default();
                if text.is_empty() {
                    sheet.write_blank(row, column, style).map(drop)
                } else {
                    sheet
                        .write_string_with_format(row, column, text, style)
                        .map(drop)
                }
            }
            Cell::Number(v) => sheet
                .write_number_with_format(row, column, v, style)
                .map(drop),
            Cell::Bool(v) => sheet
                .write_boolean_with_format(row, column, v, style)
                .map(drop),
            Cell::Date(at) => sheet
                .write_datetime_with_format(row, column, at, &self.styles.date)
                .map(drop),
            Cell::Time(at) => sheet
                .write_datetime_with_format(row, column, at, &self.styles.time)
                .map(drop),
        }
        .map_err(failed)
    }

    fn write_row(
        &mut self,
        columns: &[Column],
        row: &[Value],
        lobs: &mut dyn LobSource,
    ) -> Result<(), Error> {
        let key = match row.get(self.split_column) {
            Some(value) if self.split_column > 0 => value.text().unwrap_or_default(),
            _ => String::new(),
        };
        let mut sheet = match self.sheets.get(&key) {
            Some(sheet) if sheet.row < self.rows_per_sheet => *sheet,
            _ => self.create_sheet(columns)?,
        };
        let offset = usize::from(self.row_numbers);
        if self.row_numbers {
            let number = sheet.row.to_string();
            self.cell((sheet, 0), &Value::Text(number), lobs)?;
        }
        for (i, value) in row.iter().enumerate() {
            self.cell((sheet, column_of(i + offset)?), value, lobs)?;
        }
        sheet.row += 1;
        self.sheets.insert(key, sheet);
        Ok(())
    }
}

fn column_of(index: usize) -> Result<u16, Error> {
    u16::try_from(index)
        .map_err(|_| Error::new(ErrorCode::InvalidArgument, "Excel has no such column"))
}

enum Cell {
    Text(String),
    Number(f64),
    Bool(bool),
    Date(ExcelDateTime),
    Time(ExcelDateTime),
}

/// A number which a double does not hold stays text, so no digit of a long identifier changes.
/// Java writes every number as a double.
fn number(text: String) -> Cell {
    let mantissa = text.split(['e', 'E']).next().unwrap_or_default();
    let digits: String = mantissa.chars().filter(char::is_ascii_digit).collect();
    let digits = digits.trim_start_matches('0').len();
    match text.parse::<f64>() {
        Ok(v) if v.is_finite() && digits <= MAX_DIGITS => Cell::Number(v),
        _ => Cell::Text(text),
    }
}

/// Excel has no dates before 1900; they stay text, as in Java.
fn dated(date: Option<Date>, time: Option<Time>, value: &Value) -> Cell {
    let clock = |time: Time| {
        let seconds = f64::from(time.second()) + f64::from(time.nanosecond() / 1_000_000) / 1000.0;
        (time.hour() as u16, time.minute() as u8, seconds)
    };
    let found = match (date, time) {
        (Some(date), time) => u16::try_from(date.year())
            .ok()
            .filter(|year| *year >= 1900)
            .and_then(|year| ExcelDateTime::from_ymd(year, date.month(), date.day()).ok())
            .and_then(|day| match time.map(clock) {
                Some((h, m, s)) => day.and_hms(h, m, s).ok(),
                None => Some(day),
            })
            .map(Cell::Date),
        (None, Some(time)) => {
            let (h, m, s) = clock(time);
            ExcelDateTime::from_hms(h, m, s).ok().map(Cell::Time)
        }
        (None, None) => None,
    };
    found.unwrap_or_else(|| Cell::Text(value.text().unwrap_or_default().replacen('T', " ", 1)))
}

impl Format for Xlsx {
    fn header(&mut self, _columns: &[Column], _out: &mut dyn Write) -> Result<(), Error> {
        self.workbook = Workbook::new();
        self.names.clear();
        self.sheets.clear();
        self.rows = 0;
        Ok(())
    }

    fn row(
        &mut self,
        columns: &[Column],
        row: &[Value],
        lobs: &mut dyn LobSource,
        _out: &mut dyn Write,
    ) -> Result<(), Error> {
        self.rows += 1;
        self.write_row(columns, row, lobs)
    }

    fn footer(&mut self, columns: &[Column], out: &mut dyn Write) -> Result<(), Error> {
        // as CE: an empty result has its header and one row of NULL texts
        if self.rows == 0 {
            let nulls = vec![Value::Null; columns.len()];
            self.write_row(columns, &nulls, &mut NoLobs)?;
        }
        let bytes = self.workbook.save_to_buffer().map_err(failed)?;
        out.write_all(&bytes)
            .map_err(|e| io_error("The data cannot be written", &e))
    }
}

struct NoLobs;

impl LobSource for NoLobs {
    fn read(&mut self, _: u64, _: u64, _: &mut [u8]) -> Result<usize, Error> {
        Ok(0)
    }
}
