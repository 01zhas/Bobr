#!/bin/bash
# Runs the scenario from docs/bobr/smoke-sqlite.md on a built Linux product.
# Usage: smoke-sqlite.sh <product dir> <new work dir> [driver cache dir]
set -euo pipefail

fixtures=$(cd "$(dirname "$0")" && pwd)
product=$(cd "$1" && pwd)
work=$2
cache=${3:-}
java=${JAVA_HOME:?JDK 25 is required}/bin/java
"$java" --version 2> /dev/null | grep -Eq '^(openjdk|java) 25' || { echo "JAVA_HOME is not JDK 25" >&2; exit 1; }

mkdir "$work" # fails if it exists: never touch somebody else's data
work=$(cd "$work" && pwd)
mkdir "$work/first" "$work/second" "$work/expected"
. "$fixtures/bobr-gui.sh"
sqlite3 "$work/smoke.db" < "$fixtures/smoke-sqlite.sql"

copy_grid() {
    echo "SELECT id, bin FROM smoke ORDER BY id;" > "$(script grid)"
    run_script grid
    sleep 3
    keys "<smoke> $run-grid.sql" ctrl+shift+t ctrl+a ctrl+c
    sleep 1
    timeout 5 xclip -o -selection clipboard > "$out/grid.txt"
    import -window root "$out/grid.png"
}

read_data() {
    copy_grid
    export_csv text text.csv 'SELECT id, txt FROM smoke ORDER BY id'
    export_csv binary binary.csv 'SELECT id, bin FROM smoke ORDER BY id'
}

run=first
out=$work/$run
start "driver=sqlite|database=$work/smoke.db|name=smoke|save=true|connect=true" "Connected to a datasource"
save_drivers
read_data
export_csv changed changed.csv 'SELECT count(*) AS cnt FROM smoke_tmp' \
    'CREATE TEMP TABLE smoke_tmp (id INTEGER);
INSERT INTO smoke_tmp VALUES (1), (2);
BEGIN;
DELETE FROM smoke_tmp WHERE id = 1;'
export_csv restored restored.csv 'SELECT count(*) AS cnt FROM smoke_tmp' 'ROLLBACK;'
stop

run=second
out=$work/$run
mv "$work/bobr.log" "$work/first/"
start "name=smoke|create=false|connect=true" "Connected to a datasource"
read_data
stop

printf '1\t000AFF01\n2\t\n3\t\n4\t00\n5\tFF\n6\t0A\n7\t3D\n8\tF09F9880' > "$work/expected/grid.txt"
cat > "$work/expected/text.csv" <<'CSV'
"id","txt"
1,Привет
2,
3,""
4,"a,b"
5,"say ""hi"""
6,"line 1
line 2"
7,'=1+1
8,😀
CSV
# NULL and an empty value look the same in the current version, see BOBR-150
printf '"id","bin"\n1,0x000AFF01\n2,0x\n3,0x\n4,0x00\n5,0xFF\n6,0x0A\n7,0x3D\n8,0xF09F9880\n' > "$work/expected/binary.csv"
printf '"cnt"\n1\n' > "$work/expected/changed.csv"
printf '"cnt"\n2\n' > "$work/expected/restored.csv"

for run in first second; do
    for file in grid.txt text.csv binary.csv; do
        cmp "$work/expected/$file" "$work/$run/$file"
    done
done
for file in changed.csv restored.csv; do
    cmp "$work/expected/$file" "$work/first/$file"
done
echo "PASSED, see $work"
