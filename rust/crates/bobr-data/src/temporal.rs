use std::fmt;

use bobr_core::Error;
use jiff::civil;

use crate::{Value, invalid};

/// A date of the ISO calendar, with the year range of `java.time.LocalDate`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Date {
    year: i32,
    month: u8,
    day: u8,
}

/// A time of day with nanoseconds. `24:00` is not a time of day, see `README.md`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Time {
    second_of_day: u32,
    nanosecond: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct DateTime {
    pub date: Date,
    pub time: Time,
}

/// Difference from UTC in seconds, up to 18 hours either way.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UtcOffset(i32);

/// A named time zone with the rules bundled into the program.
#[derive(Debug, Clone)]
pub struct TimeZone(jiff::tz::TimeZone);

const MAX_YEAR: i32 = 999_999_999;
const SECONDS_PER_DAY: i64 = 86_400;
/// The Gregorian calendar and the weekdays repeat after 400 years.
const DAYS_PER_400_YEARS: i64 = 146_097;

impl Date {
    pub fn new(year: i32, month: u8, day: u8) -> Result<Self, Error> {
        let valid = (-MAX_YEAR..=MAX_YEAR).contains(&year)
            && (1..=12).contains(&month)
            && (1..=days_in_month(year, month)).contains(&day);
        if !valid {
            return Err(invalid("There is no such date"));
        }
        Ok(Self { year, month, day })
    }

    pub fn year(self) -> i32 {
        self.year
    }

    pub fn month(self) -> u8 {
        self.month
    }

    pub fn day(self) -> u8 {
        self.day
    }

    /// Days since 1970-01-01. The year starts in March here, so that a leap day is the last one.
    fn epoch_day(self) -> i64 {
        let year = i64::from(self.year) - i64::from(self.month <= 2);
        let month = (i64::from(self.month) + 9) % 12;
        let day_of_year = (153 * month + 2) / 5 + i64::from(self.day) - 1;
        let year_of_era = year.rem_euclid(400);
        year.div_euclid(400) * DAYS_PER_400_YEARS + year_of_era * 365 + year_of_era / 4
            - year_of_era / 100
            + day_of_year
            - 719_468
    }

