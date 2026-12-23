//! Statistics of selected or loaded values: the Calc panel of DBeaver (`model/data/aggregate`).
//!
//! Values are taken one by one, so parts of a result add up in one [`Profiler`]. The whole source
//! is not read here: [`source_query`] only writes the query which would count it on the server.

use std::cmp::{Ordering, Reverse};
use std::collections::{HashMap, HashSet};

use bobr_core::Error;
use num_bigint::BigInt;

use crate::view::{compare, double};
use crate::{Decimal, NumberKind, RowId, SortKey, Table, Value, invalid};

/// What to compute beside the numbers of rows and NULLs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Metric {
    Distinct,
    Min,
    Max,
    Sum,
    Average,
    Median,
    Mode,
}

/// A median or a mode, which have to hold values to be found.
#[derive(Debug, Clone, PartialEq)]
pub enum Held {
    Value(Value),
    /// The values to hold took more than the memory limit.
    TooLarge,
}

/// The number of different values which are not NULL.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Distinct {
    Exact(u64),
    /// Counting stopped at the memory limit: there are at least this many.
    AtLeast(u64),
    /// Large and unknown objects have no content here to compare.
    Unknown,
}

/// A result. A metric which was not asked for, or has no value to work on, is `None`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Profile {
    pub rows: u64,
    pub nulls: u64,
    pub distinct: Option<Distinct>,
    pub min: Option<Value>,
    pub max: Option<Value>,
    /// Exact for integers and decimals, a `Double` when anything else took part.
    pub sum: Option<Value>,
    pub average: Option<f64>,
    /// Of an even number of numbers the mean of the two in the middle, else the lower of them.
    pub median: Option<Held>,
    /// The most frequent value, the first of them in the order they came.
    pub mode: Option<Held>,
}

/// Bytes which the values held for one metric may take before it stops.
pub const DISTINCT_LIMIT: usize = 16 << 20;

/// A decimal with a longer scale is summed as a `Double`, not padded with that many zeroes.
const MAX_SCALE: i32 = 10_000;

/// By the encoding of a value: how often it came and when first, and the value.
type Seen = HashMap<Vec<u8>, (u64, u64, Value)>;

pub struct Profiler {
    metrics: Vec<Metric>,
    limit: usize,
    used: usize,
    seen: HashSet<Box<[u8]>>,
    /// Set when `seen` cannot tell the exact number any more.
    stopped: Option<Distinct>,
    numbers: u64,
    total: f64,
    /// The exact sum and whether all of it came from integers. `None` after an inexact number.
    exact: Option<(Decimal, bool)>,
    /// The values of the median and their bytes; `None` past the limit.
    ordered: Option<(Vec<Value>, usize)>,
    /// By encoding, how often a value came and when first, and the bytes; `None` past the
    /// limit.
    counted: Option<(Seen, usize)>,
    result: Profile,
}

impl Profiler {
    pub fn new(metrics: &[Metric], distinct_limit: usize) -> Self {
        let zero = Decimal {
            unscaled: BigInt::ZERO,
            scale: 0,
        };
        Self {
            metrics: metrics.to_vec(),
            limit: distinct_limit,
            used: 0,
            seen: HashSet::new(),
            stopped: None,
            numbers: 0,
            total: 0.0,
            exact: Some((zero, true)),
            ordered: Some((Vec::new(), 0)),
            counted: Some((HashMap::new(), 0)),
            result: Profile::default(),
        }
    }

    fn wants(&self, metric: Metric) -> bool {
        self.metrics.contains(&metric)
    }

    /// Takes one value. Fails only on nesting beyond 64 levels.
    pub fn add(&mut self, value: &Value) -> Result<(), Error> {
        self.result.rows += 1;
        if value.is_null() {
            self.result.nulls += 1;
            return Ok(());
        }
        if self.wants(Metric::Distinct) && self.stopped.is_none() {
            self.remember(value)?;
        }
        let (min, max) = (self.wants(Metric::Min), self.wants(Metric::Max));
        let sum = self.wants(Metric::Sum) || self.wants(Metric::Average);
        let (median, mode) = (self.wants(Metric::Median), self.wants(Metric::Mode));
        if !(min || max || sum || median || mode) {
            return Ok(());
        }
        // As the panel does by default, text which reads as a number is one
        let parsed = match value {
            Value::Text(text) if !text.is_empty() => {
                Value::parse_number(text, NumberKind::Double).ok()
            }
            _ => None,
        };
        let value = parsed.as_ref().unwrap_or(value);
        if sum && let Some(number) = double(value) {
            self.numbers += 1;
            self.total += number;
            self.add_exact(value);
        }
        if median && comparable(value) {
            self.hold(value)?;
        }
        if mode && has_content(value) {
            self.count(value)?;
        }
        if comparable(value) {
            if min
                && self
                    .result
                    .min
                    .as_ref()
                    .is_none_or(|m| order(value, m).is_lt())
            {
                self.result.min = Some(value.clone());
            }
            if max
                && self
                    .result
                    .max
                    .as_ref()
                    .is_none_or(|m| order(value, m).is_gt())
            {
                self.result.max = Some(value.clone());
            }
        }
        Ok(())
    }

