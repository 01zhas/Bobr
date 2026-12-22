//! Compares the values with what the Java client printed, see `README.md`.

use std::fs;

use bobr_data::*;

const FIXTURE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/values.tsv");
const ERROR: &str = "!error";

fn unescape(field: &str) -> String {
    let mut out = String::new();
    let mut chars = field.chars();
    while let Some(c) = chars.next() {
        out.push(match c {
            '\\' => match chars.next() {
                Some('t') => '\t',
                Some('n') => '\n',
                Some('r') => '\r',
                Some('0') => '\0',
                Some(c) => c,
                None => panic!("Broken escape"),
            },
            c => c,
        });
    }
    out
}

fn hex(bytes: &[u8]) -> String {
    BinaryFormat::Hex.text(bytes)
}

fn encode(value: &Value) -> String {
    let mut out = Vec::new();
    value.encode(&mut out).unwrap();
    hex(&out)
}

/// Reads a value written by Java and checks that nothing is lost on the way back.
fn decode(text: &str) -> Value {
    let Value::Bytes(bytes) = Value::parse_hex(text).unwrap() else {
        unreachable!()
    };
    let value = Value::decode(&bytes).unwrap();
    assert_eq!(encode(&value), text, "{value:?}");
    value
}

fn parsed<E>(value: Result<Value, E>) -> String {
    value.map_or(ERROR.into(), |value| encode(&value))
}

fn number_style(style: &str) -> NumberStyle {
    let parts: Vec<_> = style.split(',').collect();
    let number = |index: usize| parts[index].parse::<usize>().unwrap();
    NumberStyle {
        grouping: if parts[0] == "true" { number(1) } else { 0 },
        max_int_digits: number(2),
        min_int_digits: number(3),
        max_fraction_digits: number(4),
        min_fraction_digits: number(5),
        rounding: match parts[6] {
            "UP" => Rounding::Up,
            "DOWN" => Rounding::Down,
            "CEILING" => Rounding::Ceiling,
            "FLOOR" => Rounding::Floor,
            "HALF_UP" => Rounding::HalfUp,
            "HALF_DOWN" => Rounding::HalfDown,
            _ => Rounding::HalfEven,
        },
        native_special_values: parts[7] == "true",
        scientific_small_values: parts[8] == "true",
        use_type_scale: parts[9] == "true",
        ..NumberStyle::default()
    }
    .for_column(NumericColumn {
        precision: parts[10].parse().ok(),
        scale: parts[11].parse().ok(),
        leading_zeroes: parts[12] == "true",
    })
}

fn run(fields: &[String]) -> String {
    let fields: Vec<_> = fields.iter().map(String::as_str).collect();
    let items = |text: &str| match decode(text) {
        Value::Array(items) => items,
        value => panic!("Not an array: {value:?}"),
    };
    match fields[..] {
        ["java-string", value] => decode(value).text().unwrap(),
        ["native", mode, value] => decode(value).number_text(mode == "scientific").unwrap(),
        ["number", style, value] => number_style(style).format(&decode(value)).unwrap(),
        ["parse-number", kind, text] => parsed(Value::parse_number(
            text,
            match kind {
                "integer" => NumberKind::Integer,
                "decimal" => NumberKind::Decimal,
                "float" => NumberKind::Float,
                _ => NumberKind::Double,
            },
        )),
        ["date", pattern, zone, value] => {
            let zone = (!zone.is_empty()).then(|| TimeZone::named(zone).unwrap());
            Pattern::new(pattern)
                .unwrap()
                .format(&decode(value), zone.as_ref())
                .unwrap_or(ERROR.into())
        }
        ["parse-date", pattern, text] => parsed(Pattern::new(pattern).unwrap().parse(text)),
        ["bytes", format, value] => {
            let Value::Bytes(bytes) = decode(value) else {
                panic!("Not bytes")
            };
            match format {
                "String" => BinaryFormat::Text,
                "Hex" => BinaryFormat::Hex,
                "HexNative" => BinaryFormat::HexNative,
                "HexString" => BinaryFormat::HexString,
                _ => BinaryFormat::Base64,
            }
            .text(&bytes)
        }
        ["parse-hex", text] => parsed(Value::parse_hex(text)),
        ["array", mode, value] => array_text(&items(value), mode == "quoted"),
        ["list", mode, value] => list_text(&items(value), mode == "ui"),
        ["struct", value] => decode(value).text().unwrap(),
        _ => panic!("Unknown case {fields:?}"),
    }
}