    /// The reverse of [`Date::epoch_day`].
    fn from_epoch_day(epoch_day: i64) -> Result<Self, Error> {
        let days = epoch_day + 719_468;
        let day_of_era = days.rem_euclid(DAYS_PER_400_YEARS);
        let year_of_era =
            (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
        let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
        let month = (5 * day_of_year + 2) / 153;
        let day = day_of_year - (153 * month + 2) / 5 + 1;
        let month = if month < 10 { month + 3 } else { month - 9 };
        let year = year_of_era + days.div_euclid(DAYS_PER_400_YEARS) * 400 + i64::from(month <= 2);
        let year = i32::try_from(year).map_err(|_| invalid("There is no such date"))?;
        Self::new(year, month as u8, day as u8)
    }
}

fn days_in_month(year: i32, month: u8) -> u8 {
    match month {
        2 if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

impl Time {
    pub fn new(hour: u8, minute: u8, second: u8, nanosecond: u32) -> Result<Self, Error> {
        if hour > 23 || minute > 59 || second > 59 {
            return Err(invalid("There is no such time of day"));
        }
        let second = u32::from(hour) * 3600 + u32::from(minute) * 60 + u32::from(second);
        Self::from_second_of_day(second, nanosecond)
    }

    pub(crate) fn from_second_of_day(second_of_day: u32, nanosecond: u32) -> Result<Self, Error> {
        if i64::from(second_of_day) >= SECONDS_PER_DAY || nanosecond >= 1_000_000_000 {
            return Err(invalid("There is no such time of day"));
        }
        Ok(Self {
            second_of_day,
            nanosecond,
        })
    }

    pub(crate) fn second_of_day(self) -> u32 {
        self.second_of_day
    }

    pub fn hour(self) -> u32 {
        self.second_of_day / 3600
    }

    pub fn minute(self) -> u32 {
        self.second_of_day / 60 % 60
    }

    pub fn second(self) -> u32 {
        self.second_of_day % 60
    }

    pub fn nanosecond(self) -> u32 {
        self.nanosecond
    }
}

impl DateTime {
    pub(crate) fn epoch_second(self) -> i64 {
        self.date.epoch_day() * SECONDS_PER_DAY + i64::from(self.time.second_of_day)
    }

    fn from_epoch_second(second: i64, nanosecond: u32) -> Result<Self, Error> {
        Ok(Self {
            date: Date::from_epoch_day(second.div_euclid(SECONDS_PER_DAY))?,
            time: Time::from_second_of_day(second.rem_euclid(SECONDS_PER_DAY) as u32, nanosecond)?,
        })
    }
}

impl UtcOffset {
    pub fn new(seconds: i32) -> Result<Self, Error> {
        if seconds.abs_diff(0) > 18 * 3600 {
            return Err(invalid("The UTC offset is more than 18 hours"));
        }
        Ok(Self(seconds))
    }

    pub fn seconds(self) -> i32 {
        self.0
    }

    /// `+HHMM` or `+HH:MM`. Seconds are dropped, as in Java patterns.
    fn text(self, separator: &str) -> String {
        let minutes = self.0.unsigned_abs() / 60;
        // -00:00:17 is printed as +00:00
        let sign = if self.0 < 0 && minutes > 0 { '-' } else { '+' };
        format!("{sign}{:02}{separator}{:02}", minutes / 60, minutes % 60)
    }
}

impl TimeZone {
    /// The zone of the computer, UTC when it cannot be told.
    pub fn system() -> Self {
        Self(jiff::tz::TimeZone::system())
    }

    /// Finds a zone by its IANA name.
    pub fn named(name: &str) -> Result<Self, Error> {
        jiff::tz::TimeZone::get(name)
            .map(Self)
            .map_err(|_| invalid("Unknown time zone"))
    }

    /// The same instant on the clock of this zone.
    fn convert(&self, local: DateTime, offset: UtcOffset) -> Result<(DateTime, UtcOffset), Error> {
        let second = local.epoch_second() - i64::from(offset.0);
        // jiff ends at the year 9999
        let period = DAYS_PER_400_YEARS * SECONDS_PER_DAY;
        let known = if second.abs() > 18 * period {
            second.rem_euclid(period) + 18 * period * second.signum()
        } else {
            second
        };
        let instant = jiff::Timestamp::from_second(known)
            .map_err(|_| invalid("The time zone rules do not cover this date"))?;
        let offset = UtcOffset::new(self.0.to_offset(instant).seconds())?;
        let local =
            DateTime::from_epoch_second(second + i64::from(offset.0), local.time.nanosecond)?;
        Ok((local, offset))
    }

    /// Reads a zoneless time as the clock of this zone, by the rules of `LocalDateTime.atZone`:
    /// a time in a DST gap moves forward, a time in an overlap is the earlier one.
    fn attach(&self, local: DateTime) -> Result<(DateTime, UtcOffset), Error> {
        let year = if (-9000..=9000).contains(&local.date.year) {
            local.date.year
        } else {
            local.date.year.rem_euclid(400) + 8000 * local.date.year.signum()
        };
        let civil = civil::DateTime::new(
            year as i16,
            local.date.month as i8,
            local.date.day as i8,
            local.time.hour() as i8,
            local.time.minute() as i8,
            local.time.second() as i8,
            0,
        )
        .map_err(|_| invalid("There is no such date"))?;
        let zoned = self
            .0
            .to_ambiguous_zoned_datetime(civil)
            .compatible()
            .map_err(|_| invalid("The time zone rules do not cover this date"))?;
        let moved = zoned.datetime().duration_since(civil).as_secs();
        Ok((
            DateTime::from_epoch_second(local.epoch_second() + moved, local.time.nanosecond)?,
            UtcOffset::new(zoned.offset().seconds())?,
        ))
    }
}

/// `LocalDate.toString`
impl fmt::Display for Date {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.year < 0 {
            f.write_str("-")?;
        } else if self.year > 9999 {
            f.write_str("+")?;
        }
        write!(
            f,
            "{:04}-{:02}-{:02}",
            self.year.unsigned_abs(),
            self.month,
            self.day
        )
    }
}

/// `LocalTime.toString`: zero seconds are left out, the fraction has 3, 6 or 9 digits.
impl fmt::Display for Time {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:02}:{:02}", self.hour(), self.minute())?;
        if self.second() > 0 || self.nanosecond > 0 {
            write!(f, ":{:02}", self.second())?;
        }
        match self.nanosecond {
            0 => Ok(()),
            n if n % 1_000_000 == 0 => write!(f, ".{:03}", n / 1_000_000),
            n if n % 1000 == 0 => write!(f, ".{:06}", n / 1000),
            n => write!(f, ".{n:09}"),
        }
    }
}

