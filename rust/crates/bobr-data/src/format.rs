use std::cmp::Ordering;

use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use bobr_core::Error;
use num_bigint::BigUint;

use crate::{LobPreview, Value, invalid};

/// `DBConstants.NULL_VALUE_LABEL`
const NULL_LABEL: &str = "[NULL]";
/// `DBValueFormatting.getDefaultValueDisplayString` shows this many bytes
const MAX_LIST_BYTES: usize = 2000;

impl Value {
    /// The text of the value without any settings, `toString` of the Java class. `None` is NULL.
    pub fn text(&self) -> Option<String> {
        Some(match self {
            Self::Null => return None,
            Self::Bool(v) => v.to_string(),
            Self::Int(v) => v.to_string(),
            Self::Decimal(v) => v.to_string(),
            Self::Float(v) => java_float(*v),
            Self::Double(v) => java_double(*v),
            Self::Text(v) => v.clone(),
            Self::Bytes(v) => BinaryFormat::Hex.text(v),
            Self::Uuid(v) => {
                let hex = format!("{v:032x}");
                [
                    &hex[..8],
                    &hex[8..12],
                    &hex[12..16],
                    &hex[16..20],
                    &hex[20..],
                ]
                .join("-")
            }
            Self::Date(v) => v.to_string(),
            Self::Time(v) => v.to_string(),
            Self::TimeTz(time, offset) => format!("{time}{offset}"),
            Self::Timestamp(v) => v.to_string(),
            Self::TimestampTz {
                local,
                offset,
                zone: None,
            } => format!("{local}{offset}"),
            Self::TimestampTz {
                local,
                offset,
                zone: Some(zone),
            } => {
                format!("{local}{offset}[{zone}]")
            }
            Self::Array(items) => array_text(items, true),
            // JDBCComposite.getStringRepresentation
            Self::Struct { fields, .. } => {
                let items: Vec<_> = fields
                    .iter()
                    .map(|(_, value)| value.text().unwrap_or_else(|| "null".into()))
                    .collect();
                format!("[{}]", items.join(", "))
            }
            // Only the beginning is here
            Self::Lob(v) => match &v.preview {
                LobPreview::Text(text) => text.clone(),
                LobPreview::Bytes(bytes) => BinaryFormat::Hex.text(bytes),
            },
            Self::Opaque(v) => match &v.text {
                Some(text) => text.clone(),
                None => format!("[{}]", v.type_name),
            },
        })
    }

    /// The text of a number for an editor or SQL, `DBValueFormatting.convertNumberToNativeString`.
    /// `None` when the value is not a number.
    ///
    /// Without `scientific`, floating point numbers below 0.001 are rounded to 16 digits after
    /// the point (`Float` to 8), so `1e-20` becomes `0`. DBeaver does the same.
    pub fn number_text(&self, scientific: bool) -> Option<String> {
        let (value, digits) = match self {
            Self::Int(v) => return Some(v.to_string()),
            Self::Decimal(v) if scientific => return Some(v.to_string()),
            Self::Decimal(v) => return Some(v.to_plain_string()),
            Self::Float(v) => (f64::from(*v), 8),
            Self::Double(v) => (*v, 16),
            _ => return None,
        };
        let text = self.text()?;
        if scientific || !text.contains('E') {
            return Some(text);
        }
        if value.abs() >= 1.0 {
            // At most 17 significant digits, so there is nothing to round
            return Some(if value.fract() == 0.0 {
                decimal_format_integer(value)
            } else {
                // The digits closest to the number, the even one on a tie
                let shortest = value.to_string();
                let digits = shortest.split_once('.').map_or(0, |(_, f)| f.len());
                let closest = format!("{value:.digits$}");
                if closest.parse() == Ok(value) {
                    closest
                } else {
                    shortest
                }
            });
        }
        let text = format!("{value:.digits$}");
        Some(text.trim_end_matches('0').trim_end_matches('.').to_owned())
    }
}

/// `Double.toString`
pub(crate) fn java_double(value: f64) -> String {
    java_floating(value, &double_digits(value))
}

