//! Time and memory of a comparison: `cargo run --release -p bobr-catalog --example compare_bench`.

use std::time::Instant;

use bobr_catalog::compare::{plan, postgres};

/// Tables of ten columns with a primary key, a foreign key to the previous one and an index.
fn rows(tables: usize, data_type: &str) -> Vec<Vec<String>> {
    let row = |fields: [&str; 8]| fields.map(str::to_owned).to_vec();
    let mut rows = vec![row(["namespace", "app", "", "", "", "", "", ""])];
    for i in 0..tables {
        let t = format!("t{i}");
        rows.push(row(["table", "app", &t, "", "", "", "", ""]));
        for c in 0..10 {
            let name = format!("c{c}");
            let kind = if c == 9 { data_type } else { "integer" };
            rows.push(row(["column", "app", &t, &name, kind, "f", "", ""]));
        }
        let key = format!("{t}_pkey");
        let primary = "PRIMARY KEY (c0)";
        rows.push(row(["constraint", "app", &t, &key, "p", primary, "", ""]));
        let previous = format!("t{}", i.saturating_sub(1));
        let definition = format!("FOREIGN KEY (c1) REFERENCES app.{previous}(c0)");
        let foreign = format!("{t}_fk");
        let fields = [
            "constraint",
            "app",
            &t,
            &foreign,
            "f",
            &definition,
            "app",
            &previous,
        ];
        rows.push(row(fields));
        let index = format!("{t}_c2");
        let definition = format!("CREATE INDEX {index} ON app.{t} USING btree (c2)");
        let fields = ["index", "app", &t, &index, &definition, "", "", ""];
        rows.push(row(fields));
    }
    rows
}

fn main() {
    for tables in [100, 1_000, 10_000] {
        let (old, new) = (rows(tables, "integer"), rows(tables, "bigint"));
        let mut times: Vec<u128> = (0..15)
            .map(|_| {
                let started = Instant::now();
                let current = postgres::schema(&old).unwrap();
                let wanted = postgres::schema(&new).unwrap();
                let script = plan(&current, &wanted).script(true).unwrap();
                assert!(!script.is_empty());
                started.elapsed().as_micros()
            })
            .collect();
        times.sort_unstable();
        println!("BENCH {tables} median_us={}", times[times.len() / 2]);
    }
    // Linux only: the peak resident memory of the whole benchmark process, rows included.
    if let Ok(status) = std::fs::read_to_string("/proc/self/status") {
        for line in status.lines().filter(|line| line.starts_with("VmHWM")) {
            println!("{line}");
        }
    }
}