/// `LocalDateTime.toString`
impl fmt::Display for DateTime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}T{}", self.date, self.time)
    }
}

/// `ZoneOffset.toString`
impl fmt::Display for UtcOffset {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.0 == 0 {
            return f.write_str("Z");
        }
        let seconds = self.0.unsigned_abs();
        let sign = if self.0 < 0 { '-' } else { '+' };
        write!(f, "{sign}{:02}:{:02}", seconds / 3600, seconds / 60 % 60)?;
        if !seconds.is_multiple_of(60) {
            write!(f, ":{:02}", seconds % 60)?;
        }
        Ok(())
    }
}

/// A date pattern in the notation of `java.time.format.DateTimeFormatter`.
///
/// Numeric fields only: `y M d H m s S`, offsets `Z xx xxx XX XXX`, quoted and plain separators.
/// Names of months, 12-hour time, `n` and optional sections are refused, never skipped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pattern {
    tokens: Vec<Token>,
    /// Where the fraction goes in the finished text, in UTF-16 units. Only for
    /// [`Pattern::for_sql_timestamp`].
    fraction_start: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Token {
    Literal(String),
    Field(char, usize),
}

impl Pattern {
    pub fn new(pattern: &str) -> Result<Self, Error> {
        let mut tokens = Vec::new();
        let mut literal = String::new();
        let mut chars = pattern.chars().peekable();
        while let Some(c) = chars.next() {
            if c == '\'' {
                if chars.next_if_eq(&'\'').is_some() {
                    literal.push('\'');
                    continue;
                }
                loop {
                    match chars.next() {
                        Some('\'') if chars.next_if_eq(&'\'').is_some() => literal.push('\''),
                        Some('\'') => break,
                        Some(c) => literal.push(c),
                        None => return Err(invalid("The date pattern has an unclosed quote")),
                    }
                }
            } else if c.is_ascii_alphabetic() {
                let mut count = 1;
                while chars.next_if_eq(&c).is_some() {
                    count += 1;
                }
                let known = match c {
                    'y' | 'S' => count <= 9,
                    'M' | 'd' | 'H' | 'm' | 's' => count <= 2,
                    'Z' => count <= 3,
                    'x' | 'X' => count == 2 || count == 3,
                    _ => false,
                };
                if !known {
                    return Err(invalid("The date pattern has an unsupported field"));
                }
                if !literal.is_empty() {
                    tokens.push(Token::Literal(std::mem::take(&mut literal)));
                }
                tokens.push(Token::Field(c, count));
            } else if matches!(c, '[' | ']' | '{' | '}' | '#') {
                return Err(invalid("The date pattern has an unsupported field"));
            } else {
                literal.push(c);
            }
        }
        if !literal.is_empty() {
            tokens.push(Token::Literal(literal));
        }
        Ok(Self {
            tokens,
            fraction_start: None,
        })
    }

    /// The pattern for a `java.sql.Timestamp` when the settings have no time zone.
    ///
    /// DBeaver prints these values with its `ExtendedDateFormat`. It puts no `+` before a year
    /// above 9999. It also inserts the fraction at the place it has in the pattern, so after a
    /// field that is longer than in the pattern the fraction lands too early: `H:mm:ss.SSS`
    /// gives `10:00:00123.`. [`Pattern::parse`] does not read such texts.
    pub fn for_sql_timestamp(pattern: &str) -> Result<Self, Error> {
        let parsed = Self::new(pattern)?;
        let count = |wanted: char| {
            let fields = parsed.tokens.iter();
            fields
                .filter(|token| matches!(token, Token::Field(field, _) if *field == wanted))
                .count()
        };
        if count('x') > 0 || count('S') > 1 {
            return Err(invalid("The date pattern has an unsupported field"));
        }
        // Quotes do not reach the text: two of a quoted part, one of a pair of quotes
        let (mut start, mut quotes, mut quoted_at) = (0, 0, None);
        for c in pattern.chars() {
            match (c, quoted_at) {
                ('\'', None) => quoted_at = Some(start),
                ('\'', Some(open)) => {
                    quotes += if start == open + 1 { 1 } else { 2 };
                    quoted_at = None;
                }
                ('S', None) => break,
                _ => {}
            }
            start += c.len_utf16();
        }
        Ok(Self {
            fraction_start: Some(start - quotes),
            ..parsed
        })
    }

