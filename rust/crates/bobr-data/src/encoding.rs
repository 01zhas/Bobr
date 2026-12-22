//! Binary form of a value: a tag byte and a big-endian body, the layout of `DataOutputStream`.
//!
//! The tags are a contract with the JVM side. Do not renumber them.

use bobr_core::Error;

use crate::{Date, DateTime, Decimal, Lob, LobPreview, Opaque, Time, UtcOffset, Value, invalid};

/// Deeper nesting is refused, so that hostile data cannot exhaust the stack.
const MAX_DEPTH: usize = 64;

impl Value {
    /// Appends the lossless binary form to `out`. Fails only on nesting beyond 64 levels.
    pub fn encode(&self, out: &mut Vec<u8>) -> Result<(), Error> {
        write(self, out, 0)
    }

    /// Reads the cells of a row, encoded one after another, which take the whole of `bytes`.
    pub(crate) fn decode_row(bytes: &[u8], columns: usize) -> Result<Vec<Self>, Error> {
        let mut reader = Reader(bytes);
        let row = (0..columns)
            .map(|_| reader.value(0))
            .collect::<Result<_, _>>()?;
        if reader.0.is_empty() {
            Ok(row)
        } else {
            Err(invalid("Extra bytes after the encoded row"))
        }
    }

    /// Reads a value that takes the whole of `bytes`.
    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        let mut reader = Reader(bytes);
        let value = reader.value(0)?;
        if reader.0.is_empty() {
            Ok(value)
        } else {
            Err(invalid("Extra bytes after the encoded value"))
        }
    }
}

/// A cell as it lies in a page: text is not copied out.
pub(crate) enum Stored<'a> {
    Text(&'a str),
    Other(Value),
}

/// The cells of an encoded row, one at a time. The bytes must be ones which [`Value::encode`]
/// wrote.
pub(crate) struct Cells<'a>(Reader<'a>);

impl<'a> Cells<'a> {
    pub(crate) fn new(row: &'a [u8]) -> Self {
        Self(Reader(row))
    }
}

impl<'a> Iterator for Cells<'a> {
    type Item = Stored<'a>;

    fn next(&mut self) -> Option<Stored<'a>> {
        const OWN: &str = "the page holds only rows which it encoded";
        Some(match self.0.0.first()? {
            6 => {
                self.0.take(1).expect(OWN);
                let bytes = self.0.bytes().expect(OWN);
                Stored::Text(std::str::from_utf8(bytes).expect(OWN))
            }
            _ => Stored::Other(self.0.value(0).expect(OWN)),
        })
    }
}

fn write(value: &Value, out: &mut Vec<u8>, depth: usize) -> Result<(), Error> {
    if depth > MAX_DEPTH {
        return Err(too_deep());
    }
    match value {
        Value::Null => out.push(0),
        Value::Bool(v) => out.extend([1, u8::from(*v)]),
        Value::Int(v) => {
            out.push(2);
            out.extend(v.to_be_bytes());
        }
        Value::Decimal(v) => {
            out.push(3);
            out.extend(v.scale.to_be_bytes());
            write_bytes(&v.unscaled.to_signed_bytes_be(), out)?;
        }
        Value::Float(v) => {
            out.push(4);
            out.extend(v.to_be_bytes());
        }
        Value::Double(v) => {
            out.push(5);
            out.extend(v.to_be_bytes());
        }
        Value::Text(v) => {
            out.push(6);
            write_bytes(v.as_bytes(), out)?;
        }
        Value::Bytes(v) => {
            out.push(7);
            write_bytes(v, out)?;
        }
        Value::Uuid(v) => {
            out.push(8);
            out.extend(v.to_be_bytes());
        }
        Value::Date(v) => {
            out.push(9);
            write_date(*v, out);
        }
        Value::Time(v) => {
            out.push(10);
            write_time(*v, out);
        }
        Value::TimeTz(time, offset) => {
            out.push(11);
            write_time(*time, out);
            out.extend(offset.seconds().to_be_bytes());
        }
        Value::Timestamp(v) => {
            out.push(12);
            write_date(v.date, out);
            write_time(v.time, out);
        }
        Value::TimestampTz {
            local,
            offset,
            zone,
        } => {
            out.push(13);
            write_date(local.date, out);
            write_time(local.time, out);
            out.extend(offset.seconds().to_be_bytes());
            write_bytes(zone.as_deref().unwrap_or("").as_bytes(), out)?;
        }
        Value::Array(items) => {
            out.push(14);
            write_length(items.len(), out)?;
            for item in items {
                write(item, out, depth + 1)?;
            }
        }
        Value::Struct { type_name, fields } => {
            out.push(15);
            write_bytes(type_name.as_bytes(), out)?;
            write_length(fields.len(), out)?;
            for (name, value) in fields {
                write_bytes(name.as_bytes(), out)?;
                write(value, out, depth + 1)?;
            }
        }
        Value::Lob(v) => {
            out.push(17);
            out.extend(v.id.to_be_bytes());
            out.push(u8::from(v.length.is_some()));
            if let Some(length) = v.length {
                out.extend(length.to_be_bytes());
            }
            match &v.preview {
                LobPreview::Bytes(bytes) => {
                    out.push(0);
                    write_bytes(bytes, out)?;
                }
                LobPreview::Text(text) => {
                    out.push(1);
                    write_bytes(text.as_bytes(), out)?;
                }
            }
        }
        Value::Opaque(v) => {
            out.push(16);
            write_bytes(v.provider.as_bytes(), out)?;
            write_bytes(v.type_name.as_bytes(), out)?;
            out.push(u8::from(v.text.is_some()));
            if let Some(text) = &v.text {
                write_bytes(text.as_bytes(), out)?;
            }
        }
    }
    Ok(())
}

