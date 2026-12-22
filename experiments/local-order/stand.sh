#!/bin/bash
# Runs the stand on the classes of a built Linux product. Needs JAVA_HOME = JDK 25 and Cargo.
# Usage: stand.sh <plugins directory> <new output directory> check [tables]
#        stand.sh <plugins directory> <new output directory> bench [rounds]
set -euo pipefail
plugins=$(cd "$1" && pwd)
mkdir "$2"
out=$(cd "$2" && pwd)
cd "$(dirname "$0")"
unset JAVA_TOOL_OPTIONS _JAVA_OPTIONS
cargo build --release --locked
"$JAVA_HOME/bin/javac" -cp "$plugins/*" -d "$out/classes" bench/*.java ../../rust/crates/bobr-core/tests/fixtures/RecordLocalOrder.java
# The heap limits are the ones of dbeaver.ini
stand() {
    "$JAVA_HOME/bin/java" -Xms64m -Xmx1024m --enable-native-access=ALL-UNNAMED -Dstand.library=target/release/liblocal_order_stand.so \
        -cp "$out/classes:$plugins/*" org.jkiss.dbeaver.ui.controls.resultset.LocalOrderBench "$@" 2>> "$out/errors.log"
}
case $3 in
    check) stand check "${4:-2000}" ;;
    bench)
        # Each variant has its own JVM, so the memory peak belongs to it. Do not run anything else at the same time
        for round in $(seq "${4:-3}"); do
            for table in "1000 1" "10000 1" "100000 1" "100000 2"; do
                for variant in java rust keys numbers; do
                    stand $variant $table 10 >> "$out/results.tsv"
                done
            done
        done
        python3 report.py "$out/results.tsv"
        ;;
esac
