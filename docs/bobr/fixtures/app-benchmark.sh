#!/bin/bash
# Compares time and memory of whole Linux clients. The method is described in docs/bobr/qa/app-benchmark.md
# Usage: app-benchmark.sh <new work dir> <driver cache dir> <rounds> <name>=<client>[,<JVM option>...] ...
# The first client is the reference. A client is a product directory or a program: "<program> <run dir> <database>"
# that does the same steps and writes result.tsv with the same names.
# EXPLAIN=1 also saves the Java heap and native memory. It changes the numbers, so do not mix these runs with others.
set -euo pipefail

fixtures=$(cd "$(dirname "$0")" && pwd)
tool=$fixtures/app-benchmark.py
mkdir "$1" # fails if it exists: never touch somebody else's data
root=$(cd "$1" && pwd)
cache=$2
rounds=$3
shift 3
java=${JAVA_HOME:?JDK 25 is required}/bin/java
"$java" --version 2> /dev/null | grep -Eq '^(openjdk|java) 25' || { echo "JAVA_HOME is not JDK 25" >&2; exit 1; }

# The frame buffer is a file, so the probe reads the screen without extra work for the machine
Xvfb() {
    exec "$(type -P Xvfb)" "$@" -fbdir "$work"
}

probe() {
    python3 "$tool" "$@"
}

# paint <step> <region> <start time or 0> [command]
paint() {
    local step=$1 region=$2 began=$3
    shift 3
    probe paint "$result" "$step" "$app" "$work/Xvfb_screen0" "$region" "$began" "$@"
}

explain() {
    [ -n "${EXPLAIN:-}" ] || return 0
    local pid
    pid=$(pgrep -f -- "^$java.*-data $ws" | head -1)
    for command in GC.heap_info GC.run GC.heap_info "VM.native_memory summary"; do
        "$JAVA_HOME/bin/jcmd" "$pid" $command
    done > "$work/explain-$1.txt"
}

memory() {
    sleep 5 # the same pause everywhere, for background work after the step
    probe memory "$result" "$1" "$app"
    explain "$1"
}

# product <run name> <product directory> <JVM options>
product() (
    run=$1
    product=$2
    work=$root/$run
    out=$work/out
    result=$work/result.tsv
    mkdir "$work" "$out"
    cp "$root/data.db" "$work/smoke.db"
    export JAVA_TOOL_OPTIONS="${JAVA_TOOL_OPTIONS:-} $3 ${EXPLAIN:+-XX:NativeMemoryTracking=summary}"
    . "$fixtures/bobr-gui.sh"
    echo "resultset.maxrows=200000" >> "$prefs/org.jkiss.dbeaver.core.prefs"
    connection="driver=sqlite|database=$work/smoke.db|name=smoke|save=true"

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
    # Only the tree: the filter box above it can have a blinking cursor
    paint connect 0,180x295,300 0 xdotool mousemove 66 193 click --repeat 2 --delay 80 1 mousemove 1400 900
    memory idle

    echo "SELECT * FROM grid;" > "$(script grid)"
    bobr -f "$(script grid)"
    wait_for window "<smoke> $run-grid.sql"
    sleep 5
    paint query 330,520x1200,380 0 xdotool key alt+x
    memory query
    paint sort 330,520x1200,380 0 xdotool mousemove 430 514 click 1 key ctrl+2
    import -window root "$work/sorted.png"

    probe reset "$app"
    cat > "$(script export)" <<SQL
@export {"type": "csv", "consumer": {"outputFolder": "$out", "outputFilePattern": "export", "outputEncoding": "UTF-8", $consumer}, "processor": {"delimiter": ",", "escapeFormulas": "true", $processor}}
SELECT * FROM export;
SQL
    run_script export
    wait_for window '^Data Transfer'
    keys '^Data Transfer' Return Return Return Tab
    sleep 0.7
    probe written "$result" export "$app" "$out/export.csv" xdotool key Return
    probe memory "$result" export "$app"
    explain export
    sha256sum < "$out/export.csv" > "$work/export.sha256"
    stop
    rm -r "$out" "$home" "$ws" "$work/smoke.db" "$work/Xvfb_screen0"
)

probe data "$root/data.db"
names=
for variant in "$@"; do names="$names ${variant%%=*}"; done
for ((round = 0; round <= rounds; round++)); do
    # The order rotates, so that no client always runs after the same one
    shift_by=$((round % $#))
    for variant in "${@:shift_by+1}" "${@:1:shift_by}"; do
        name=${variant%%=*}
        IFS=, read -r client options <<< "${variant#*=},"
        if [ -d "$client" ]; then
            product "$round-$name" "$(cd "$client" && pwd)" "${options//,/ }"
        elif [ $round != 0 ]; then
            mkdir "$root/$round-$name"
            "$client" "$root/$round-$name" "$root/data.db"
        fi
        echo "$(date +%T) $round-$name is done"
    done
done

# The exported files of all clients must be the same, otherwise they did not do the same work
[ "$(cat "$root"/*/export.sha256 | sort -u | wc -l)" = 1 ] || { echo "The exported files differ, see $root" >&2; exit 1; }
probe report "$root" $names | tee "$root/report.md"