    fn hold(&mut self, value: &Value) -> Result<(), Error> {
        let Some((values, used)) = &mut self.ordered else {
            return Ok(());
        };
        let mut bytes = Vec::new();
        value.encode(&mut bytes)?;
        *used += bytes.len() + size_of::<Value>();
        match *used > self.limit {
            true => self.ordered = None,
            false => values.push(value.clone()),
        }
        Ok(())
    }

    fn count(&mut self, value: &Value) -> Result<(), Error> {
        let Some((seen, used)) = &mut self.counted else {
            return Ok(());
        };
        let mut bytes = Vec::new();
        value.encode(&mut bytes)?;
        if let Some((times, ..)) = seen.get_mut(&bytes) {
            *times += 1;
            return Ok(());
        }
        *used += 2 * bytes.len() + 2 * size_of::<Value>();
        match *used > self.limit {
            true => self.counted = None,
            false => {
                let first = self.result.rows;
                seen.insert(bytes, (1, first, value.clone()));
            }
        }
        Ok(())
    }

    fn remember(&mut self, value: &Value) -> Result<(), Error> {
        if !has_content(value) {
            self.stopped = Some(Distinct::Unknown);
        } else {
            // Equal encodings are what `equals` of the Java values tells: 1.0 and 1.00 differ
            let mut bytes = Vec::new();
            value.encode(&mut bytes)?;
            if !self.seen.contains(bytes.as_slice()) {
                // The entry of the set takes memory too
                self.used += bytes.len() + 2 * size_of::<Box<[u8]>>();
                if self.used > self.limit {
                    self.stopped = Some(Distinct::AtLeast(self.seen.len() as u64 + 1));
                } else {
                    self.seen.insert(bytes.into_boxed_slice());
                    return Ok(());
                }
            } else {
                return Ok(());
            }
        }
        self.seen = HashSet::new();
        Ok(())
    }

    fn add_exact(&mut self, value: &Value) {
        let Some((sum, integers)) = &mut self.exact else {
            return;
        };
        let (unscaled, scale) = match value {
            Value::Int(v) => (BigInt::from(*v), 0),
            Value::Decimal(v) if v.scale.unsigned_abs() <= MAX_SCALE.unsigned_abs() => {
                *integers = false;
                (v.unscaled.clone(), v.scale)
            }
            _ => {
                self.exact = None;
                return;
            }
        };
        let common = sum.scale.max(scale);
        let shift =
            |number: &BigInt, from: i32| number * BigInt::from(10).pow(common.abs_diff(from));
        sum.unscaled = shift(&sum.unscaled, sum.scale) + shift(&unscaled, scale);
        sum.scale = common;
    }

    pub fn finish(mut self) -> Profile {
        if self.wants(Metric::Distinct) {
            self.result.distinct = Some(
                self.stopped
                    .unwrap_or(Distinct::Exact(self.seen.len() as u64)),
            );
        }
        if self.numbers > 0 {
            if self.wants(Metric::Average) {
                self.result.average = Some(self.total / self.numbers as f64);
            }
            if self.wants(Metric::Sum) {
                self.result.sum = Some(match self.exact.take() {
                    Some((sum, integers)) => i64::try_from(&sum.unscaled)
                        .ok()
                        .filter(|_| integers)
                        .map_or(Value::Decimal(sum), Value::Int),
                    None => Value::Double(self.total),
                });
            }
        }
        if self.wants(Metric::Median) {
            self.result.median = match self.ordered.take() {
                Some((values, _)) => median(values).map(Held::Value),
                None => Some(Held::TooLarge),
            };
        }
        if self.wants(Metric::Mode) {
            self.result.mode = match self.counted.take() {
                Some((seen, _)) => seen
                    .into_values()
                    .max_by_key(|(times, first, _)| (*times, Reverse(*first)))
                    .map(|(.., value)| Held::Value(value)),
                None => Some(Held::TooLarge),
            };
        }
        self.result
    }
}

