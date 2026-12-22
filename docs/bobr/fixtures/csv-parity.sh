#!/bin/bash
# Runs the scenario from docs/bobr/qa/csv-parity.md on a built Linux product.
# Usage: csv-parity.sh <product dir> <directory of libbobr_ffi.so> <new work dir> [driver cache dir]
set -euo pipefail

fixtures=$(cd "$(dirname "$0")" && pwd)
check=$fixtures/../../../tools/bobr/check_csv_parity.py
product=$(cd "$1" && pwd)
native=$(cd "$2" && pwd)
root=$3
java=${JAVA_HOME:?JDK 25 is required}/bin/java
"$java" --version 2> /dev/null | grep -Eq '^(openjdk|java) 25' || { echo "JAVA_HOME is not JDK 25" >&2; exit 1; }
test -f "$native/libbobr_ffi.so"

mkdir "$root" # fails if it exists: never touch somebody else's data
root=$(cd "$root" && pwd)
cache=${4:-$root/drivers}
mkdir "$root/data" "$root/shim"
python3 "$check" generate "$root/data"
cc -shared -fPIC -O2 -o "$root/shim/libbobr_ffi.so" "$fixtures/csv-parity-shim.c" -ldl

# open_product <name> <csv mode> <library directory>
open_product() {
    work=$root/$1
    out=$work/out
    run=$1
    mkdir "$work" "$out"
    cp "$root/data/parity.db" "$work/smoke.db"
    export JAVA_TOOL_OPTIONS="${JAVA_TOOL_OPTIONS:-} -Dbobr.csv.mode=$2 -Dbobr.native.dir=$3"
    export BOBR_REAL_LIB=$native/libbobr_ffi.so BOBR_CALL_LOG=$work/calls.log
    . "$fixtures/bobr-gui.sh"
    start "driver=sqlite|database=$work/smoke.db|name=smoke|save=true|connect=true" "Connected to a datasource"
    save_drivers
}

product_pid() {
    pgrep -f -- "-data $ws" | while read -r pid; do
        echo "$(awk '/VmHWM/ { print $2 }' "/proc/$pid/status") $pid"
    done | sort -n | tail -1 | cut -d ' ' -f 2
}

# Waits until the file does not grow any more
wait_for_size() {
    local size=-1 new
    while new=$(stat -c %s "$1") && [ "$new" != "$size" ]; do
        size=$new
        sleep 1.5
    done
}

export_cases() {
    local case table columns header delimiter conflict
    while IFS=$'\t' read -r -u 4 case table columns header delimiter conflict; do
        consumer="\"dataFileConflictBehavior\": \"$conflict\""
        processor="\"rowDelimiter\": \"${delimiter//\\/\\\\}\", \"header\": \"$header\""
        [ "$conflict" != APPEND ] || cp "$root/data/appended_to.csv" "$out/$case.csv"
        export_csv "$case" "$case.csv" "SELECT $columns FROM $table ORDER BY id"
        wait_for_size "$out/$case.csv"
    done 4< "$root/data/cases.tsv"
}

# Exports a table and waits for the error window. The product keeps the unfinished file only because of the setting
export_with_error() {
    local error='^(Data transfer error|Failed to finish transfer)'
    consumer='"deleteFileInCaseOfFail": "false"'
    processor='"rowDelimiter": "\\n", "header": "top"'
    export_csv "$1" "$1.csv" "SELECT c0 FROM $1 ORDER BY id"
    wait_for window "$error"
    import -window root "$work/$1-error.png"
    keys "$error" Return
    sleep 1
    keys '^Data Transfer' Escape
    sleep 1
}

# The file must be the start of the expected file, without repeated or changed bytes
check_start() {
    local size
    size=$(stat -c %s "$1")
    cmp -n "$size" "$1" "$2"
    echo "$run: $(basename "$1") stopped with an error after $size of $(stat -c %s "$2") bytes, all of them are right"
}

# Rust fails on the second block. Nothing may be written after the first one, and the error must be visible
strict_failure() (
    export BOBR_FAIL_EVERY=3
    open_product strict rust "$root/shim"
    export_with_error chars_plus1
    check_start "$out/chars_plus1.csv" "$root/data/expected/chars_plus1.csv"
    grep -q '^call 3 .* result -3$' "$work/calls.log"
    stop
)

