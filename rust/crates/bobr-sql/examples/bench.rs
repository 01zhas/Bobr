//! The Rust half of the splitter benchmark, see `SQLScriptCorpusRecorder.benchmark`.
//! Times include the conversion of the script to UTF-16. Run with `--release`.

use std::hint::black_box;
use std::time::Instant;

use bobr_sql::{Dialect, Options, Script, Splitter};

fn main() {
    let split = Splitter::new(Dialect::Basic, Options::default());
    let at = Splitter::new(
        Dialect::Basic,
        Options {
            script_mode: false,
            ..Options::default()
        },
    );
    for statements in [1, 100, 1000, 10000] {
        let text = "SELECT id, name FROM t WHERE x = 'a;b' AND y = :p; -- c\n".repeat(statements);
        for mode in ["split", "at-start", "at-middle", "at-end"] {
            let cursor = match mode {
                "at-start" => 0,
                "at-middle" => text.len() / 2,
                _ => text.len() - 6,
            };
            let mut times: Vec<u128> = (0..25)
                .map(|_| {
                    let start = Instant::now();
                    let script = Script::new(black_box(&text));
                    if mode == "split" {
                        black_box(split.statements(&script).collect::<Vec<_>>());
                    } else {
                        black_box(at.statement_at(&script, cursor));
                    }
                    start.elapsed().as_micros()
                })
                .skip(10)
                .collect();
            times.sort_unstable();
            println!(
                "BENCH rust {statements} {mode} median_us={}",
                times[times.len() / 2]
            );
        }
    }
    // Linux only: the peak resident memory of the whole benchmark process.
    if let Ok(status) = std::fs::read_to_string("/proc/self/status") {
        for line in status.lines().filter(|l| l.starts_with("VmHWM")) {
            println!("{line}");
        }
    }
}
