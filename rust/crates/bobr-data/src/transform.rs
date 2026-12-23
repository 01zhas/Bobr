//! The column transformers a user can choose in the result table, as
//! `org.jkiss.dbeaver.model.impl.data.transformers` shows the values. A transformer changes only
//! what is read; the value stays.

use std::collections::BTreeMap;

use base64::Engine;
use jiff::{Timestamp, tz::TimeZone};

use crate::Value;
use crate::format::{java_double, java_float};

pub const EPOCH: &str = "org.jkiss.dbeaver.core.EpochTimeAttributeTransformer";
pub const RADIX: &str = "org.jkiss.dbeaver.core.RadixAttributeTransformer";
pub const URL: &str = "org.jkiss.dbeaver.core.URLAttributeTransformer";
pub const BOOLEAN: &str = "boolean";
pub const UUID: &str = "org.jkiss.dbeaver.core.UUIDAttributeTransformer";
pub const BINARY: &str = "org.jkiss.dbeaver.core.BinaryAttributeTransformer";
pub const NUMERIC: &str = "org.jkiss.dbeaver.core.NumericAttributeTransformer";

/// The transformers of `plugin.xml` with their labels and the options with the default values.
pub const TRANSFORMERS: [(&str, &str, &str); 7] = [
    (EPOCH, "Epoch Time", "unit=milliseconds\nzoneId="),
    (
        RADIX,
        "Number Radix",
        "radix=16\nbits=32\nprefix=false\nunsigned=false",
    ),
    (URL, "URL", "pattern=http://${value}"),
    (BOOLEAN, "Boolean", ""),
    (UUID, "UUID", "type=Version1\ncase=Lower case"),
    (BINARY, "Binary", "format=hex\nencoding=utf-8"),
    (NUMERIC, "Numeric", "type=double\nlenient=false"),
];

/// A chosen transformer of a column, as DBeaver stores it: the id and the options by name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Transform {
    pub id: String,
    pub options: BTreeMap<String, String>,
}

impl Transform {
    /// Options as `name=value` lines.
    pub fn new(id: &str, options: &str) -> Self {
        let options = options
            .lines()
            .filter_map(|line| line.split_once('='))
            .map(|(name, value)| (name.trim().to_owned(), value.to_owned()))
            .collect();
        Self {
            id: id.to_owned(),
            options,
        }
    }

    fn option(&self, name: &str) -> &str {
        self.options.get(name).map_or("", String::as_str)
    }

    fn flag(&self, name: &str) -> bool {
        self.option(name).eq_ignore_ascii_case("true")
    }

    /// What the cell shows, or `None` when the transformer has nothing to say about the value and
    /// it is shown as usual. `zone` is the time zone of the system.
    pub fn show(&self, value: &Value, zone: &str) -> Option<String> {
        match self.id.as_str() {
            EPOCH => self.epoch(value, zone),
            RADIX => self.radix(long(value)?),
            URL => self.url(value),
            BOOLEAN => Some((long(value)? as i8 != 0).to_string()),
            UUID => self.uuid(bytes(value)?),
            BINARY => self.binary(value),
            NUMERIC => self.numeric(value),
            _ => None,
        }
    }

