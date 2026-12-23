#!/bin/bash
# Compares time and memory of the original DBeaver and of the native client on PostgreSQL.
# The method is described in docs/bobr/qa/app-benchmark.md
# Usage: app-benchmark-pg.sh <new work dir> <driver cache dir> <rounds> <DBeaver product dir> <bobr program> <worker classes>
# Needs a local PostgreSQL which trusts BENCH_PG_USER at BENCH_PG_PORT, psql and wmctrl.
set -euo pipefail

fixtures=$(cd "$(dirname "$0")" && pwd)
tool=$fixtures/app-benchmark.py
mkdir "$1" # fails if it exists: never touch somebody else's data
root=$(cd "$1" && pwd)
cache=$2
rounds=$3
original=$(cd "$4" && pwd)
program=$(realpath "$5")
classes=$(realpath "$6")
java=${JAVA_HOME:?JDK 25 is required}/bin/java
port=${BENCH_PG_PORT:-5432}
user=${BENCH_PG_USER:?a PostgreSQL user}

psql -h localhost -p "$port" -U "$user" -d postgres -q -v ON_ERROR_STOP=1 -f "$fixtures/app-benchmark-pg.sql" > /dev/null

# The frame buffer is a file, so the probe reads the screen without extra work for the machine
Xvfb() {
    exec "$(type -P Xvfb)" "$@" -fbdir "$work"
}

probe() {
    python3 "$tool" "$@"
}

# paint <step> <region x,yxwidth,height> <start time or 0> [command]
paint() {
    local step=$1 region=$2 began=$3
    shift 3
    probe paint "$result" "$step" "$app" "$work/Xvfb_screen0" "$region" "$began" "$@"
}

memory() {
    sleep 5 # the same pause everywhere, for background work after the step
    probe memory "$result" "$1" "$app"
}

click() {
    xdotool mousemove "$1" "$2" click "${3:-1}"
    xdotool mousemove 1400 40 # away, so that no tooltip or hover changes the picture
}

double_click() {
    xdotool mousemove "$1" "$2" click --repeat 2 --delay 80 1 mousemove 1400 40
}

maximize() {
    wmctrl -r "$1" -b add,maximized_vert,maximized_horz
    sleep 3
}

shot() {
    import -window root "$work/$1.png"
}

# The original DBeaver
dbeaver() (
    run=$1
    product=$original
    work=$root/$run
    out=$work/out
    result=$work/result.tsv
    mkdir "$work" "$out"
    . "$fixtures/bobr-gui.sh"
    echo "resultset.maxrows=200000" >> "$prefs/org.jkiss.dbeaver.core.prefs"
    connection="driver=postgres-jdbc|host=localhost|port=$port|database=bobr_bench|user=$user|name=smoke|save=true|savePassword=true"

    if [[ $run == 0-* ]]; then
        # Not measured: creates the OSGi cache of the product, downloads the driver and warms up the disk cache
        start "$connection|connect=true" "Connected to a datasource"
        save_drivers
        stop
        exit
    fi

    began=$(date +%s.%N)
    bobr -con "$connection|connect=false" &
    app=$!
    paint start 0,0x1600,1000 "$began"
    maximize 'DBeaver'
    memory started
    paint connect 0,145x398,550 0 bash -c 'xdotool mousemove 60 157 click --repeat 2 --delay 80 1 mousemove 1400 40'
    memory idle
    shot connected
    # Down to the schema, so that only the list of tables is measured: Databases, database, Schemas, public
    for at in "28 180" "46 203" "64 226" "82 249"; do
        click $at
        sleep 3
    done
    shot schema
    paint tree 0,145x398,550 0 xdotool mousemove 100 272 click 1 mousemove 1400 40
    shot tree

    echo "SELECT * FROM grid LIMIT 100;" > "$(script small)"
    bobr -f "$(script small)"
    wait_for window "<smoke> $run-small.sql"
    sleep 5
    paint small 440,575x780,390 0 xdotool key alt+x
    memory small
    shot small
    echo "SELECT * FROM grid;" > "$(script large)"
    bobr -f "$(script large)"
    wait_for window "<smoke> $run-large.sql"
    sleep 5
    paint large 440,575x780,390 0 xdotool key alt+x
    memory large
    shot large
    # Not measured: the last row, to see that all rows were read
    xdotool mousemove 520 625 click 1 key ctrl+End
    sleep 5
    shot large_end
    stop
    rm -r "$home" "$ws" "$work/Xvfb_screen0"
)

