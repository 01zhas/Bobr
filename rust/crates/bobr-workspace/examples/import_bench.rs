//! Time and memory of an import of a synthetic workspace:
//! `cargo run --release -p bobr-workspace --example import_bench`.

use std::fs;
use std::time::Instant;

use bobr_workspace::Store;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let base = std::env::temp_dir().join(format!("bobr-import-bench-{}", std::process::id()));
    for scripts in [100, 1_000, 10_000] {
        let source = base.join(format!("source-{scripts}"));
        let project = source.join("General");
        fs::create_dir_all(project.join("Scripts"))?;
        fs::create_dir_all(project.join(".dbeaver"))?;
        fs::write(project.join(".project"), "<projectDescription/>")?;
        let script = "SELECT * FROM items WHERE id = 1;\n".repeat(30);
        let mut links = Vec::new();
        for i in 0..scripts {
            fs::write(project.join(format!("Scripts/s{i}.sql")), &script)?;
            links.push(format!(
                r#""Scripts/s{i}.sql":{{"default-datasource":"a"}}"#
            ));
        }
        let metadata = format!(r#"{{"resources":{{{}}}}}"#, links.join(","));
        fs::write(project.join(".dbeaver/project-metadata.json"), metadata)?;
        let store = Store::open(base.join(format!("store-{scripts}")))?;
        let started = Instant::now();
        store.import(&source)?;
        let first = started.elapsed();
        let started = Instant::now();
        store.import(&source)?;
        println!(
            "BENCH {scripts} import_ms={} again_ms={}",
            first.as_millis(),
            started.elapsed().as_millis()
        );
    }
    fs::remove_dir_all(base)?;
    // Linux only: the peak resident memory of the whole benchmark process.
    if let Ok(status) = std::fs::read_to_string("/proc/self/status") {
        for line in status.lines().filter(|line| line.starts_with("VmHWM")) {
            println!("{line}");
        }
    }
    Ok(())
}