    fn epoch(&self, value: &Value, zone: &str) -> Option<String> {
        let long = long(value)?;
        let second = 1_000_000_000_i128;
        // `%` keeps the sign, as in Java; the sum of nanoseconds then carries it
        let ticks = |offset: i64| i128::from(long.wrapping_sub(offset)) * 100;
        let days = |offset: f64| {
            let since = double(value).unwrap_or_default() - offset;
            let whole = since.trunc();
            let rest = ((since - whole) * 86_400.0 * 1e9) as i64;
            i128::from(whole as i64) * 86_400 * second + i128::from(rest)
        };
        let long128 = i128::from(long);
        let (nanos, digits) = match self.option("unit") {
            "seconds" => (long128 * second, 0),
            "microseconds" => (long128 / 1_000_000 * second + long128 % 1_000_000, 6),
            "nanoseconds" => (long128, 9),
            "dotnet" => (ticks(621_355_968_000_000_000), 7),
            "w32filetime" => (ticks(116_444_736_000_000_000), 7),
            "oadate" => (days(25_569.0), 9),
            "sqliteJulian" => (days(2_440_587.5), 5),
            _ => (long128 * 1_000_000, 3),
        };
        let zone = match self.option("zoneId") {
            "" => zone,
            chosen => chosen,
        };
        let zone = time_zone(zone);
        let local = zone.to_datetime(Timestamp::from_nanosecond(nanos).ok()?);
        let date = format!(
            "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
            local.year(),
            local.month(),
            local.day(),
            local.hour(),
            local.minute(),
            local.second()
        );
        if digits == 0 {
            return Some(date);
        }
        // The pattern letter `n` is the nanosecond of the second, padded and never cut
        let fraction = local.subsec_nanosecond();
        let fraction = if digits == 3 {
            fraction / 1_000_000
        } else {
            fraction
        };
        Some(format!("{date}.{fraction:0digits$}"))
    }

    fn radix(&self, value: i64) -> Option<String> {
        let radix = self.option("radix").parse().unwrap_or(16_u32);
        let radix = if (2..=36).contains(&radix) { radix } else { 10 };
        let unsigned = self.flag("unsigned") || value >= 0;
        let number = if unsigned {
            value as u64
        } else {
            value.unsigned_abs()
        };
        let mut digits = digits(number, radix);
        let mut shown = String::from(if unsigned { "" } else { "-" });
        if self.flag("prefix") {
            shown += match radix {
                16 => "0x",
                8 => "0",
                2 => "0b",
                _ => "",
            };
        }
        if radix == 2 {
            let bits = self.option("bits").parse().unwrap_or(32_i64);
            digits.truncate(bits.clamp(1, digits.len() as i64) as usize);
        }
        Some(shown + &digits)
    }

    /// `MessageFormat` of the pattern with the value in the place of `${value}`.
    fn url(&self, value: &Value) -> Option<String> {
        let value = match value {
            Value::Text(text) => text.clone(),
            // `MessageFormat` groups the digits of a number
            Value::Int(number) => grouped(*number),
            _ => return None,
        };
        let pattern = match self.option("pattern") {
            "" => "http://${value}",
            pattern => pattern,
        };
        let (mut shown, mut quoted) = (String::new(), false);
        let mut rest = pattern.replace("${value}", "{0}");
        while let Some(first) = rest.chars().next() {
            let skip = if rest.starts_with("''") {
                shown.push('\'');
                2
            } else if first == '\'' {
                quoted = !quoted;
                1
            } else if !quoted && rest.starts_with("{0}") {
                shown.push_str(&value);
                3
            } else {
                shown.push(first);
                first.len_utf8()
            };
            rest.drain(..skip);
        }
        Some(shown)
    }

    fn uuid(&self, bytes: &[u8]) -> Option<String> {
        let order: [usize; 16] = match self.option("type") {
            "Ordered" => [4, 5, 6, 7, 2, 3, 0, 1, 8, 9, 10, 11, 12, 13, 14, 15],
            "Version2" => [3, 2, 1, 0, 5, 4, 7, 6, 8, 9, 10, 11, 12, 13, 14, 15],
            _ => [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15],
        };
        if bytes.len() < 16 {
            return None;
        }
        let hex = const_hex::encode(order.map(|at| bytes[at]));
        let shown = format!(
            "{}-{}-{}-{}-{}",
            &hex[..8],
            &hex[8..12],
            &hex[12..16],
            &hex[16..20],
            &hex[20..]
        );
        Some(if self.option("case") == "Upper case" {
            shown.to_uppercase()
        } else {
            shown
        })
    }