    /// Formats a date or time. `zone` is the zone from the user's settings.
    ///
    /// Fails when the value has no field that the pattern asks for. The caller then shows
    /// [`Value::text`], as DBeaver does.
    pub fn format(&self, value: &Value, zone: Option<&TimeZone>) -> Result<String, Error> {
        let (date, time, offset) = match (value, zone) {
            (Value::Date(date), _) => (Some(*date), None, None),
            (Value::Time(time), _) => (None, Some(*time), None),
            (Value::TimeTz(time, offset), _) => (None, Some(*time), Some(*offset)),
            (Value::Timestamp(local), None) => (Some(local.date), Some(local.time), None),
            (Value::Timestamp(local), Some(zone)) => {
                let (local, offset) = zone.attach(*local)?;
                (Some(local.date), Some(local.time), Some(offset))
            }
            (Value::TimestampTz { local, offset, .. }, zone) => {
                let (local, offset) = match zone {
                    Some(zone) => zone.convert(*local, *offset)?,
                    None => (*local, *offset),
                };
                (Some(local.date), Some(local.time), Some(offset))
            }
            _ => return Err(invalid("The value is not a date or time")),
        };
        let missing = || invalid("The value has no field that the date pattern asks for");
        let mut out = String::new();
        let mut fraction = None;
        for token in &self.tokens {
            let (field, count) = match token {
                Token::Literal(text) => {
                    out.push_str(text);
                    continue;
                }
                Token::Field(field, count) => (*field, *count),
            };
            let number = match field {
                'y' | 'M' | 'd' => {
                    let date = date.ok_or_else(missing)?;
                    match field {
                        'y' => {
                            // The year of the era: the year 0 is 1 BC
                            let year = if date.year > 0 {
                                date.year
                            } else {
                                1 - date.year
                            };
                            if count == 2 { year % 100 } else { year }.unsigned_abs()
                        }
                        'M' => date.month.into(),
                        _ => date.day.into(),
                    }
                }
                'H' | 'm' | 's' | 'S' => {
                    let time = time.ok_or_else(missing)?;
                    match field {
                        'H' => time.hour(),
                        'm' => time.minute(),
                        's' => time.second(),
                        // Extra digits are cut, not rounded
                        _ => time.nanosecond / 10_u32.pow(9 - count as u32),
                    }
                }
                _ => {
                    let offset = offset.ok_or_else(missing)?;
                    if field == 'X' && offset.0 == 0 {
                        out.push('Z');
                    } else {
                        let separator = if field != 'Z' && count == 3 { ":" } else { "" };
                        out.push_str(&offset.text(separator));
                    }
                    continue;
                }
            };
            // Tells the years 12024 and 1202 with a digit after it apart, and lets `parse` read it
            if self.fraction_start.is_none()
                && field == 'y'
                && count >= 4
                && number >= 10_u32.pow(count as u32)
            {
                out.push('+');
            }
            let text = format!("{number:0count$}");
            if field == 'S' && self.fraction_start.is_some() {
                fraction = Some(text);
            } else {
                out.push_str(&text);
            }
        }
        if let (Some(start), Some(fraction)) = (self.fraction_start, fraction) {
            let index = (0..=out.len())
                .filter(|index| out.is_char_boundary(*index))
                .find(|index| out[..*index].encode_utf16().count() == start)
                .ok_or_else(|| invalid("The date pattern puts the fraction outside the text"))?;
            out.insert_str(index, &fraction);
        }
        Ok(out)
    }

    /// Reads a date and time. The whole text must match the pattern.
    ///
    /// Gives `TimestampTz` when the pattern has an offset, else `Timestamp`. As in Java, a day
    /// that the month does not have, up to 31, becomes the last day of the month, and `24:00`
    /// becomes midnight of the next day.
    pub fn parse(&self, text: &str) -> Result<Value, Error> {
        self.read(text)
            .ok_or_else(|| invalid("The text does not match the date pattern"))
    }

