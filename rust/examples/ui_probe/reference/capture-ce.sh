#!/bin/bash
# Captures the reference screens of a built DBeaver CE: window, expanded tree, two tabs, completion, results.
# Usage: capture-ce.sh <product dir> <new work dir> <driver cache dir>
# The cache comes from docs/bobr/fixtures/smoke-sqlite.sh. Needs Xvfb, openbox, xdotool, wmctrl, sqlite3, ImageMagick, JDK 25.
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
product=$(cd "$1" && pwd)
java=${JAVA_HOME:?JDK 25 is required}/bin/java
cache=$(cd "$3" && pwd)
mkdir "$2" # fails if it exists: never touch somebody else's data
work=$(cd "$2" && pwd)
home=$work/home
ws=$work/workspace
data=$home/.local/share/DBeaverData
prefs=$ws/.metadata/.plugins/org.eclipse.core.runtime/.settings
mkdir -p "$data/settings" "$prefs" "$ws/.metadata/.config" "$work/scripts"

export HOME=$home XDG_DATA_HOME=$home/.local/share GTK_THEME=Adwaita
export JAVA_TOOL_OPTIONS="${JAVA_TOOL_OPTIONS:-} -Duser.home=$home"
echo '{"features":{"commercial-drivers":{"enabled":false},"ai":{"enabled":false},"dashboards":{"enabled":false},"datadam":{"enabled":false}}}' \
    > "$data/settings/product-config.json"
printf 'eclipse.preferences.version=1\nfile.open.action.sql=INTERNAL_EDITOR\norg.jkiss.dbeaver.core.confirm.exit=always\nui.auto.update.check=false\nui.show.tip.of.the.day.on.startup=false\n' \
    > "$prefs/org.jkiss.dbeaver.core.prefs"
printf 'eclipse.preferences.version=1\nfeature.tracking.enabled=false\nfeature.tracking.skipConfirmation=true\n' \
    > "$prefs/org.jkiss.dbeaver.ui.statistics.prefs"
cp -r "$cache/drivers" "$data/"
cp "$cache/drivers.xml" "$ws/.metadata/.config/"
sqlite3 "$work/probe.db" < "$here/data.sql"
printf 'SELECT city, cnt FROM orders_by_city;\n' > "$work/scripts/cities.sql"
cat > "$work/scripts/orders.sql" << 'SQL'
SELECT id, customer, city, amount, created, note
FROM orders
ORDER BY id;

-- Кириллица, 東京 и 😀 в комментарии
SELECT count(*) FROM customers WHERE city = 'Алматы';
SQL

# A blinking caret makes two runs differ
mkdir -p "$home/.config/gtk-3.0"
printf '[Settings]\ngtk-cursor-blink=false\n' > "$home/.config/gtk-3.0/settings.ini"

xvfb=
cleanup() {
    status=$?
    [ $status = 0 ] || import -window root "$work/failure.png" 2> /dev/null || true
    pkill -f -- "-data $ws" || true
    [ -z "$xvfb" ] || kill "$xvfb" 2> /dev/null || true
    [ $status = 0 ] || echo "FAILED, see $work"
}
trap cleanup EXIT

exec 3> "$work/display"
Xvfb -displayfd 3 -screen 0 1280x800x24 > /dev/null 2>&1 &
xvfb=$!
until [ -s "$work/display" ]; do sleep 0.2; done
export DISPLAY=:$(cat "$work/display")
openbox > /dev/null 2>&1 &

bobr() {
    "$product/dbeaver" -vm "$java" -nl en -nosplash -data "$ws" "$@" >> "$work/bobr.log" 2>&1
}

wait_for() {
    for _ in $(seq 120); do
        "$@" > /dev/null 2>&1 && return
        sleep 0.5
    done
    echo "Timeout: $*" >&2
    exit 1
}

shot() {
    sleep 2
    import -window root -depth 8 "$work/$1.png"
}

started=$(date +%s%N)
bobr -con "driver=sqlite|database=$work/probe.db|name=probe|save=true|connect=true" &
wait_for xdotool search --name '^DBeaver [0-9]'
echo "window after $((($(date +%s%N) - started) / 1000000)) ms" | tee "$work/start.txt"
wait_for grep -q "Connected to a datasource" "$work/bobr.log"
window=$(xdotool search --name '^DBeaver [0-9]' | tail -1)
xdotool windowactivate --sync "$window" key super+Up
wmctrl -ir "$window" -b add,maximized_vert,maximized_horz
for name in cities orders; do
    bobr -f "$work/scripts/$name.sql"
    wait_for xdotool search --name "<probe> $name.sql"
done
shot window

# Points are for a maximized 1280x800 window
click() {
    xdotool mousemove "$1" "$2" click 1
    sleep 0.7
}
click 57 188
xdotool key Right
sleep 2
xdotool key Down Right
click 600 300 # leaves the tree, its tooltip must go
xdotool key ctrl+Home
sleep 3 # folding marks appear late
shot tree
xdotool key ctrl+Return
sleep 3
shot results
xdotool key ctrl+End
xdotool type --delay 60 'SELECT * FROM or'
sleep 1
xdotool key ctrl+space
shot completion

# The comparison must notice a divider moved by 1 px
xdotool key Escape
sleep 0.7
xdotool key Escape
shot before-shift
xdotool mousemove 321 300 mousedown 1
sleep 0.3
xdotool mousemove 322 300
sleep 0.3
xdotool mouseup 1
xdotool mousemove 600 300
shot after-shift
changed=$(compare -metric AE "$work/before-shift.png" "$work/after-shift.png" "$work/shift-diff.png" 2>&1 || true)
echo "1 px shift changes $changed pixels" | tee "$work/shift.txt"
[ "${changed%% *}" != 0 ]
echo "PASSED, see $work"
