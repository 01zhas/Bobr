//! Time and peak memory of formatting scripts, for the comparison with the Java benchmark in
//! `SQLFormatterCorpusRecorder`: `cargo run --release --example format_bench -- 1000`.

use std::time::Instant;

use bobr_sql::Dialect;
use bobr_sql::format::{Options, format};

fn peak_kib() -> Option<u64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let line = status.lines().find(|l| l.starts_with("VmHWM:"))?;
    line.split_whitespace().nth(1)?.parse().ok()
}

fn main() {
    let statements: usize = std::env::args()
        .nth(1)
        .and_then(|n| n.parse().ok())
        .unwrap_or(1000);
    let script = "select a.id, b.name, count(*) from a join b on a.id = b.id where a.x = 'y' and b.y in (1, 2) group by a.id, b.name order by 1;\n"
        .repeat(statements);
    let options = Options::new(Dialect::PostgreSql);
    let mut times = Vec::new();
    for _ in 0..7 {
        let start = Instant::now();
        let result = format(Dialect::PostgreSql, &script, None, 0, &options).expect("formats");
        times.push(start.elapsed());
        std::hint::black_box(result);
    }
    times.sort();
    println!(
        "statements={statements} bytes={} median_ms={:.1} peak_kib={:?}",
        script.len(),
        times[times.len() / 2].as_secs_f64() * 1000.0,
        peak_kib()
    );
}
