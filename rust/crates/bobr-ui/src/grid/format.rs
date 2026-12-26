//! How the table shows numbers, dates and times: the data format preferences of DBeaver.

use bobr_data::{NumberStyle, NumericColumn, Pattern, Rounding, TimeZone, Value};

use crate::settings::model::{
    DATE_PATTERN, GRID_ODD_ROWS, NUMBER_DECIMAL_SEPARATOR, NUMBER_GROUPING,
    NUMBER_GROUPING_SEPARATOR, NUMBER_GROUPING_SIZE, NUMBER_MAX_FRACTION, NUMBER_MIN_FRACTION,
    NUMBER_NATIVE, NUMBER_ROUNDING, NUMBER_SPECIAL_VALUES, RIGHT_DATES, RIGHT_NUMBERS, Scope,
    TEXT_MAX_COLUMN, TEXT_NULLS, TIME_PATTERN, TIME_TZ_PATTERN, TIME_ZONE, TIMESTAMP_PATTERN,
    TIMESTAMP_TZ_PATTERN, Values,
};

/// The formats of one result. The defaults are those of `NumberFormatSample` and of
/// `DBConstants.DEFAULT_*_FORMAT`.
#[derive(Debug, Clone)]
pub struct Formats {
    /// Every other row of the grid has its own background.
    pub odd_rows: bool,
    pub right_numbers: bool,
    pub right_dates: bool,
    /// Whether the text view writes NULL out or leaves its place empty.
    pub text_nulls: bool,
    /// The longest column of the text view, in characters.
    pub text_max: usize,
    /// `None` for the text which the database itself would take.
    number: Option<NumberStyle>,
    date: Option<Pattern>,
    time: Option<Pattern>,
    time_tz: Option<Pattern>,
    timestamp: Option<Pattern>,
    /// A timestamp without a zone which is shown in the zone of the settings.
    zoned_timestamp: Option<Pattern>,
    timestamp_tz: Option<Pattern>,
    /// The zone of the settings.
    zone: Option<TimeZone>,
    /// The zone of the computer, in which a moment is shown without one in the settings.
    local: TimeZone,
}

impl Default for Formats {
    fn default() -> Self {
        Self::new(&Values::default(), &Scope::Global)
    }
}

impl Formats {
    pub fn new(values: &Values, scope: &Scope) -> Self {
        let get = |key| values.effective(scope, key);
        let text = |key| get(key).as_str().unwrap_or_default().to_owned();
        let number = |key| get(key).as_u64().unwrap_or_default() as usize;
        let first = |key, default| text(key).chars().next().unwrap_or(default);
        // A pattern which cannot be read gives way to the default one
        let pattern = |key, default: &str, parse: fn(&str) -> Result<Pattern, bobr_core::Error>| {
            let own = text(key);
            let own = Some(own).filter(|own| !own.is_empty());
            own.and_then(|own| parse(&own).ok())
                .or_else(|| parse(default).ok())
        };
        let timestamp = "yyyy-MM-dd HH:mm:ss.SSS";
        let style = NumberStyle {
            decimal_separator: first(NUMBER_DECIMAL_SEPARATOR, '.'),
            grouping_separator: first(NUMBER_GROUPING_SEPARATOR, ','),
            grouping: match get(NUMBER_GROUPING) == true {
                true => number(NUMBER_GROUPING_SIZE),
                false => 0,
            },
            max_fraction_digits: number(NUMBER_MAX_FRACTION),
            min_fraction_digits: number(NUMBER_MIN_FRACTION),
            rounding: match text(NUMBER_ROUNDING).as_str() {
                "up" => Rounding::Up,
                "down" => Rounding::Down,
                "ceiling" => Rounding::Ceiling,
                "floor" => Rounding::Floor,
                "half_up" => Rounding::HalfUp,
                "half_down" => Rounding::HalfDown,
                _ => Rounding::HalfEven,
            },
            native_special_values: get(NUMBER_SPECIAL_VALUES) == true,
            ..NumberStyle::default()
        };
        let zone = Some(text(TIME_ZONE)).filter(|name| !name.is_empty());
        Self {
            odd_rows: get(GRID_ODD_ROWS) == true,
            right_numbers: get(RIGHT_NUMBERS) == true,
            right_dates: get(RIGHT_DATES) == true,
            text_nulls: get(TEXT_NULLS) == true,
            text_max: number(TEXT_MAX_COLUMN),
            number: (get(NUMBER_NATIVE) != true)
                .then(|| style.for_column(NumericColumn::default())),
            date: pattern(DATE_PATTERN, "yyyy-MM-dd", Pattern::new),
            time: pattern(TIME_PATTERN, "HH:mm:ss", Pattern::new),
            time_tz: pattern(TIME_TZ_PATTERN, "HH:mm:ss Z", Pattern::new),
            timestamp: pattern(TIMESTAMP_PATTERN, timestamp, Pattern::for_sql_timestamp),
            zoned_timestamp: pattern(TIMESTAMP_PATTERN, timestamp, Pattern::new),
            timestamp_tz: pattern(
                TIMESTAMP_TZ_PATTERN,
                "yyyy-MM-dd HH:mm:ss.SSS Z",
                Pattern::new,
            ),
            zone: zone.and_then(|name| TimeZone::named(&name).ok()),
            local: TimeZone::system(),
        }
    }

