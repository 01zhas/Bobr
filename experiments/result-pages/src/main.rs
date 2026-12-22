//! One variant per process: `pages`, `limited`, `values`, `arrow` or `view COLUMNS`. See README.md.

use std::hint::black_box;
use std::time::Instant;

use arrow_array::builder::{
    BooleanBuilder, Decimal128Builder, Float64Builder, Int64Builder, StringBuilder,
    TimestampMicrosecondBuilder,
};
use arrow_array::{Array, ArrayRef};
use bobr_data::{
    Date, DateTime, Filter, NumberKind, Refused, SortKey, SortRule, Table, Time, Value,
};

const ROWS: i64 = 1_000_000;
const PAGE: i64 = 200;
const LIMIT: usize = 16 << 20;

fn row(i: i64) -> Vec<Value> {
    vec![
        Value::Int(i),
        Value::Text(format!("customer number {i}")),
        Value::Double(i as f64 / 7.0),
        Value::Bool(i % 3 == 0),
        Value::parse_number(&format!("{}.{:02}", i, i % 100), NumberKind::Decimal).unwrap(),
        Value::Timestamp(DateTime {
            date: Date::new(2026, 1 + (i % 12) as u8, 1 + (i % 28) as u8).unwrap(),
            time: Time::new((i % 24) as u8, (i % 60) as u8, (i % 60) as u8, 0).unwrap(),
        }),
    ]
}

fn page(first: i64) -> Vec<Vec<Value>> {
    (first..first + PAGE).map(row).collect()
}

/// `VmRSS` and `VmHWM` of this process in MiB.
fn memory() -> (u64, u64) {
    let status = std::fs::read_to_string("/proc/self/status").expect("Linux only");
    let read = |key: &str| {
        let line = status.lines().find(|line| line.starts_with(key)).unwrap();
        line.split_whitespace().nth(1).unwrap().parse::<u64>().unwrap() / 1024
    };
    (read("VmRSS:"), read("VmHWM:"))
}

fn report(variant: &str, build: Instant, read: impl FnOnce()) {
    let built = build.elapsed().as_millis();
    let (rss, _) = memory();
    let start = Instant::now();
    read();
    let read = start.elapsed().as_millis();
    let (_, peak) = memory();
    println!("{variant:8} build {built:5} ms  read {read:5} ms  RSS {rss:4} MiB  peak {peak:4} MiB");
}

fn main() {
    let variant = std::env::args().nth(1).unwrap_or_default();
    let start = Instant::now();
    match variant.as_str() {
        "pages" => {
            let mut table = Table::new(6, usize::MAX);
            for first in (0..ROWS).step_by(PAGE as usize) {
                table.append(page(first)).unwrap();
            }
            println!("pages    {} pages, {} MiB of them", table.loaded_pages(), table.used() >> 20);
            report(&variant, start, || {
                for id in table.order() {
                    black_box(table.row(*id));
                }
            });
        }
        // A consumer which is slower than the database: it takes a page only when nothing else fits
        "limited" => {
            let mut table = Table::new(6, LIMIT);
            let (mut oldest, mut most, mut refused) = (0, 0, 0);
            for first in (0..ROWS).step_by(PAGE as usize) {
                let mut rows = page(first);
                loop {
                    match table.append(rows) {
                        Ok(_) => break,
                        Err(Refused::Full(back)) => rows = back,
                        Err(Refused::Invalid(error)) => panic!("{error}"),
                    }
                    refused += 1;
                    for id in table.page_rows(oldest) {
                        black_box(table.row(id));
                    }
                    table.unload(oldest);
                    oldest += 1;
                }
                most = most.max(table.loaded_pages());
            }
            println!("limited  limit {} MiB, at most {most} pages held, {refused} refusals", LIMIT >> 20);
            report(&variant, start, || {});
        }
        "values" => {
            let rows: Vec<_> = (0..ROWS).map(row).collect();
            report(&variant, start, || {
                for row in &rows {
                    black_box(row.clone());
                }
            });
        }
        "arrow" => {
            let pages: Vec<Vec<ArrayRef>> = (0..ROWS).step_by(PAGE as usize).map(arrow).collect();
            report(&variant, start, || {
                for column in pages.iter().flatten() {
                    black_box(column.to_data());
                }
            });
        }
        "view" => view(std::env::args().nth(2).and_then(|n| n.parse().ok()).unwrap_or(5)),
        _ => panic!("pages, limited, values, arrow or view"),
    }
}

/// Sort and quick filter of 100 000 rows, the sizes of BOBR-53: median of 7 runs.
fn view(columns: usize) {
    const LOADED: i64 = 100_000;
    let mut table = Table::new(columns, usize::MAX);
    for first in (0..LOADED).step_by(PAGE as usize) {
        let rows = (first..first + PAGE)
            .map(|i| {
                // Names with repeats and mixed case, then numbers, then text
                let mut cells = row(i);
                cells[1] = Value::Text(format!(
                    "{} {}",
                    ["Customer", "customer", "Клиент"][(i % 3) as usize],
                    (i * 7919) % 50_000
                ));
                cells.truncate(columns);
                cells.extend((cells.len()..columns).map(|c| Value::Text(format!("value {i}.{c}"))));
                cells
            })
            .collect();
        table.append(rows).unwrap();
    }
    let loaded = memory().0;
    let median = |run: &mut dyn FnMut()| {
        let mut times: Vec<_> = (0..7)
            .map(|_| {
                let start = Instant::now();
                run();
                start.elapsed().as_secs_f64() * 1000.0
            })
            .collect();
        times.sort_by(f64::total_cmp);
        times[3]
    };
    for (name, column) in [("strings", 1), ("decimals", 4)] {
        let key = SortKey {
            column,
            descending: false,
        };
        let time = median(&mut || {
            table.sort(&[key], SortRule::Default, || false).unwrap();
        });
        println!("sort {name:9} {time:7.1} ms");
    }
    for (name, needle) in [("no rows", "absent"), ("all rows", "u")] {
        let time = median(&mut || {
            let filter = Filter::new(needle, false, false, false).unwrap();
            table.set_filter(Some(filter), || false).unwrap();
        });
        println!("filter {name:8} {time:6.1} ms, {} shown", table.order().len());
    }
    println!("view     {columns} columns  table {loaded} MiB  peak {} MiB", memory().1);
}

/// The same page as six Arrow columns. The decimal becomes a `Decimal128`, which holds 38 digits
/// and one scale per column, less than `Value` keeps.
fn arrow(first: i64) -> Vec<ArrayRef> {
    let mut ids = Int64Builder::with_capacity(PAGE as usize);
    let mut names = StringBuilder::new();
    let mut ratios = Float64Builder::with_capacity(PAGE as usize);
    let mut flags = BooleanBuilder::with_capacity(PAGE as usize);
    let mut amounts = Decimal128Builder::with_capacity(PAGE as usize);
    let mut times = TimestampMicrosecondBuilder::with_capacity(PAGE as usize);
    for i in first..first + PAGE {
        ids.append_value(i);
        names.append_value(format!("customer number {i}"));
        ratios.append_value(i as f64 / 7.0);
        flags.append_value(i % 3 == 0);
        amounts.append_value(i128::from(i * 100 + i % 100));
        times.append_value(i * 1_000_000);
    }
    vec![
        std::sync::Arc::new(ids.finish()),
        std::sync::Arc::new(names.finish()),
        std::sync::Arc::new(ratios.finish()),
        std::sync::Arc::new(flags.finish()),
        std::sync::Arc::new(amounts.finish()),
        std::sync::Arc::new(times.finish()),
    ]
}