/// `Float.toString`
pub(crate) fn java_float(value: f32) -> String {
    java_floating(value.into(), &float_digits(value))
}

/// The digits of `Double.toString`, as `1.5e-7`.
///
/// Both languages print the shortest digits that read back as the same number. Of several such
/// texts Java takes the closest one and the even digit on a tie, and it wants at least two
/// digits: `4.9E-324`, where Rust prints `5e-324`. The rounding to a given length does all that.
fn double_digits(value: f64) -> String {
    let shortest = format!("{value:e}");
    let closest = format!("{value:.*e}", fraction_length(&shortest));
    if closest.parse() == Ok(value) {
        closest
    } else {
        shortest
    }
}

/// [`double_digits`] for a `float`
fn float_digits(value: f32) -> String {
    let shortest = format!("{value:e}");
    let closest = format!("{value:.*e}", fraction_length(&shortest));
    if closest.parse() == Ok(value) {
        closest
    } else {
        shortest
    }
}

/// A whole number of at least 1 as `DecimalFormat` prints it: not always the shortest digits,
/// `1e23` is `99999999999999990000000`. The text reads back as the same number.
///
/// The rules were found by comparing outputs, see the long check in `README.md`.
fn decimal_format_integer(value: f64) -> String {
    let sign = if value < 0.0 { "-" } else { "" };
    let value = value.abs();
    // The number is between 2^exponent and 2^(exponent + 1)
    let exponent = (value.to_bits() >> 52) as u32 - 1023;
    let ten = BigUint::from(10_u8);
    if exponent < 63 {
        // All digits, except the last ones that are far below the precision of the number
        let number = value as u64;
        let zeroes = 2_u64.pow(exponent.saturating_sub(54)).ilog10();
        let unit = 10_u64.pow(zeroes);
        return format!("{sign}{}", (number + unit / 2) / unit * unit);
    }
    // The fewest digits that are strictly closer to the number than half the distance to the next
    // `double`, or to the previous one for a power of two, where it is nearer
    let number: BigUint = format!("{value:.0}").parse().expect("Digits are a number");
    let power_of_two = value.to_bits().trailing_zeros() >= 52;
    let half = BigUint::from(1_u8) << (exponent - 53 - u32::from(power_of_two));
    let mut zeroes = number.to_string().len() as u32 - 1;
    loop {
        let unit = ten.pow(zeroes);
        let (kept, rest) = (&number / &unit, &number % &unit);
        let down = rest < half;
        let mut up = &rest + &half > unit;
        // A `long` overflows in the JDK at this one exponent and digit
        if exponent == 84 && zeroes == 9 {
            up &= (&rest + &half) * 5_u64.pow(17) < BigUint::from(1_u8) << 71;
        }
        if !down && !up {
            zeroes -= 1;
            continue;
        }
        let twice: BigUint = &rest * 2_u8;
        let up = up && (!down || twice > unit || twice == unit && kept.bit(0));
        return format!("{sign}{}", (kept + u8::from(up)) * unit);
    }
}

fn fraction_length(digits: &str) -> usize {
    let mantissa = digits.split('e').next().unwrap_or(digits);
    mantissa
        .split_once('.')
        .map_or(1, |(_, fraction)| fraction.len())
}

fn java_floating(value: f64, digits: &str) -> String {
    if value.is_nan() {
        return "NaN".into();
    }
    if value.is_infinite() {
        return if value > 0.0 { "Infinity" } else { "-Infinity" }.into();
    }
    let (mantissa, exponent) = digits.split_once('e').expect("LowerExp prints an exponent");
    let exponent: i32 = exponent.parse().expect("LowerExp prints a number");
    if value != 0.0 && !(-3..7).contains(&exponent) {
        return format!("{mantissa}E{exponent}");
    }
    let (sign, mantissa) = match mantissa.strip_prefix('-') {
        Some(mantissa) => ("-", mantissa),
        None => ("", mantissa),
    };
    let digits = mantissa.replace('.', "");
    let (int, fraction) = if exponent < 0 {
        let zeroes = "0".repeat(exponent.unsigned_abs() as usize - 1);
        ("0".to_owned(), zeroes + &digits)
    } else {
        let point = exponent as usize + 1;
        let digits = format!("{digits:0<point$}");
        (digits[..point].to_owned(), digits[point..].to_owned())
    };
    let fraction = match fraction.trim_end_matches('0') {
        "" => "0",
        fraction => fraction,
    };
    format!("{sign}{int}.{fraction}")
}