/// `FunctionMedian`. Java compares values of different kinds as equal, which is no order to sort
/// by, so here each kind stands together.
fn median(mut values: Vec<Value>) -> Option<Value> {
    values.sort_by(|a, b| kind(a).cmp(&kind(b)).then_with(|| order(a, b)));
    let middle = values.len() / 2;
    if values.len() % 2 == 1 {
        return Some(values.swap_remove(middle));
    }
    let lower = values.len().checked_sub(1).map(|_| middle - 1)?;
    match (double(&values[lower]), double(&values[middle])) {
        (Some(a), Some(b)) => Some(Value::Double((a + b) / 2.0)),
        _ => Some(values.swap_remove(lower)),
    }
}

fn kind(value: &Value) -> u8 {
    match value {
        Value::Null => 0,
        Value::Int(_) | Value::Decimal(_) | Value::Float(_) | Value::Double(_) => 1,
        Value::Text(_) => 2,
        Value::Bool(_) => 3,
        Value::Bytes(_) => 4,
        Value::Uuid(_) => 5,
        Value::Date(_) => 6,
        Value::Time(_) => 7,
        Value::TimeTz(..) => 8,
        Value::Timestamp(_) => 9,
        Value::TimestampTz { .. } => 10,
        Value::Array(_) | Value::Struct { .. } | Value::Opaque(_) | Value::Lob(_) => 11,
    }
}

/// Whether a value has an order, as `Comparable` values of Java do.
fn comparable(value: &Value) -> bool {
    !matches!(
        value,
        Value::Array(_) | Value::Struct { .. } | Value::Opaque(_) | Value::Lob(_)
    )
}

fn has_content(value: &Value) -> bool {
    match value {
        Value::Lob(_) => false,
        Value::Opaque(opaque) => opaque.text.is_some(),
        Value::Array(items) => items.iter().all(has_content),
        Value::Struct { fields, .. } => fields.iter().all(|(_, value)| has_content(value)),
        _ => true,
    }
}

/// `AggregateUtils.compareValues`: numbers by value, one class in its own order, others are equal.
/// Unlike there, integers and decimals are not rounded to `double` first.
fn order(a: &Value, b: &Value) -> Ordering {
    match (a, b) {
        // String.compareTo goes by UTF-16 units and does not ignore case
        (Value::Text(a), Value::Text(b)) => a.encode_utf16().cmp(b.encode_utf16()),
        _ if std::mem::discriminant(a) == std::mem::discriminant(b)
            || (double(a).is_some() && double(b).is_some()) =>
        {
            compare(a, b)
        }
        _ => Ordering::Equal,
    }
}

impl Table {
    /// Profiles the selected cells together, as they are shown with their edits. All their rows
    /// must be loaded. `None` when `stop` tells that the result is not wanted.
    pub fn profile_selection(
        &self,
        cells: &[(RowId, usize)],
        metrics: &[Metric],
        stop: impl Fn() -> bool,
    ) -> Result<Option<Profile>, Error> {
        self.profile(cells.iter().copied(), metrics, stop)
    }

    /// Profiles one column of the shown rows: the loaded result, not the whole source.
    pub fn profile_column(
        &self,
        column: usize,
        metrics: &[Metric],
        stop: impl Fn() -> bool,
    ) -> Result<Option<Profile>, Error> {
        self.profile(self.order().iter().map(|row| (*row, column)), metrics, stop)
    }

    fn profile(
        &self,
        cells: impl Iterator<Item = (RowId, usize)>,
        metrics: &[Metric],
        stop: impl Fn() -> bool,
    ) -> Result<Option<Profile>, Error> {
        let mut profiler = Profiler::new(metrics, DISTINCT_LIMIT);
        for (row, column) in cells {
            if stop() {
                return Ok(None);
            }
            if column >= self.columns {
                return Err(invalid("No such column"));
            }
            let key = SortKey {
                column,
                descending: false,
            };
            profiler.add(&self.key_cells(row, &[key])?[0])?;
        }
        Ok((!stop()).then(|| profiler.finish()))
    }
}

/// The query which profiles a whole source, to show to the user before it runs.
///
/// `query` is a `SELECT` without a final semicolon, `column` a name already quoted for its database.
pub fn source_query(query: &str, column: &str, metrics: &[Metric]) -> String {
    let mut select = format!("COUNT(*), COUNT(*) - COUNT({column})");
    for metric in metrics {
        let function = match metric {
            Metric::Distinct => "COUNT(DISTINCT ",
            Metric::Min => "MIN(",
            Metric::Max => "MAX(",
            Metric::Sum => "SUM(",
            Metric::Average => "AVG(",
            Metric::Median => "PERCENTILE_DISC(0.5) WITHIN GROUP (ORDER BY ",
            Metric::Mode => "MODE() WITHIN GROUP (ORDER BY ",
        };
        select += &format!(", {function}{column})");
    }
    // The closing bracket on its own line, so that a final comment of the query does not hide it
    format!("SELECT {select}\nFROM (\n{query}\n) profiled")
}