    /// The text of a cell; `None` for NULL. A value which its format cannot show keeps the
    /// text it has without settings.
    pub fn text(&self, value: &Value) -> Option<String> {
        let zone = self.zone.as_ref();
        let with = |pattern: &Option<Pattern>, zone| pattern.as_ref()?.format(value, zone).ok();
        let shown = match value {
            Value::Int(_) | Value::Decimal(_) | Value::Float(_) | Value::Double(_) => {
                match &self.number {
                    Some(style) => style.format(value),
                    None => value.number_text(false),
                }
            }
            Value::Date(_) => with(&self.date, None),
            Value::Time(_) => with(&self.time, zone),
            Value::TimeTz(..) => with(&self.time_tz, None),
            Value::Timestamp(_) => match zone {
                Some(zone) => with(&self.zoned_timestamp, Some(zone)),
                None => with(&self.timestamp, None),
            },
            Value::TimestampTz { .. } => with(&self.timestamp_tz, zone.or(Some(&self.local))),
            _ => None,
        };
        shown.or_else(|| value.text())
    }
}

#[cfg(test)]
mod tests {
    use bobr_data::{Date, DateTime, Time, UtcOffset};
    use serde_json::json;

    use super::*;

    fn formats(settings: serde_json::Value) -> Formats {
        Formats::new(&Values::from_value(settings), &Scope::Global)
    }

    #[test]
    fn the_defaults_and_the_settings_reach_the_text() {
        let local = DateTime {
            date: Date::new(2024, 3, 5).unwrap(),
            time: Time::new(7, 8, 9, 120_000_000).unwrap(),
        };
        let moment = Value::TimestampTz {
            local,
            offset: UtcOffset::new(0).unwrap(),
            zone: None,
        };
        let default = formats(json!({}));
        let text = |formats: &Formats, value: &Value| formats.text(value).unwrap();
        assert_eq!(text(&default, &Value::Int(1_234_567)), "1,234,567");
        assert_eq!(text(&default, &Value::Double(0.1)), "0.1");
        assert_eq!(
            text(&default, &Value::Timestamp(local)),
            "2024-03-05 07:08:09.120"
        );
        assert_eq!(text(&default, &Value::Time(local.time)), "07:08:09");
        assert_eq!(default.text(&Value::Null), None);

        let own = formats(json!({
            NUMBER_GROUPING: false,
            NUMBER_DECIMAL_SEPARATOR: ",",
            NUMBER_MIN_FRACTION: 2,
            TIMESTAMP_PATTERN: "dd.MM.yyyy HH:mm",
            TIMESTAMP_TZ_PATTERN: "HH:mm Z",
            TIME_ZONE: "Asia/Almaty",
            // no such field: the default stays
            DATE_PATTERN: "qqq",
        }));
        assert_eq!(text(&own, &Value::Int(1234)), "1234,00");
        assert_eq!(text(&own, &moment), "12:08 +0500");
        assert_eq!(text(&own, &Value::Date(local.date)), "2024-03-05");

        let native = formats(json!({ NUMBER_NATIVE: true }));
        assert_eq!(text(&native, &Value::Int(1_234_567)), "1234567");
    }
}