/// What the type of the column adds to a [`NumberStyle`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct NumericColumn {
    pub precision: Option<usize>,
    pub scale: Option<usize>,
    /// `ZEROFILL` of MySQL
    pub leading_zeroes: bool,
}

/// `java.math.RoundingMode`. `UNNECESSARY` is `HalfEven`: DBeaver switches to it on the first
/// number that needs rounding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rounding {
    Up,
    Down,
    Ceiling,
    Floor,
    HalfUp,
    HalfDown,
    HalfEven,
}

/// How the grid shows numbers: the settings of `NumberDataFormatter`.
///
/// The separators come from the locale, which the caller knows. The scientific pattern is
/// always the default one, `0.###E0`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NumberStyle {
    pub decimal_separator: char,
    pub grouping_separator: char,
    /// Digits in a group, 0 turns grouping off.
    pub grouping: usize,
    pub max_int_digits: usize,
    pub min_int_digits: usize,
    pub max_fraction_digits: usize,
    pub min_fraction_digits: usize,
    pub rounding: Rounding,
    /// `Infinity` instead of `∞`
    pub native_special_values: bool,
    pub scientific_small_values: bool,
    /// Pad the fraction to the scale of the column, up to 16 digits.
    pub use_type_scale: bool,
}

/// The defaults of `NumberFormatSample` for English.
impl Default for NumberStyle {
    fn default() -> Self {
        Self {
            decimal_separator: '.',
            grouping_separator: ',',
            grouping: 3,
            max_int_digits: usize::MAX,
            min_int_digits: 1,
            max_fraction_digits: 10,
            min_fraction_digits: 0,
            rounding: Rounding::HalfEven,
            native_special_values: false,
            scientific_small_values: false,
            use_type_scale: false,
        }
    }
}

impl NumberStyle {
    /// Applies the column type, `NumberDataFormatter.init`. Call it once for each column.
    ///
    /// A minimum above the maximum raises the maximum, step by step as in `DecimalFormat`.
    pub fn for_column(mut self, column: NumericColumn) -> Self {
        let scale = column.scale.unwrap_or(0);
        self.set_min_int(self.min_int_digits);
        if scale > 0 {
            self.max_fraction_digits = self.max_fraction_digits.min(scale);
        }
        self.set_min_fraction(self.min_fraction_digits);
        if self.use_type_scale && scale > 0 {
            self.set_min_fraction(scale.min(16));
        }
        if let Some(precision) = column.precision.filter(|p| column.leading_zeroes && *p > 0) {
            self.set_min_int(precision.saturating_sub(scale));
            if scale > 0 {
                self.set_min_fraction(scale);
            }
            self.grouping = 0;
        }
        self
    }

    fn set_min_int(&mut self, digits: usize) {
        self.min_int_digits = digits;
        self.max_int_digits = self.max_int_digits.max(digits);
    }

    fn set_min_fraction(&mut self, digits: usize) {
        self.min_fraction_digits = digits;
        self.max_fraction_digits = self.max_fraction_digits.max(digits);
    }

