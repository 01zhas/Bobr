#!/bin/bash
# Captures ui_probe in the states "results" and "completion" and compares it with the output of capture-ce.sh.
# Usage: compare.sh <ui_probe binary> <capture-ce.sh work dir> <new output dir>
# Needs Xvfb, openbox, xdotool, wmctrl, ImageMagick, a Vulkan or GL driver (mesa-vulkan-drivers without a GPU).
set -euo pipefail

probe=$(realpath "$1")
ce=$(cd "$2" && pwd)
mkdir "$3"
out=$(cd "$3" && pwd)

xvfb=
app=
cleanup() {
    [ -z "$app" ] || kill "$app" 2> /dev/null || true
    [ -z "$xvfb" ] || kill "$xvfb" 2> /dev/null || true
}
trap cleanup EXIT

exec 3> "$out/display"
Xvfb -displayfd 3 -screen 0 1280x800x24 > /dev/null 2>&1 &
xvfb=$!
until [ -s "$out/display" ]; do sleep 0.2; done
export DISPLAY=:$(cat "$out/display")
unset WAYLAND_DISPLAY
openbox > /dev/null 2>&1 &
"$probe" > "$out/probe.log" 2>&1 &
app=$!
for _ in $(seq 60); do
    window=$(xdotool search --name '^Bobr UI probe$' | tail -1) && [ -n "$window" ] && break
    sleep 0.5
done
wmctrl -ir "$window" -b add,maximized_vert,maximized_horz
sleep 2

# Whole pixels without scaling or tolerance, then the picture of the differences
shot() {
    import -window root -depth 8 "$out/$1.png"
    changed=$(compare -metric AE "$ce/$1.png" "$out/$1.png" "$out/$1-diff.png" 2>&1 || true)
    echo "$1: $changed of 1024000 pixels differ" | tee -a "$out/result.txt"
    convert "$ce/$1.png" "$out/$1.png" +append "$out/$1-pair.png"
}
xdotool mousemove 430 497 click 1
sleep 1
shot results
xdotool mousemove 700 300 click 1 key ctrl+End
xdotool type --delay 60 'SELECT * FROM or'
sleep 1
shot completion