# The native client: a window of Rust and a Java process of the JDBC worker
native() (
    run=$1
    work=$root/$run
    result=$work/result.tsv
    mkdir "$work" "$work/data"
    cat > "$work/data/connections.json" <<JSON
{"version": 1, "application": {}, "user": {}, "projects": {}, "connections": {"bench": {"name": "smoke",
 "provider": "postgresql", "driver": "postgres-jdbc", "project": "General",
 "settings": {"database": "bobr_bench", "host": "localhost", "port": "$port", "user": "$user"}}}}
JSON
    export HOME=$work XDG_DATA_HOME=$work/.local/share
    app=
    xvfb=
    trap '[ -z "$app" ] || { pkill -P "$app"; kill "$app"; } 2>/dev/null; [ -z "$xvfb" ] || kill "$xvfb" 2>/dev/null' EXIT
    exec 3> "$work/display"
    Xvfb -displayfd 3 -screen 0 1600x1000x24 > /dev/null 2>&1 &
    xvfb=$!
    until [ -s "$work/display" ]; do sleep 0.2; done
    export DISPLAY=:$(cat "$work/display")
    openbox > /dev/null 2>&1 &
    sleep 1

    client() {
        BOBR_JDBC_WORKER=$classes BOBR_JDBC_DRIVERS=$root/drivers "$program" --data "$work/data" >> "$work/bobr.log" 2>&1
        true # keeps the shell, so that the client is below $app as the product is below its own
    }

    [[ $run != 0-* ]] || result=$work/unused.tsv
    began=$(date +%s.%N)
    client &
    app=$!
    paint start 0,0x1600,1000 "$began"
    maximize 'Bobr'
    # The result panel as high as the one of DBeaver
    for action in "mousemove 900 738" "mousedown 1" "mousemove 900 700" "mousemove 900 545" "mouseup 1" "mousemove 1400 40"; do
        xdotool $action
        sleep 0.3 # the window misses a drag without the pauses
    done
    sleep 2
    memory started
    double_click 30 126
    sleep 2 # the window asks for the password, which this server does not need
    paint connect 0,112x298,580 0 xdotool mousemove 913 234 click 1 mousemove 1400 40
    memory idle
    shot connected
    click 25 141 # the schema public
    sleep 3
    shot schema
    paint tree 0,112x298,580 0 xdotool mousemove 39 162 click 1 mousemove 1400 40
    shot tree

    xdotool key ctrl+bracketright
    sleep 2
    xdotool type --delay 30 "SELECT * FROM grid LIMIT 100;"
    sleep 1
    xdotool key Escape
    xdotool mousemove 700 112 click 1 mousemove 1400 40
    sleep 3
    paint small 305,575x1290,405 0 xdotool key ctrl+Return
    memory small
    shot small
    # rows of one page, as resultset.maxrows of DBeaver; the field is there once there is a result
    xdotool mousemove 810 966 click 1 key ctrl+a type 200000
    sleep 0.5
    xdotool key Return
    sleep 1
    xdotool mousemove 700 112 click 1 key ctrl+a
    xdotool type --delay 30 "SELECT * FROM grid;"
    xdotool key Escape
    xdotool mousemove 1400 40
    sleep 3
    # A page holds no more than a part of the rows, "Fetch all" reads the rest
    paint large_page 305,575x1290,405 0 xdotool key ctrl+Return
    sleep 1
    paint large_rest 305,575x1290,405 0 xdotool mousemove 675 966 click 1 mousemove 1400 40
    memory large
    shot large
    awk -F'\t' '{v[$1] = $2} END {printf "large\t%.3f\n", v["large_page"] + v["large_rest"]}' "$result" >> "$result"
    rm "$work/Xvfb_screen0"
)

for ((round = 0; round <= rounds; round++)); do
    # The order alternates, so that no client always runs after the same one
    order="dbeaver native"
    [ $((round % 2)) = 0 ] || order="native dbeaver"
    [ $round != 0 ] || order="dbeaver native"
    for client in $order; do
        "$client" "$round-$client"
        if [ "$client-$round" = dbeaver-0 ]; then
            # both clients use the same driver
            mkdir "$root/drivers"
            find "$cache/drivers" -name 'postgresql-*.jar' -exec cp {} "$root/drivers/" \;
        fi
        echo "$(date +%T) $round-$client is done"
    done
done

BENCH_SCENARIO=pg probe report "$root" dbeaver native | tee "$root/report.md"