    /// Text of a number for the grid. `None` when the value is not a number.
    ///
    /// The number may be rounded and `-0.0` loses its sign: this text is never a source of data.
    pub fn format(&self, value: &Value) -> Option<String> {
        let text = match value {
            Value::Int(v) => v.to_string(),
            Value::Decimal(v) => {
                let (negative, digits) = v.digits();
                return Some(self.format_digits(negative, digits, v.scale().into(), true));
            }
            // Through the shortest text, so that 0.1 does not show the digits of its binary form
            Value::Float(v) if v.is_finite() => float_digits(*v),
            Value::Double(v) if v.is_finite() => double_digits(*v),
            Value::Float(_) | Value::Double(_) => {
                let text = value.text()?;
                return Some(if self.native_special_values {
                    text
                } else {
                    text.replace("Infinity", "∞")
                });
            }
            _ => return None,
        };
        let (mantissa, exponent) = text.split_once('e').unwrap_or((&text, "0"));
        let exponent: i64 = exponent.parse().expect("LowerExp prints a number");
        let unsigned = mantissa.strip_prefix('-').unwrap_or(mantissa);
        let fraction = unsigned
            .split_once('.')
            .map_or(0, |(_, fraction)| fraction.len());
        let digits = unsigned.replace('.', "");
        let negative = mantissa.starts_with('-') && digits.bytes().any(|b| b != b'0');
        let is_decimal = !matches!(value, Value::Int(_));
        Some(self.format_digits(negative, digits, fraction as i64 - exponent, is_decimal))
    }

    /// Formats `digits * 10^-scale`.
    fn format_digits(&self, negative: bool, digits: String, scale: i64, small: bool) -> String {
        let sign = if negative { "-" } else { "" };
        let max_fraction = self.max_fraction_digits.max(self.min_fraction_digits);
        // The number is between 10^exponent and 10^(exponent + 1)
        let exponent = digits.len() as i64 - 1 - scale;
        if self.scientific_small_values
            && small
            && digits != "0"
            && exponent < -(max_fraction as i64)
        {
            let rounded = round(
                &digits,
                digits.len() as i64 - 4,
                Rounding::HalfEven,
                negative,
            );
            // 9.9996 becomes 10.00
            let exponent = exponent + i64::from(rounded.len() > 4.min(digits.len()));
            let fraction = rounded[1..].trim_end_matches('0');
            let point = if fraction.is_empty() {
                String::new()
            } else {
                self.decimal_separator.to_string()
            };
            return format!("{sign}{}{point}{fraction}E{exponent}", &rounded[..1]);
        }
        let drop = scale - max_fraction as i64;
        let (digits, scale) = if drop > 0 {
            (round(&digits, drop, self.rounding, negative), max_fraction)
        } else if scale < 0 && digits != "0" {
            (digits + &"0".repeat(scale.unsigned_abs() as usize), 0)
        } else {
            (digits, scale.max(0) as usize)
        };
        let digits = format!("{digits:0>scale$}");
        let (int, fraction) = digits.split_at(digits.len() - scale);
        let fraction = fraction.trim_end_matches('0');
        let fraction = format!("{fraction:0<width$}", width = self.min_fraction_digits);
        let int = int.trim_start_matches('0');
        let int = &int[int
            .len()
            .saturating_sub(self.max_int_digits.max(self.min_int_digits))..];
        let mut int = format!("{int:0>width$}", width = self.min_int_digits);
        if int.is_empty() && fraction.is_empty() {
            int.push('0');
        }
        let mut out = sign.to_owned();
        for (index, digit) in int.chars().enumerate() {
            let left = int.len() - index;
            if index > 0 && self.grouping > 0 && left.is_multiple_of(self.grouping) {
                out.push(self.grouping_separator);
            }
            out.push(digit);
        }
        if !fraction.is_empty() {
            out.push(self.decimal_separator);
            out.push_str(&fraction);
        }
        out
    }
}