full_disk() {
    local usual=$out
    out=$root/disk-$run
    export_with_error big
    check_start "$out/big.csv" "$root/data/expected/big.csv"
    out=$usual
}

is_open() {
    [ -n "$(find "/proc/$1/fd" -lname "*/$2" 2> /dev/null)" ]
}

# Presses the stop button of the wizard and measures the time until the product closes the file
cancel() {
    local pid begin id
    pid=$(product_pid)
    sqlite3 "$work/smoke.db" "CREATE TABLE huge AS WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n
        WHERE i < 3000000) SELECT i AS id, 'say \"hi\" ' || i AS c0, 'text, ' || i AS c1 FROM n"
    consumer='"deleteFileInCaseOfFail": "false"'
    processor='"rowDelimiter": "\\n", "header": "both"'
    export_csv huge huge.csv "SELECT * FROM huge"
    is_open "$pid" huge.csv || fail "The export is over before it is canceled"
    id=$(window '^Data Transfer' | tail -1)
    xdotool mousemove --window "$id" 969 391
    begin=$(date +%s%3N)
    xdotool click 1
    while is_open "$pid" huge.csv; do
        [ $(($(date +%s%3N) - begin)) -lt 20000 ] || fail "The export was not canceled"
        sleep 0.01
    done
    echo "$run: canceled in $(($(date +%s%3N) - begin)) ms after $(stat -c %s "$out/huge.csv") bytes"
    import -window root "$work/canceled.png"
    sleep 1
    # Whole rows and no footer
    python3 "$check" rows "$out/huge.csv"
}

# export_all <name> <csv mode> <library directory>
export_all() (
    open_product "$@"
    export_cases
    local pid
    pid=$(product_pid)
    grep -o '[^ ]*libbobr_ffi.so' "/proc/$pid/maps" | sort -u > "$work/loaded.txt" || true
    echo "$run: peak memory after the cases $(awk '/VmHWM/ { print $2 }' "/proc/$pid/status") KiB"
    if [ "$run" != auto ]; then
        full_disk
        cancel
    fi
    stop
)

for run in java rust; do
    mkdir "$root/disk-$run"
    mount -t tmpfs -o size=1m tmpfs "$root/disk-$run" # needs root
done
trap 'umount -l "$root/disk-java" "$root/disk-rust"' EXIT

strict_failure # the first one also downloads the driver
BOBR_FAIL_EVERY=0
export BOBR_FAIL_EVERY
export_all java java "$root/shim" > "$root/java.txt" 2>&1 &
jobs=$!
export_all rust rust "$native" > "$root/rust.txt" 2>&1 &
jobs="$jobs $!"
# Every third block fails and is written by Java
BOBR_FAIL_EVERY=3 export_all auto auto "$root/shim" > "$root/auto.txt" 2>&1 &
jobs="$jobs $!"
failed=
for job in $jobs; do wait "$job" || failed=1; done
cat "$root/java.txt" "$root/rust.txt" "$root/auto.txt"
[ -z "$failed" ] || { echo "FAILED, see $root"; exit 1; }

# The library is used in the right runs only
test ! -s "$root/java/loaded.txt"
test ! -e "$root/java/calls.log"
grep -qx "$native/libbobr_ffi.so" "$root/rust/loaded.txt"
grep -q 'result -3$' "$root/auto/calls.log"
grep -q 'result [1-9]' "$root/auto/calls.log"

for expected in "$root"/data/expected/*.csv; do
    case=$(basename "$expected")
    for run in java rust auto; do
        python3 "$check" compare "$expected" "$root/$run/out/$case"
    done
    python3 "$check" compare "$root/java/out/$case" "$root/rust/out/$case"
    echo "$case: $(stat -c %s "$expected") bytes, java, rust and auto are equal"
done

# The comparison itself must notice one changed byte
cp "$root/rust/out/wide.csv" "$root/changed.csv"
printf '#' | dd of="$root/changed.csv" bs=1 seek=100000 conv=notrunc status=none
if python3 "$check" compare "$root/java/out/wide.csv" "$root/changed.csv" 2> "$root/changed.txt"; then
    echo "A changed byte is not found, see $root"
    exit 1
fi
cat "$root/changed.txt"
echo "PASSED, see $root"
