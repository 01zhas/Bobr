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
home=$work/home
ws=$work/workspace
data=$home/.local/share/DBeaverData
prefs=$ws/.metadata/.plugins/org.eclipse.core.runtime/.settings
mkdir -p "$data/settings" "$prefs" "$ws/.metadata/.config" "$work/first" "$work/second" "$work/expected"

# All product files go to the work dir. user.home is set because Java does not read HOME
export HOME=$home XDG_DATA_HOME=$home/.local/share
export JAVA_TOOL_OPTIONS="${JAVA_TOOL_OPTIONS:-} -Duser.home=$home"

echo '{"features":{"commercial-drivers":{"enabled":false},"ai":{"enabled":false},"dashboards":{"enabled":false},"datadam":{"enabled":false}}}' \
    > "$data/settings/product-config.json"
printf 'eclipse.preferences.version=1\nresultset.binary.representation=hex\nfile.open.action.sql=INTERNAL_EDITOR\norg.jkiss.dbeaver.core.confirm.exit=always\nui.auto.update.check=false\nui.show.tip.of.the.day.on.startup=false\n' \
    > "$prefs/org.jkiss.dbeaver.core.prefs"
printf 'eclipse.preferences.version=1\nfeature.tracking.enabled=false\nfeature.tracking.skipConfirmation=true\n' \
    > "$prefs/org.jkiss.dbeaver.ui.statistics.prefs"
if [ -n "$cache" ] && [ -d "$cache" ]; then
    cp -r "$cache/drivers" "$data/"
    cp "$cache/drivers.xml" "$ws/.metadata/.config/"
fi
sqlite3 "$work/smoke.db" < "$fixtures/smoke-sqlite.sql"

app=
xvfb=
cleanup() {
    status=$?
    [ $status = 0 ] || import -window root "$work/failure.png" 2>/dev/null || true
    [ -z "$app" ] || pkill -f -- "-data $ws" || true
    [ -z "$xvfb" ] || kill "$xvfb" 2>/dev/null || true
    [ $status = 0 ] || echo "FAILED, see $work"
}
trap cleanup EXIT

exec 3> "$work/display"
Xvfb -displayfd 3 -screen 0 1600x1000x24 > /dev/null 2>&1 &
xvfb=$!
until [ -s "$work/display" ]; do sleep 0.2; done
export DISPLAY=:$(cat "$work/display")
openbox > /dev/null 2>&1 &

bobr() {
    "$product/dbeaver" -vm "$java" -nl en -nosplash -data "$ws" "$@" >> "$work/bobr.log" 2>&1
}

fail() {
    echo "$1" >&2
    exit 1
}

# Waits until the command succeeds
wait_for() {
    for _ in $(seq 120); do
        "$@" > /dev/null 2>&1 && return
        sleep 0.5
    done
    fail "Timeout: $*"
}

window() {
    xdotool search --name "$1"
}

keys() {
    local id
    id=$(window "$1" | tail -1)
    shift
    xdotool windowactivate --sync "$id"
    for key in "$@"; do
        sleep 0.7
        xdotool key "$key"
    done
}

is_stopped() {
    ! kill -0 "$app"
}

start() {
    bobr -con "$1" &
    app=$!
    if [ ! -f "$ws/.metadata/.config/drivers.xml" ]; then
        wait_for window '^Driver settings'
        # The new window can miss the first key press
        for _ in $(seq 10); do
            window '^Driver settings' > /dev/null || break
            keys '^Driver settings' Return || true
            sleep 2
        done
    fi
    wait_for grep -q "$2" "$work/bobr.log"
}

stop() {
    # The usual exit. "-stop" ends the JVM with code -1, and the launcher shows an error window
    keys '^DBeaver [0-9]' alt+F4
    wait_for is_stopped
    wait "$app" || fail "Bobr exited with an error"
    app=
}

# Names differ between the runs, because the editor asks a question when an open file changes
script() {
    echo "$out/$run-$1.sql"
}

# Opens the script and runs it as a whole
run_script() {
    bobr -f "$(script "$1")"
    wait_for window "<smoke> $run-$1.sql"
    sleep 2
    keys "<smoke> $run-$1.sql" alt+x
}

# export_csv <script> <file> <query> [statements to run before]
export_csv() {
    cat > "$(script "$1")" <<SQL
${4:-}
@export {"type": "csv", "consumer": {"outputFolder": "$out", "outputFilePattern": "$1", "outputEncoding": "UTF-8", "lobEncoding": "NATIVE"}, "processor": {"delimiter": ",", "rowDelimiter": "\\\\n", "header": "top", "escapeFormulas": "true"}}
$3;
SQL
    run_script "$1"
    wait_for window '^Data Transfer'
    # Three pages, then from Back to Proceed
    keys '^Data Transfer' Return Return Return Tab Return
    wait_for test -s "$out/$2"
    sleep 1 # the file is flushed on close
}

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
if [ -n "$cache" ] && [ ! -d "$cache" ]; then
    mkdir -p "$cache"
    cp -r "$data/drivers" "$cache/"
    cp "$ws/.metadata/.config/drivers.xml" "$cache/"
fi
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