    fn read(&self, mut text: &str) -> Option<Value> {
        let (mut year, mut month, mut day, mut hour) = (None, None, None, None);
        let (mut minute, mut second, mut nanosecond, mut offset) = (0, 0, 0, None);
        for (index, token) in self.tokens.iter().enumerate() {
            let (field, count) = match token {
                Token::Literal(literal) => {
                    text = text.strip_prefix(literal.as_str())?;
                    continue;
                }
                Token::Field(field, count) => (*field, *count),
            };
            if matches!(field, 'Z' | 'x' | 'X') {
                offset = Some(read_offset(&mut text, field, count)?);
                continue;
            }
            // yyyyMMdd: the fields right after the year keep their digits
            let reserved: usize = self.tokens[index + 1..]
                .iter()
                .map_while(|token| match token {
                    Token::Field('Z' | 'x' | 'X', _) | Token::Literal(_) => None,
                    Token::Field(_, count) => Some(count),
                })
                .sum();
            let sign = field == 'y' && count >= 4 && text.starts_with('+');
            if sign {
                text = &text[1..];
            }
            let run = text.bytes().take_while(u8::is_ascii_digit).count();
            let length = if field == 'S' || count == 2 {
                count
            } else {
                run.saturating_sub(reserved)
            };
            // A longer year must have a sign and only a longer year may have it
            let fits = match field {
                'y' if count >= 4 && !sign => length == count,
                'y' if count >= 4 => length > count,
                _ => length >= count,
            };
            if !fits || length > run {
                return None;
            }
            let (digits, rest) = text.split_at(length);
            text = rest;
            let number: u32 = digits.parse().ok()?;
            match field {
                'y' if count == 2 => year = Some(2000 + number),
                'y' => year = Some(number),
                'M' => month = Some(number),
                'd' => day = Some(number),
                'H' => hour = Some(number),
                'm' => minute = number,
                's' => second = number,
                _ => nanosecond = number * 10_u32.pow(9 - count as u32),
            }
        }
        if !text.is_empty() {
            return None;
        }
        let year = i32::try_from(year?).ok().filter(|year| *year > 0)?;
        let month = u8::try_from(month?)
            .ok()
            .filter(|month| (1..=12).contains(month))?;
        let day = u8::try_from(day?)
            .ok()
            .filter(|day| (1..=31).contains(day))?;
        let mut date = Date::new(year, month, day.min(days_in_month(year, month))).ok()?;
        let mut hour = hour?;
        if (hour, minute, second, nanosecond) == (24, 0, 0, 0) {
            hour = 0;
            date = Date::from_epoch_day(date.epoch_day() + 1).ok()?;
        }
        let time = Time::new(
            hour.try_into().ok()?,
            minute.try_into().ok()?,
            second.try_into().ok()?,
            nanosecond,
        )
        .ok()?;
        let local = DateTime { date, time };
        Some(match offset {
            Some(offset) => Value::TimestampTz {
                local,
                offset,
                zone: None,
            },
            None => Value::Timestamp(local),
        })
    }
}

fn read_offset(text: &mut &str, field: char, count: usize) -> Option<UtcOffset> {
    if field == 'X'
        && let Some(rest) = text.strip_prefix('Z')
    {
        *text = rest;
        return UtcOffset::new(0).ok();
    }
    let sign = match text.as_bytes().first()? {
        b'+' => 1,
        b'-' => -1,
        _ => return None,
    };
    let two_digits = |text: &str| -> Option<i32> {
        let digits = text.get(..2)?;
        digits
            .bytes()
            .all(|b| b.is_ascii_digit())
            .then(|| digits.parse().ok())?
    };
    let hours = two_digits(&text[1..])?;
    let mut rest = &text[3..];
    if field != 'Z' && count == 3 {
        rest = rest.strip_prefix(':')?;
    }
    let minutes = two_digits(rest).filter(|minutes| *minutes < 60)?;
    *text = &rest[2..];
    UtcOffset::new(sign * (hours * 3600 + minutes * 60)).ok()
}
