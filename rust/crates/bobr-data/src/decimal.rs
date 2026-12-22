use std::fmt;
use std::str::FromStr;

use bobr_core::Error;
use num_bigint::BigInt;

use crate::invalid;

/// A decimal number of any precision: `unscaled * 10^-scale`, the model of `java.math.BigDecimal`.
///
/// `1.0` and `1.00` are different values. There is no negative zero.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decimal {
    pub(crate) unscaled: BigInt,
    pub(crate) scale: i32,
}

/// Longest text without an exponent. `1E+2147483647` would need gigabytes.
const MAX_PLAIN_LENGTH: u64 = 1 << 20;

impl Decimal {
    /// `unscaled` is a big-endian two's complement number, as `BigInteger.toByteArray` gives it.
    pub fn from_be_bytes(unscaled: &[u8], scale: i32) -> Self {
        Self {
            unscaled: BigInt::from_signed_bytes_be(unscaled),
            scale,
        }
    }

    pub fn scale(&self) -> i32 {
        self.scale
    }

    /// Text without an exponent, `BigDecimal.toPlainString`.
    ///
    /// A number that needs more than a megabyte of zeroes keeps the exponent.
    pub fn to_plain_string(&self) -> String {
        if u64::from(self.scale.unsigned_abs()) > MAX_PLAIN_LENGTH {
            return self.to_string();
        }
        let (negative, digits) = self.digits();
        let zero = digits == "0";
        let text = match usize::try_from(self.scale) {
            Ok(0) => digits,
            Ok(scale) => {
                let digits = format!("{digits:0>width$}", width = scale + 1);
                let (int, fraction) = digits.split_at(digits.len() - scale);
                format!("{int}.{fraction}")
            }
            Err(_) if zero => digits,
            Err(_) => digits + &"0".repeat(self.scale.unsigned_abs() as usize),
        };
        if negative { format!("-{text}") } else { text }
    }

    /// Sign and decimal digits of the unscaled number.
    pub(crate) fn digits(&self) -> (bool, String) {
        let text = self.unscaled.to_string();
        match text.strip_prefix('-') {
            Some(digits) => (true, digits.to_owned()),
            None => (false, text),
        }
    }
}

/// `BigDecimal.toString`: the scale can be read back from the text.
impl fmt::Display for Decimal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (negative, digits) = self.digits();
        let exponent = digits.len() as i64 - 1 - i64::from(self.scale);
        if self.scale >= 0 && exponent >= -6 {
            return f.write_str(&self.to_plain_string());
        }
        if negative {
            f.write_str("-")?;
        }
        let (first, rest) = digits.split_at(1);
        f.write_str(first)?;
        if !rest.is_empty() {
            write!(f, ".{rest}")?;
        }
        if exponent != 0 {
            write!(f, "E{exponent:+}")?;
        }
        Ok(())
    }
}

/// `new BigDecimal(String)`, ASCII digits only.
impl FromStr for Decimal {
    type Err = Error;

    fn from_str(text: &str) -> Result<Self, Error> {
        let bad = || invalid("The text is not a decimal number");
        let (mantissa, exponent) = match text.split_once(['e', 'E']) {
            Some((mantissa, exponent)) => {
                let digits = exponent.strip_prefix(['+', '-']).unwrap_or(exponent);
                if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
                    return Err(bad());
                }
                (mantissa, exponent.parse::<i64>().map_err(|_| bad())?)
            }
            None => (text, 0),
        };
        let unsigned = mantissa.strip_prefix(['+', '-']).unwrap_or(mantissa);
        let (int, fraction) = unsigned.split_once('.').unwrap_or((unsigned, ""));
        let digits = [int, fraction].concat();
        if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return Err(bad());
        }
        let scale = (fraction.len() as i64)
            .checked_sub(exponent)
            .and_then(|scale| i32::try_from(scale).ok())
            .ok_or_else(bad)?;
        let unscaled: BigInt = digits.parse().map_err(|_| bad())?;
        Ok(Self {
            unscaled: if mantissa.starts_with('-') {
                -unscaled
            } else {
                unscaled
            },
            scale,
        })
    }
}