    /// The bytes of a text in the chosen encoding, or of a binary value, as text.
    fn binary(&self, value: &Value) -> Option<String> {
        let latin = |text: &str, last: u32| {
            text.chars()
                .map(|c| if u32::from(c) <= last { c as u8 } else { b'?' })
                .collect::<Vec<_>>()
        };
        let encoding = self.option("encoding").to_ascii_lowercase();
        let bytes = match value {
            Value::Text(text) => match encoding.as_str() {
                "iso-8859-1" => latin(text, 0xff),
                "us-ascii" => latin(text, 0x7f),
                _ => text.as_bytes().to_vec(),
            },
            value => bytes(value)?.to_vec(),
        };
        let hex = || const_hex::encode_upper(&bytes);
        Some(match self.option("format") {
            "base64" => base64::engine::general_purpose::STANDARD.encode(&bytes),
            "string" => String::from_utf8_lossy(&bytes).into_owned(),
            // `PostgreBinaryFormatter`
            "native" => format!("decode('{}','hex')", hex()),
            _ => hex(),
        })
    }

    fn numeric(&self, value: &Value) -> Option<String> {
        let text = match value {
            Value::Text(text) => text,
            Value::Null => return Some(String::new()),
            _ => return None,
        };
        let kind = match self.option("type") {
            "" => "double",
            kind => kind,
        };
        let whole = |from: i64, to: i64| {
            let number: i64 = text.parse().ok()?;
            (from..=to).contains(&number).then(|| number.to_string())
        };
        let parsed = match kind {
            "byte" => whole(i8::MIN.into(), i8::MAX.into()),
            "short" => whole(i16::MIN.into(), i16::MAX.into()),
            "int" => whole(i32::MIN.into(), i32::MAX.into()),
            "long" => whole(i64::MIN, i64::MAX),
            "float" => text.trim().parse().ok().map(java_float),
            "double" => text.trim().parse().ok().map(java_double),
            _ => None,
        };
        Some(parsed.unwrap_or_else(|| text.clone()))
    }
}

/// An IANA name or an offset such as `+03:00`; the system zone when it is neither.
fn time_zone(name: &str) -> TimeZone {
    if let Some(offset) = offset(name) {
        return TimeZone::fixed(offset);
    }
    TimeZone::get(name).unwrap_or(TimeZone::UTC)
}

fn offset(name: &str) -> Option<jiff::tz::Offset> {
    let sign = match name.chars().next()? {
        '+' => 1,
        '-' => -1,
        _ => return None,
    };
    let (hours, minutes) = name[1..].split_once(':').unwrap_or((&name[1..], "0"));
    let seconds = hours.parse::<i32>().ok()? * 3600 + minutes.parse::<i32>().ok()? * 60;
    jiff::tz::Offset::from_seconds(sign * seconds).ok()
}

/// `Number.longValue`
fn long(value: &Value) -> Option<i64> {
    match value {
        Value::Int(number) => Some(*number),
        Value::Float(number) => Some(*number as i64),
        Value::Double(number) => Some(*number as i64),
        Value::Decimal(number) => {
            let text = number.to_string();
            let whole = text.split('.').next()?;
            // the low bits of a number which does not fit
            whole.parse::<i128>().ok().map(|whole| whole as i64)
        }
        _ => None,
    }
}

fn double(value: &Value) -> Option<f64> {
    match value {
        Value::Double(number) => Some(*number),
        Value::Float(number) => Some((*number).into()),
        Value::Int(number) => Some(*number as f64),
        Value::Decimal(number) => number.to_string().parse().ok(),
        _ => None,
    }
}

fn bytes(value: &Value) -> Option<&[u8]> {
    match value {
        Value::Bytes(bytes) => Some(bytes),
        _ => None,
    }
}

fn digits(mut number: u64, radix: u32) -> String {
    let mut digits = Vec::new();
    loop {
        let digit = (number % u64::from(radix)) as u32;
        digits.push(char::from_digit(digit, radix).unwrap_or('0'));
        number /= u64::from(radix);
        if number == 0 {
            break;
        }
    }
    digits.iter().rev().collect::<String>().to_uppercase()
}

fn grouped(number: i64) -> String {
    let digits = number.unsigned_abs().to_string();
    let mut shown = String::from(if number < 0 { "-" } else { "" });
    for (at, digit) in digits.chars().enumerate() {
        if at > 0 && (digits.len() - at).is_multiple_of(3) {
            shown.push(',');
        }
        shown.push(digit);
    }
    shown
}
