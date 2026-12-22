#!/bin/sh
# Drives the client in real Wayland sessions on a machine without a screen (BOBR-197).
#   sway  draws the window decorations itself, as KDE and the wlroots desktops do;
#   weston leaves them to the client, as GNOME does.
# Both run inside Xvfb, so xdotool is a real keyboard and mouse for them.
#
# Usage: wayland-check.sh <bobr binary> <new work directory>
# Needs: xvfb sway weston wl-clipboard xdotool imagemagick python3 mesa-vulkan-drivers
set -eu

bobr=$(realpath "$1")
mkdir "$2"
cd "$2"
work=$PWD

export LC_ALL=C.UTF-8 XDG_RUNTIME_DIR="$work/run"
mkdir -m 700 run
unset WAYLAND_DISPLAY SWAYSOCK
pids=
trap 'kill $pids 2>/dev/null || true' EXIT

start() { # log command...
    log=$1
    shift
    "$@" >"$log" 2>&1 &
    pid=$!
    pids="$pids $pid"
}
fail() {
    echo "FAIL: $*" >&2
    import -window root failure.png || true
    exit 1
}
ok() { echo "ok: $*"; }
x() {
    xdotool "$@"
    sleep 0.7
}
text_is() { # expected content of a.sql, message
    sleep 0.5
    [ "$(cat a.sql)" = "$1" ] || fail "$2: a.sql is '$(cat a.sql)'"
    ok "$2"
}
running() { kill -0 "$client" 2>/dev/null; }
wait_for() { # seconds command...
    n=$(($1 * 5))
    shift
    until "$@"; do
        n=$((n - 1))
        [ "$n" -gt 0 ] || return 1
        sleep 0.2
    done
}
xvfb() { # display
    start "xvfb$1.log" Xvfb ":$1" -screen 0 1280x800x24 -nolisten tcp
    wait_for 10 test -e "/tmp/.X11-unix/X$1" || fail "Xvfb :$1 did not start"
    export DISPLAY=":$1"
}
client() { # log, Wayland socket
    start "$1" env -u DISPLAY WAYLAND_DISPLAY="$2" WAYLAND_DEBUG=client "$bobr" --data "$work/data-$2" "$work/a.sql"
    client=$pid
    sleep 6
    running || fail "the client stopped, see $work/$1"
}

# --- sway: decorations of the desktop ---
xvfb 90
printf 'default_border none\nfocus_follows_mouse no\noutput X11-1 resolution 1280x800\n' >sway.cfg
start sway.log env WLR_BACKENDS=x11 WLR_RENDERER=pixman WLR_LIBINPUT_NO_DEVICES=1 sway --unsupported-gpu -c "$work/sway.cfg"
wait_for 10 sh -c 'ls run/sway-ipc.*.sock >/dev/null 2>&1' || fail "sway did not start"
export SWAYSOCK="$(echo "$work"/run/sway-ipc.*.sock)"
sway() { swaymsg -q "$@"; sleep 1; }

printf 'select 1;\nselect 2;\n' >a.sql
client sway-client.log wayland-1
swaymsg -t get_tree | python3 -I -c 'import json, sys
def walk(node):
    yield node
    for child in node.get("nodes", []) + node.get("floating_nodes", []):
        yield from walk(child)
sys.exit(not any(n.get("app_id") == "bobr" and n.get("shell") == "xdg_shell" for n in walk(json.load(sys.stdin))))' ||
    fail "no native Wayland window with the application id bobr"
ok "native Wayland window (xdg_shell, no XWayland), application id bobr"

x mousemove 600 113 click 1
x key End
x type --delay 80 ' -- latin'
x key ctrl+s
text_is "select 1;
select 2; -- latin" "mouse places the caret, the keyboard types and saves"

sway input type:keyboard xkb_layout ru
x type --delay 80 ' ghbdtn'
sway input type:keyboard xkb_layout us
x key ctrl+s
text_is "select 1;
select 2; -- latin привет" "the Russian layout types Cyrillic"

printf 'from-outside' | WAYLAND_DISPLAY=wayland-1 wl-copy
sleep 0.5
x key ctrl+End
x key ctrl+v
x key ctrl+s
text_is "select 1;
select 2; -- latin привет
from-outside" "paste takes the clipboard of another program"
x key ctrl+a
x key ctrl+c
[ "$(WAYLAND_DISPLAY=wayland-1 timeout 5 wl-paste)" = "$(cat a.sql)" ] || fail "copy did not reach the clipboard"
ok "copy reaches another program"

x key ctrl+End
x type '!'
x mousemove 14 10 click 1 # File
x mousemove 30 83 click 1 # Save
text_is "select 1;
select 2; -- latin привет
from-outside!" "the menu works with the mouse"

geometry() { grep -o 'set_window_geometry([0-9, ]*)' sway-client.log | tail -1; }
sway floating enable
sway resize set 800 500
[ "$(geometry)" = "set_window_geometry(0, 0, 800, 500)" ] || fail "resize: $(geometry)"
import -window root sway-resized.png
sway floating disable
[ "$(geometry)" = "set_window_geometry(0, 0, 1280, 800)" ] || fail "resize back: $(geometry)"
ok "the window follows the size given by the compositor"

sway output X11-1 scale 2
sleep 2
grep -q 'preferred_buffer_scale(2)\|preferred_scale(240)' sway-client.log || fail "the client was not told about 200%"
x key ctrl+Home            # the editor is now too low for the whole script
x mousemove 800 226 click 1 # the second line, now twice as far from the corner
x key End
x type ' x2'
x key ctrl+s
text_is "select 1;
select 2; -- latin привет x2
from-outside!" "mouse and keyboard at 200%"
import -window root sway-200.png
sway output X11-1 scale 1
x key ctrl+q
wait_for 5 sh -c "! kill -0 $client 2>/dev/null" || fail "Ctrl+Q did not close the client"
ok "Ctrl+Q closes"

# --- weston: decorations of the client ---
xvfb 91
start weston.log weston --backend=x11 --renderer=pixman --shell=kiosk --socket=wl-weston --width=1280 --height=800
wait_for 10 test -e run/wl-weston || fail "weston did not start"
printf 'select 1;\n' >a.sql
client weston-client.log wl-weston
import -window root weston.png
x mousemove 600 127 click 1 # line 1, below the title bar
x key End
x type ' unsaved'
x mousemove 1263 17 click 1 # the close button of the title bar
running || fail "the close button dropped unsaved text without asking"
import -window root weston-unsaved.png
x key Escape
x key ctrl+s
text_is "select 1; unsaved" "the close button of the client asks about unsaved text"
x mousemove 1263 17 click 1
wait_for 5 sh -c "! kill -0 $client 2>/dev/null" || fail "the close button did not close the client"
ok "the close button closes"

echo "Screenshots and logs: $work"
