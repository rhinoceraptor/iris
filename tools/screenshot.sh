#!/bin/sh
# Runs iris in a headless sway session and saves a screenshot, so the GUI
# can be checked without a display and without touching the desktop.
#
# Usage: tools/screenshot.sh OUTPUT.png [SECONDS] [IRIS ARGS...]
# Needs sway and grim on PATH; `just screenshot` provides them.
set -eu
out=$1
secs=${2:-3}
shift 2 || shift $#

dir=$(mktemp -d)
# Keep PipeWire reachable after XDG_RUNTIME_DIR moves to the headless
# session's own directory, so the virtual camera works there too.
export PIPEWIRE_RUNTIME_DIR="${PIPEWIRE_RUNTIME_DIR:-${XDG_RUNTIME_DIR:-/run/user/$(id -u)}}"
trap 'kill $app_pid $sway_pid 2>/dev/null || true; rm -rf "$dir"' EXIT
export XDG_RUNTIME_DIR="$dir/runtime"
mkdir -m 700 "$XDG_RUNTIME_DIR"
printf 'output HEADLESS-1 resolution 1280x800\ndefault_border none\n' > "$dir/sway.conf"
unset WAYLAND_DISPLAY DISPLAY

WLR_BACKENDS=headless WLR_LIBINPUT_NO_DEVICES=1 WLR_RENDERER=pixman \
    sway -c "$dir/sway.conf" > "$dir/sway.log" 2>&1 &
sway_pid=$!
socket=
for _ in $(seq 50); do
    socket=$(find "$XDG_RUNTIME_DIR" -maxdepth 1 -name 'wayland-*' ! -name '*.lock' | head -n 1)
    [ -n "$socket" ] && break
    sleep 0.1
done
if [ -z "$socket" ]; then
    echo "sway didn't start:" >&2
    cat "$dir/sway.log" >&2
    exit 1
fi
export WAYLAND_DISPLAY="${socket##*/}"

GSK_RENDERER=cairo ./target/debug/iris "$@" &
app_pid=$!
sleep "$secs"
grim "$out"
echo "Saved $out"