/// `DecimalFormat` takes the digits of a large `double` or `float` from an old algorithm of the JDK,
/// which prints `1.0E23` as `99999999999999990000000`. Rust prints the shortest digits. Such a pair
/// is a known difference only if both texts are the same binary number and Rust is not longer.
fn same_large_number(fields: &[String], java: &str, rust: &str) -> bool {
    if fields[..2] != ["native", "plain"] {
        return false;
    }
    let significant = |text: &str| text.trim_end_matches('0').len();
    let same = match decode(&fields[2]) {
        Value::Double(value) => [java, rust].iter().all(|text| text.parse() == Ok(value)),
        Value::Float(value) => [java, rust]
            .iter()
            .all(|text| text.parse() == Ok(f64::from(value))),
        _ => false,
    };
    same && significant(rust) <= significant(java)
}

#[test]
fn matches_java() {
    let long = std::env::var("BOBR_VALUE_CASES").ok();
    let cases = fs::read_to_string(long.as_deref().unwrap_or(FIXTURE)).unwrap();
    let mut failures = Vec::new();
    let (mut count, mut known) = (0, 0);
    for line in cases.lines() {
        let mut fields: Vec<_> = line.split('\t').map(unescape).collect();
        let expected = fields.pop().unwrap();
        let actual = run(&fields);
        count += 1;
        if actual != expected && same_large_number(&fields, &expected, &actual) {
            known += 1;
        } else if actual != expected {
            failures.push(format!(
                "{fields:?}\n  java {expected:?}\n  rust {actual:?}"
            ));
        }
    }
    println!("{count} cases, {known} known differences");
    assert!(count > 1000, "Only {count} cases");
    if long.is_none() {
        assert_eq!(known, 2, "The number of known differences has changed");
    }
    assert!(
        failures.is_empty(),
        "{} of {count} cases differ:\n{}",
        failures.len(),
        failures[..failures.len().min(40)].join("\n")
    );
}

fn opaque(text: Option<&str>) -> Value {
    Value::Opaque(Opaque {
        provider: "mysql".into(),
        type_name: "DATE".into(),
        text: text.map(Into::into),
    })
}

fn date(year: i32, month: u8, day: u8) -> Date {
    Date::new(year, month, day).unwrap()
}

fn instant(local: DateTime, hours: i32, zone: Option<&str>) -> Value {
    Value::TimestampTz {
        local,
        offset: UtcOffset::new(hours * 3600).unwrap(),
        zone: zone.map(Into::into),
    }
}

#[test]
fn round_trip_loses_nothing() {
    let overlap = DateTime {
        date: date(2024, 11, 3),
        time: Time::new(1, 30, 0, 123_456_789).unwrap(),
    };
    let summer = instant(overlap, -4, Some("America/New_York"));
    let winter = instant(overlap, -5, Some("America/New_York"));
    assert_ne!(summer, winter);
    let values = [
        Value::Null,
        Value::Text(String::new()),
        Value::Bytes(vec![]),
        Value::Array(vec![]),
        Value::parse_number(
            "-0.12345678901234567890123456789012345678",
            NumberKind::Decimal,
        )
        .unwrap(),
        Value::parse_number("1.10", NumberKind::Decimal).unwrap(),
        Value::parse_number("1E+30", NumberKind::Decimal).unwrap(),
        Value::Text("Қазақ 😀 e\u{301}\0".into()),
        Value::Bytes(vec![0x00, 0xFF]),
        summer,
        winter,
        Value::Date(date(-4712, 1, 1)),
        Value::Date(date(294_276, 12, 31)),
        Value::Struct {
            type_name: "t".into(),
            fields: vec![(
                "a".into(),
                Value::Array(vec![Value::Null, Value::Text(String::new()), opaque(None)]),
            )],
        },
        opaque(Some("0000-00-00")),
        opaque(Some("")),
    ];
    for (index, value) in values.iter().enumerate() {
        let copy = decode(&encode(value));
        assert_eq!(&copy, value);
        for other in &values[index + 1..] {
            assert_ne!(encode(value), encode(other));
        }
    }
    // Equality of numbers hides these two
    let Value::Double(zero) = decode(&encode(&Value::Double(-0.0))) else {
        panic!()
    };
    assert_eq!(zero.to_bits(), (-0.0_f64).to_bits());
    let nan = f64::from_bits(0x7FF8_0000_0000_0001);
    let Value::Double(copy) = decode(&encode(&Value::Double(nan))) else {
        panic!()
    };
    assert_eq!(copy.to_bits(), nan.to_bits());
}

