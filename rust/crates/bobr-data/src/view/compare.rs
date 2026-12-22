//! The order of two values, as `ResultSetModel.resetOrderingImpl` compares them.

use std::cmp::Ordering;
use std::sync::LazyLock;

use bobr_core::quick_filter::fold_char;
use regex::Regex;

use crate::{Decimal, Value};

/// The comparator of the value handler of a column.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SortRule {
    /// Text ignoring case, everything else as `DBUtils.compareDataValues`. NULL is the greatest.
    #[default]
    Default,
    /// `PostgreIntervalValueHandler`: intervals by their length.
    PostgresInterval,
}

impl SortRule {
    pub(super) fn compare(self, a: &Value, b: &Value) -> Ordering {
        match (self, a, b) {
            (Self::PostgresInterval, Value::Text(a), Value::Text(b)) => {
                interval(a).cmp(&interval(b))
            }
            _ => compare(a, b),
        }
    }
}

pub(crate) fn compare(a: &Value, b: &Value) -> Ordering {
    use Value as V;
    match (a, b) {
        (V::Null, V::Null) => Ordering::Equal,
        (V::Null, _) => Ordering::Greater,
        (_, V::Null) => Ordering::Less,
        (V::Text(a), V::Text(b)) => a.chars().map(fold_char).cmp(b.chars().map(fold_char)),
        (V::Int(a), V::Int(b)) => a.cmp(b),
        (V::Decimal(a), V::Decimal(b)) => decimals(a, b),
        (V::Float(a), V::Float(b)) => doubles(f64::from(*a), f64::from(*b)),
        (V::Bool(a), V::Bool(b)) => a.cmp(b),
        // java.util.UUID compares its halves as signed numbers
        (V::Uuid(a), V::Uuid(b)) => halves(*a).cmp(&halves(*b)),
        (V::Date(a), V::Date(b)) => a.cmp(b),
        (V::Time(a), V::Time(b)) => a.cmp(b),
        (V::Timestamp(a), V::Timestamp(b)) => a.cmp(b),
        // OffsetTime: the instant, then the local time
        (V::TimeTz(a, x), V::TimeTz(b, y)) => {
            let utc = |time: &crate::Time, offset: &crate::UtcOffset| {
                i64::from(time.second_of_day()) - i64::from(offset.seconds())
            };
            (utc(a, x), a.nanosecond(), a).cmp(&(utc(b, y), b.nanosecond(), b))
        }
        // Timestamps with a zone are instants
        (
            V::TimestampTz {
                local: a,
                offset: x,
                ..
            },
            V::TimestampTz {
                local: b,
                offset: y,
                ..
            },
        ) => {
            let a = (
                a.epoch_second() - i64::from(x.seconds()),
                a.time.nanosecond(),
            );
            a.cmp(&(
                b.epoch_second() - i64::from(y.seconds()),
                b.time.nanosecond(),
            ))
        }
        (V::Bytes(a), V::Bytes(b)) => a.cmp(b),
        _ => match (double(a), double(b)) {
            // Numbers of different classes
            (Some(a), Some(b)) => doubles(a, b),
            // String.compareTo goes by UTF-16 units
            _ => {
                let units = |value: &Value| value.text().unwrap_or_default();
                units(a).encode_utf16().cmp(units(b).encode_utf16())
            }
        },
    }
}

fn halves(uuid: u128) -> (i64, i64) {
    ((uuid >> 64) as i64, uuid as i64)
}

pub(crate) fn double(value: &Value) -> Option<f64> {
    match value {
        Value::Int(v) => Some(*v as f64),
        Value::Decimal(v) => v.to_plain_string().parse().ok(),
        Value::Float(v) => Some(f64::from(*v)),
        Value::Double(v) => Some(*v),
        _ => None,
    }
}

/// `Double.compare`: `-0.0` is before `0.0`, every NaN is equal and after everything.
fn doubles(a: f64, b: f64) -> Ordering {
    match (a.is_nan(), b.is_nan()) {
        (false, false) => a.total_cmp(&b),
        (x, y) => x.cmp(&y),
    }
}

/// `BigDecimal.compareTo`: exact, the scale does not count.
fn decimals(a: &Decimal, b: &Decimal) -> Ordering {
    // Sign, then the power of ten of the first digit, then the digits
    let key = |value: &Decimal| {
        let (negative, digits) = value.digits();
        let significant = digits.trim_end_matches('0');
        let sign = match (significant.is_empty(), negative) {
            (true, _) => 0,
            (false, true) => -1,
            (false, false) => 1,
        };
        let power = digits.len() as i64 - i64::from(value.scale());
        (sign, power, significant.to_owned())
    };
    let ((a_sign, a_power, a_digits), (b_sign, b_power, b_digits)) = (key(a), key(b));
    let magnitude = (a_power, a_digits).cmp(&(b_power, b_digits));
    a_sign.cmp(&b_sign).then(match a_sign {
        0 => Ordering::Equal,
        1 => magnitude,
        _ => magnitude.reverse(),
    })
}

/// `PostgreIntervalValueHandler.getSecondsFromInterval`, in milliseconds despite its name.
fn interval(text: &str) -> i64 {
    static PATTERN: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"(?i-u)(?<sign>-)?\s*(?:(?<years>\d+)\s+years?)?\s*",
            r"(?:(?<months>\d+)\s+mon(?:s|ths)?)?\s*(?:(?<days>\d+)\s+days?)?\s*",
            r"(?:(?<time>\d{2}:\d{2}:\d{2}(?:\.\d+)?))?\b",
        ))
        .expect("the pattern is valid")
    });
    const SECOND: i64 = 1000;
    const DAY: i64 = 24 * 60 * 60 * SECOND;
    let Some(found) = PATTERN.captures(text) else {
        return 0;
    };
    let number = |name: &str| {
        found
            .name(name)
            .and_then(|part| part.as_str().parse::<i64>().ok())
            .unwrap_or(0)
    };
    let mut total = number("years")
        .saturating_mul(365 * DAY)
        .saturating_add(number("months").saturating_mul(30 * DAY))
        .saturating_add(number("days").saturating_mul(DAY));
    if let Some(time) = found.name("time") {
        // Two digits each, the pattern says so
        let part = |at: usize| time.as_str()[at..at + 2].parse::<i64>().unwrap_or(0);
        // The fraction of a second is lost, as in Java
        total = total.saturating_add((part(0) * 3600 + part(3) * 60 + part(6)) * SECOND);
    }
    if found.name("sign").is_some() {
        -total
    } else {
        total
    }
}