/// Drops the last `drop` digits of a number and rounds the rest. Nothing to drop is fine.
///
/// `DecimalFormat` never rounds a number up when even its first dropped digit is zero: 0.001 with
/// two digits after the point is 0.00 in every mode, `Up` included.
fn round(digits: &str, drop: i64, mode: Rounding, negative: bool) -> String {
    if drop <= 0 {
        return digits.to_owned();
    }
    let kept = digits
        .len()
        .saturating_sub(usize::try_from(drop).unwrap_or(usize::MAX));
    let (head, tail) = digits.split_at(kept);
    let exact = tail.bytes().all(|b| b == b'0');
    if exact || (tail.len() as i64) < drop {
        return if head.is_empty() { "0" } else { head }.to_owned();
    }
    let half = tail.as_bytes()[0].cmp(&b'5').then_with(|| {
        if tail[1..].bytes().all(|b| b == b'0') {
            Ordering::Equal
        } else {
            Ordering::Greater
        }
    });
    let odd = head.bytes().last().is_some_and(|b| b % 2 == 1);
    let up = match mode {
        Rounding::Up => true,
        Rounding::Down => false,
        Rounding::Ceiling => !negative,
        Rounding::Floor => negative,
        Rounding::HalfUp => half.is_ge(),
        Rounding::HalfDown => half.is_gt(),
        Rounding::HalfEven => half.is_gt() || half.is_eq() && odd,
    };
    if !up {
        return if head.is_empty() { "0" } else { head }.to_owned();
    }
    let kept = head.trim_end_matches('9');
    let nines = head.len() - kept.len();
    let mut out = String::new();
    match kept.as_bytes().last() {
        Some(last) => {
            out.push_str(&kept[..kept.len() - 1]);
            out.push(char::from(last + 1));
        }
        None => out.push('1'),
    }
    out + &"0".repeat(nines)
}

/// The binary formatters of DBeaver, `DBConstants.BINARY_FORMATS`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinaryFormat {
    /// Latin-1 with spaces for control characters. Loses data.
    Text,
    /// `00FF`
    Hex,
    /// `0x00FF`
    HexNative,
    /// `x'00FF'`
    HexString,
    Base64,
}

impl BinaryFormat {
    pub fn text(self, bytes: &[u8]) -> String {
        match self {
            Self::Text => bytes
                .iter()
                .map(|b| match b {
                    0..32 | 0x7F..=0xA0 => ' ',
                    b => char::from(*b),
                })
                .collect(),
            Self::Hex => const_hex::encode_upper(bytes),
            Self::HexNative => format!("0x{}", const_hex::encode_upper(bytes)),
            Self::HexString => format!("x'{}'", const_hex::encode_upper(bytes)),
            Self::Base64 => BASE64_STANDARD.encode(bytes),
        }
    }
}

impl Value {
    /// Reads hex digits in any case, without a prefix.
    ///
    /// An odd number of digits or another character is an error. Java reads garbage there.
    pub fn parse_hex(text: &str) -> Result<Self, Error> {
        if text.starts_with("0x") {
            return Err(invalid("The text is not hexadecimal"));
        }
        const_hex::decode(text)
            .map(Self::Bytes)
            .map_err(|_| invalid("The text is not hexadecimal"))
    }
}

/// An array in the notation of `JDBCCollection`: `{1,2}` or `{'a','b'}`.
///
/// NULL looks like an empty string here, and quotes inside are not escaped. DBeaver does the
/// same, so this text is for people only.
pub fn array_text(items: &[Value], quoted: bool) -> String {
    let items: Vec<_> = items
        .iter()
        .map(|item| {
            let (text, quoted) = match item {
                Value::Array(items) => (array_text(items, quoted), true),
                item => (item.text().unwrap_or_default(), quoted),
            };
            if quoted { format!("'{text}'") } else { text }
        })
        .collect();
    format!("{{{}}}", items.join(","))
}

/// A list in the notation of `DBValueFormatting.getDefaultValueDisplayString`: `[1, [NULL]]`.
/// NULL is empty when `null_label` is off.
pub fn list_text(items: &[Value], null_label: bool) -> String {
    let items: Vec<_> = items
        .iter()
        .map(|item| list_item(item, null_label))
        .collect();
    format!("[{}]", items.join(", "))
}

fn list_item(value: &Value, null_label: bool) -> String {
    match value {
        Value::Null if null_label => NULL_LABEL.into(),
        Value::Array(items) => list_text(items, null_label),
        Value::Struct { fields, .. } => {
            let fields: Vec<_> = fields
                .iter()
                .map(|(name, value)| format!("{name}:{}", list_item(value, null_label)))
                .collect();
            format!("{{{}}}", fields.join(", "))
        }
        Value::Bytes(bytes) if bytes.len() > MAX_LIST_BYTES => {
            BinaryFormat::Hex.text(&bytes[..MAX_LIST_BYTES]) + "..."
        }
        value => value.text().unwrap_or_default(),
    }
}
