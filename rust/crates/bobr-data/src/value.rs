use bobr_core::Error;

use crate::{Date, DateTime, Decimal, Time, UtcOffset, invalid};

/// One value of a result set.
///
/// `Null` differs from an empty string, an empty array and an empty byte string.
/// `PartialEq` compares floating point numbers as IEEE 754 does: `NaN != NaN`, `-0.0 == 0.0`.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Null,
    Bool(bool),
    /// Any integer that fits: the width belongs to the column type.
    Int(i64),
    /// `NUMERIC`, `DECIMAL` and integers beyond 64 bits. The scale is part of the value.
    Decimal(Decimal),
    Float(f32),
    Double(f64),
    Text(String),
    Bytes(Vec<u8>),
    Uuid(u128),
    Date(Date),
    Time(Time),
    TimeTz(Time, UtcOffset),
    /// A date and time without a zone.
    Timestamp(DateTime),
    /// An instant. The offset tells the two sides of a DST overlap apart.
    TimestampTz {
        local: DateTime,
        offset: UtcOffset,
        /// IANA name when the driver gave one.
        zone: Option<String>,
    },
    Array(Vec<Value>),
    Struct {
        type_name: String,
        fields: Vec<(String, Value)>,
    },
    /// A value that Bobr cannot represent. See [`Opaque`].
    Opaque(Opaque),
    /// A large object which stays with the driver. See [`Lob`].
    Lob(Lob),
}

/// A large object: only its beginning is here, the rest is read through [`crate::LobSource`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lob {
    /// The handle of the JVM side. It is valid while the page which brought it is loaded.
    pub id: u64,
    /// Bytes of binary content, characters of text, when the driver knows.
    pub length: Option<u64>,
    pub preview: LobPreview,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LobPreview {
    Bytes(Vec<u8>),
    /// Cut at a character boundary by the sender.
    Text(String),
}

/// The JDBC worker cuts a longer text of a value of no known type.
const WHOLE_TEXT: usize = 64 * 1024 - 1;

/// What is known about a value that has no type of its own here.
///
/// It is never guessed: it does not turn into an empty string or a float. Only PostgreSQL values
/// are replaced, by text, see [`Value::is_replaceable`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Opaque {
    /// DBeaver provider id, for example `mysql`.
    pub provider: String,
    pub type_name: String,
    /// The text of the driver, when it has one.
    pub text: Option<String>,
}

/// The target type for [`Value::parse_number`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NumberKind {
    /// Becomes a `Decimal` with scale 0 beyond 64 bits.
    Integer,
    Decimal,
    Float,
    Double,
}

impl Value {
    pub fn is_null(&self) -> bool {
        matches!(self, Self::Null)
    }

    /// Whether the whole value can be edited: an unknown part anywhere inside forbids it.
    pub fn is_editable(&self) -> bool {
        match self {
            Self::Array(items) => items.iter().all(Self::is_editable),
            Self::Struct { fields, .. } => fields.iter().all(|(_, value)| value.is_editable()),
            Self::Opaque(_) => false,
            _ => true,
        }
    }

    /// Whether another value can be written over this one. PostgreSQL reads back the text it
    /// writes for money, hstore, interval, json, ranges and the like, so such a value can be
    /// replaced by text when its whole text is here.
    pub fn is_replaceable(&self) -> bool {
        match self {
            Self::Opaque(opaque) => {
                let whole = |text: &String| text.chars().count() < WHOLE_TEXT;
                opaque.provider == "postgresql" && opaque.text.as_ref().is_some_and(whole)
            }
            _ => self.is_editable(),
        }
    }

    /// Reads a number typed by the user or sent as text. Empty text is `Null`, as in Java.
    ///
    /// The whole text must be a number in the notation of the Java language, without grouping.
    /// Text in the notation of a locale is an error, not a guess.
    pub fn parse_number(text: &str, kind: NumberKind) -> Result<Self, Error> {
        if text.is_empty() {
            return Ok(Self::Null);
        }
        match kind {
            NumberKind::Integer => {
                let digits = text.strip_prefix(['+', '-']).unwrap_or(text);
                if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
                    return Err(invalid("The text is not an integer"));
                }
                match text.parse() {
                    Ok(value) => Ok(Self::Int(value)),
                    Err(_) => text.parse().map(Self::Decimal),
                }
            }
            NumberKind::Decimal => text.parse().map(Self::Decimal),
            NumberKind::Float => parse_float(text).map(Self::Float),
            NumberKind::Double => parse_float(text).map(Self::Double),
        }
    }
}

fn parse_float<T: std::str::FromStr>(text: &str) -> Result<T, Error> {
    // Double.valueOf drops everything up to a space around the number
    let text = text.trim_matches(|c| c <= ' ');
    let unsigned = text.strip_prefix(['+', '-']).unwrap_or(text);
    // Rust also reads "inf" and "nan" in any case, Java only these two words
    let known = matches!(unsigned, "NaN" | "Infinity");
    // Java takes the suffix of its float literals: 1d, 1.5F
    let text = if known {
        text
    } else {
        text.strip_suffix(['d', 'D', 'f', 'F']).unwrap_or(text)
    };
    let unsigned = text.strip_prefix(['+', '-']).unwrap_or(text);
    if !known && unsigned.contains(|c: char| c.is_ascii_alphabetic() && !matches!(c, 'e' | 'E')) {
        return Err(invalid("The text is not a floating point number"));
    }
    text.parse()
        .map_err(|_| invalid("The text is not a floating point number"))
}