fn write_date(date: Date, out: &mut Vec<u8>) {
    out.extend(date.year().to_be_bytes());
    out.extend([date.month(), date.day()]);
}

fn write_time(time: Time, out: &mut Vec<u8>) {
    out.extend(time.second_of_day().to_be_bytes());
    out.extend(time.nanosecond().to_be_bytes());
}

fn write_bytes(bytes: &[u8], out: &mut Vec<u8>) -> Result<(), Error> {
    write_length(bytes.len(), out)?;
    out.extend(bytes);
    Ok(())
}

/// Lengths are Java `int`s.
fn write_length(length: usize, out: &mut Vec<u8>) -> Result<(), Error> {
    let length = i32::try_from(length).map_err(|_| invalid("The value is longer than 2 GiB"))?;
    out.extend(length.to_be_bytes());
    Ok(())
}

fn too_deep() -> Error {
    invalid("The value is nested deeper than 64 levels")
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn value(&mut self, depth: usize) -> Result<Value, Error> {
        if depth > MAX_DEPTH {
            return Err(too_deep());
        }
        Ok(match u8::from_be_bytes(self.array()?) {
            0 => Value::Null,
            1 => Value::Bool(self.flag()?),
            2 => Value::Int(i64::from_be_bytes(self.array()?)),
            3 => {
                let scale = self.int()?;
                let unscaled = self.bytes()?;
                if unscaled.is_empty() {
                    return Err(invalid("The decimal number has no digits"));
                }
                Value::Decimal(Decimal::from_be_bytes(unscaled, scale))
            }
            4 => Value::Float(f32::from_be_bytes(self.array()?)),
            5 => Value::Double(f64::from_be_bytes(self.array()?)),
            6 => Value::Text(self.text()?),
            7 => Value::Bytes(self.bytes()?.to_vec()),
            8 => Value::Uuid(u128::from_be_bytes(self.array()?)),
            9 => Value::Date(self.date()?),
            10 => Value::Time(self.time()?),
            11 => Value::TimeTz(self.time()?, self.offset()?),
            12 => Value::Timestamp(self.date_time()?),
            13 => Value::TimestampTz {
                local: self.date_time()?,
                offset: self.offset()?,
                zone: Some(self.text()?).filter(|zone| !zone.is_empty()),
            },
            14 => Value::Array(
                (0..self.length()?)
                    .map(|_| self.value(depth + 1))
                    .collect::<Result<_, _>>()?,
            ),
            15 => Value::Struct {
                type_name: self.text()?,
                fields: (0..self.length()?)
                    .map(|_| Ok((self.text()?, self.value(depth + 1)?)))
                    .collect::<Result<_, Error>>()?,
            },
            16 => Value::Opaque(Opaque {
                provider: self.text()?,
                type_name: self.text()?,
                text: if self.flag()? {
                    Some(self.text()?)
                } else {
                    None
                },
            }),
            17 => Value::Lob(Lob {
                id: u64::from_be_bytes(self.array()?),
                length: if self.flag()? {
                    Some(u64::from_be_bytes(self.array()?))
                } else {
                    None
                },
                preview: if self.flag()? {
                    LobPreview::Text(self.text()?)
                } else {
                    LobPreview::Bytes(self.bytes()?.to_vec())
                },
            }),
            _ => return Err(invalid("Unknown tag of an encoded value")),
        })
    }

    fn take(&mut self, length: usize) -> Result<&'a [u8], Error> {
        let (head, tail) = self
            .0
            .split_at_checked(length)
            .ok_or_else(|| invalid("The encoded value ends too early"))?;
        self.0 = tail;
        Ok(head)
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N], Error> {
        let mut array = [0; N];
        array.copy_from_slice(self.take(N)?);
        Ok(array)
    }

    fn int(&mut self) -> Result<i32, Error> {
        Ok(i32::from_be_bytes(self.array()?))
    }

    fn flag(&mut self) -> Result<bool, Error> {
        match self.array()? {
            [0] => Ok(false),
            [1] => Ok(true),
            _ => Err(invalid("The encoded flag is neither 0 nor 1")),
        }
    }

    fn length(&mut self) -> Result<usize, Error> {
        usize::try_from(self.int()?).map_err(|_| invalid("Negative length in an encoded value"))
    }

    fn bytes(&mut self) -> Result<&'a [u8], Error> {
        let length = self.length()?;
        self.take(length)
    }

    fn text(&mut self) -> Result<String, Error> {
        String::from_utf8(self.bytes()?.to_vec())
            .map_err(|_| invalid("The encoded text is not UTF-8"))
    }

    fn date(&mut self) -> Result<Date, Error> {
        let year = self.int()?;
        let [month, day] = self.array()?;
        Date::new(year, month, day)
    }

    fn time(&mut self) -> Result<Time, Error> {
        let second = u32::from_be_bytes(self.array()?);
        Time::from_second_of_day(second, u32::from_be_bytes(self.array()?))
    }

    fn date_time(&mut self) -> Result<DateTime, Error> {
        Ok(DateTime {
            date: self.date()?,
            time: self.time()?,
        })
    }

    fn offset(&mut self) -> Result<UtcOffset, Error> {
        UtcOffset::new(self.int()?)
    }
}