#[test]
fn number_text_reads_back() {
    for text in [
        "12345678901234567890123456789012345678",
        "-0.00000000000000000000000000000000000100",
    ] {
        let value = Value::parse_number(text, NumberKind::Decimal).unwrap();
        assert_eq!(value.number_text(false).unwrap(), text);
        let text = value.number_text(true).unwrap();
        assert_eq!(
            Value::parse_number(&text, NumberKind::Decimal).unwrap(),
            value
        );
    }
    assert_eq!(Value::Double(-0.0).number_text(false).unwrap(), "-0.0");
    assert_eq!(
        Value::parse_number("", NumberKind::Double).unwrap(),
        Value::Null
    );
}

#[test]
fn unknown_type_is_shown_but_not_edited() {
    let value = opaque(None);
    assert_eq!(value.text().unwrap(), "[DATE]");
    assert_eq!(opaque(Some("0000-00-00")).text().unwrap(), "0000-00-00");
    assert_eq!(value.number_text(false), None);
    assert!(Pattern::new("yyyy").unwrap().format(&value, None).is_err());
    let nested = Value::Struct {
        type_name: "t".into(),
        fields: vec![("a".into(), Value::Array(vec![Value::Int(1), value]))],
    };
    assert!(!nested.is_editable());
    assert!(Value::Array(vec![Value::Null, Value::Int(1)]).is_editable());
}

#[test]
fn zones_cover_years_beyond_9999() {
    let pattern = Pattern::new("yyyy-MM-dd HH:mm:ss Z").unwrap();
    let new_york = TimeZone::named("America/New_York").unwrap();
    let noon = Time::new(12, 0, 0, 0).unwrap();
    for (year, month, expected) in [
        (294_276, 7, "+294276-07-01 08:00:00 -0400"),
        (294_276, 1, "+294276-01-01 07:00:00 -0500"),
        (-20_000, 7, "+20001-07-01 07:03:58 -0456"),
    ] {
        let local = DateTime {
            date: date(year, month, 1),
            time: noon,
        };
        let text = pattern.format(&instant(local, 0, None), Some(&new_york));
        assert_eq!(text.unwrap(), expected);
    }
    let local = DateTime {
        date: date(294_276, 7, 1),
        time: noon,
    };
    let text = pattern
        .format(&Value::Timestamp(local), Some(&new_york))
        .unwrap();
    assert_eq!(text, "+294276-07-01 12:00:00 -0400");
    assert_eq!(pattern.parse(&text).unwrap(), instant(local, -4, None));
    assert!(TimeZone::named("Nowhere/City").is_err());
}

#[test]
fn unsupported_patterns_are_refused() {
    for pattern in [
        "MMM",
        "hh:mm a",
        "EEE",
        "ss.n",
        "ss.ffffff",
        "[SSS]",
        "'open",
        "X",
        "SSSSSSSSSS",
        "ZZZZ",
        "yyyyyyyyyy",
    ] {
        assert!(Pattern::new(pattern).is_err(), "{pattern}");
    }
}

#[test]
fn broken_bytes_are_refused() {
    let broken: &[&[u8]] = &[
        &[],
        &[99],
        &[0, 0],
        &[1, 2],
        &[2, 0, 0],
        &[3, 0, 0, 0, 0, 0, 0, 0, 0],
        &[6, 0, 0, 0, 1, 0xFF],
        &[6, 0x7F, 0xFF, 0xFF, 0xFF],
        &[7, 0xFF, 0xFF, 0xFF, 0xFF],
        &[9, 0, 0, 7, 0xE7, 2, 29],
        &[10, 0, 1, 0x51, 0x80, 0, 0, 0, 0],
        &[11, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xFD, 0x21],
        &[14, 0x7F, 0xFF, 0xFF, 0xFF, 0],
    ];
    for bytes in broken {
        assert!(Value::decode(bytes).is_err(), "{bytes:?}");
    }
    let nested = |depth| (0..depth).fold(Value::Null, |value, _| Value::Array(vec![value]));
    let mut out = Vec::new();
    nested(64).encode(&mut out).unwrap();
    assert_eq!(Value::decode(&out).unwrap(), nested(64));
    assert!(nested(65).encode(&mut Vec::new()).is_err());
    let mut deeper = vec![14, 0, 0, 0, 1];
    deeper.extend(out);
    assert!(Value::decode(&deeper).is_err());
}

#[test]
fn huge_scale_does_not_fill_the_memory() {
    let value = Value::parse_number("1E+2147483647", NumberKind::Decimal).unwrap();
    assert_eq!(value.number_text(false).unwrap(), "1E+2147483647");
}
