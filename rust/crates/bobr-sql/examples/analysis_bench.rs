//! Time and memory of keeping a document analyzed: `cargo run --release --example analysis_bench`.

use std::time::Instant;

use bobr_sql::analysis::Document;
use bobr_sql::{Dialect, Options};

fn main() {
    for statements in [1, 100, 1_000, 10_000] {
        let text = (0..statements)
            .map(|i| format!("select a, b from t{i} x where x.a = :p and b = 'v{i}'; -- c\n"))
            .collect::<String>();
        let mut document = Document::new(Dialect::Basic, Options::default());
        let started = Instant::now();
        document.update(&text);
        let open = started.elapsed();
        let mut times: Vec<u128> = (0..15)
            .map(|i| {
                let edited = format!("{text}select {i}");
                let started = Instant::now();
                document.update(&edited);
                let elapsed = started.elapsed().as_micros();
                assert_eq!(document.reanalyzed(), 1);
                elapsed
            })
            .collect();
        times.sort_unstable();
        println!(
            "BENCH {statements} open_us={} edit_median_us={}",
            open.as_micros(),
            times[times.len() / 2]
        );
    }
    // Linux only: the peak resident memory of the whole benchmark process.
    if let Ok(status) = std::fs::read_to_string("/proc/self/status") {
        for line in status.lines().filter(|line| line.starts_with("VmHWM")) {
            println!("{line}");
        }
    }
}
