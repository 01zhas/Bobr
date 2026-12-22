#!/bin/bash
# Runs the stand on the classes of a built Linux product. Needs JAVA_HOME = JDK 25 and Cargo.
# Usage: stand.sh <plugins directory> <new output directory> check [tables]
#        stand.sh <plugins directory> <new output directory> bench [rounds] [variants]
set -euo pipefail
plugins=$(cd "$1" && pwd)
mkdir "$2"
out=$(cd "$2" && pwd)
cd "$(dirname "$0")"
unset JAVA_TOOL_OPTIONS _JAVA_OPTIONS
cargo build --release --locked
"$JAVA_HOME/bin/javac" -cp "$plugins/*" -d "$out/classes" bench/*.java
# The heap limits are the ones of dbeaver.ini
stand() {
    "$JAVA_HOME/bin/java" -Xms64m -Xmx1024m --enable-native-access=ALL-UNNAMED -Dstand.library=target/release/libquick_filter_stand.so \
        -cp "$out/classes:$plugins/*" org.jkiss.dbeaver.ui.controls.resultset.QuickFilterBench "$@" 2>> "$out/errors.log"
}
case $3 in
    check) stand check "${4:-2000}" ;;
    bench)
        # Each variant has its own JVM, so the memory peak belongs to it. Do not run anything else at the same time
        for round in $(seq "${4:-3}"); do
            for table in "1000 narrow" "1000 wide" "10000 narrow" "10000 wide" "100000 narrow" "100000 wide"; do
                for variant in ${5:-java contains rust prepare java-i contains-i rust-i}; do
                    stand $variant $table 10 >> "$out/results.tsv"
                done
            done
        done
        python3 report.py "$out/results.tsv"
        ;;
esac
