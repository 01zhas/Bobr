#!/bin/sh
# Runs JMH on the classes of a patched product. Usage: bench.sh <plugins directory> <output directory> [rounds]
# Do not run anything else on the machine at the same time.
set -eu
plugins=$(cd "$1" && pwd)
out=$(mkdir -p "$2" && cd "$2" && pwd)
cd "$(dirname "$0")/.."
unset JAVA_TOOL_OPTIONS _JAVA_OPTIONS
lib=$out/lib
mkdir -p "$lib" "$out/classes"
central=https://repo1.maven.org/maven2
for jar in org/openjdk/jmh/jmh-core/1.37/jmh-core-1.37 org/openjdk/jmh/jmh-generator-annprocess/1.37/jmh-generator-annprocess-1.37 \
    net/sf/jopt-simple/jopt-simple/5.0.4/jopt-simple-5.0.4 org/apache/commons/commons-math3/3.6.1/commons-math3-3.6.1; do
    [ -f "$lib/${jar##*/}.jar" ] || curl -sSf -o "$lib/${jar##*/}.jar" "$central/$jar.jar"
done
cp="$out/classes:$lib/*:$plugins/*"
javac -proc:full -cp "$cp" -d "$out/classes" bench/HexBench.java
rounds=${3:-8}
# Every round runs all encoders one after another, each in a new JVM, so slow drift of the machine hits all of them
run() {
    name=$1; mode=$2; bm=$3; shift 3
    java -cp "$cp" org.openjdk.jmh.Main -f 1 -wi 4 -w 300ms -i 5 -r 300ms -bm "$bm" -prof gc -rf json -rff "$out/$round-$name.json" \
        -jvmArgs "-Xms1g -Xmx1g --enable-native-access=ALL-UNNAMED -Dbobr.hex.mode=$mode -Dbobr.native.dir=$PWD/crate/target/release" "$@" > "$out/$round-$name.log" 2>&1
}
encode='-p size=16,32,256,4096,65536,1048576'
export='-p size=65536,1048576'
round=1
while [ "$round" -le "$rounds" ]; do
    run encode-original java avgt 'HexBench.formatter$' $encode
    run encode-rust rust avgt 'HexBench.formatter$' $encode
    run encode-hexformat java avgt 'HexBench.hexFormat$' $encode
    run encode-table java avgt 'HexBench.table$' $encode
    run export-original java sample 'HexBench.export$' $export
    run export-rust rust sample 'HexBench.export$' $export
    run export-hexformat java sample 'HexBench.exportHexFormat$' $export
    run export-table java sample 'HexBench.exportTable$' $export
    round=$((round + 1))
done
