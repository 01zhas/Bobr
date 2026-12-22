//! Prints the script that turns one schema into another, from two snapshot files made with
//! `src/postgresql_snapshot.sql`. Usage: `schema_diff <source> <target>`.

use bobr_catalog::compare::{Snapshot, diff};
use bobr_catalog::ddl::script;

fn main() {
    let mut args = std::env::args().skip(1).map(|path| {
        let rows = std::fs::read_to_string(&path).expect("a snapshot file");
        Snapshot::parse(&rows).expect("a snapshot")
    });
    let (source, target) = (args.next().expect("source"), args.next().expect("target"));
    let diff = diff(&source, &target);
    for line in &diff.not_compared {
        println!("-- not compared: {line}");
    }
    for (from, to) in &diff.possible_renames {
        println!("-- possible rename: {} -> {}", from.name, to.name);
    }
    if diff.is_empty() {
        println!("-- no differences");
        return;
    }
    let script = script(&source, &target, &diff);
    for line in &script.manual {
        println!("-- by hand: {line}");
    }
    print!("{}", script.to_sql());
}
