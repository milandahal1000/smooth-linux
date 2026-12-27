#!/bin/bash
# A private GNOME compositor, bus, runtime directory and home for this test.
set -euo pipefail
cd "$(dirname "$0")/.."
exe=$(realpath "${1:-target/debug/smooth}")
d=$(mktemp -d /tmp/smooth-windows-XXXXXXXX)
cleanup() {
    for i in {1..30}; do
        if ! mountpoint -q "$d/doc" && ! mountpoint -q "$d/gvfs"; then
            find "$d" -xdev -depth -delete
            return
        fi
        sleep .1
    done
    echo "Waiting for private mounts to exit under $d" >&2
}
trap cleanup EXIT
export XDG_RUNTIME_DIR=$d HOME=$d SMOOTH_HOME=$d/data LIBGL_ALWAYS_SOFTWARE=1 GSETTINGS_BACKEND=memory
export XDG_CONFIG_HOME=$d/config XDG_DATA_HOME=$d/share XDG_CACHE_HOME=$d/cache
unset DISPLAY WAYLAND_DISPLAY DBUS_SESSION_BUS_ADDRESS XDG_SESSION_ID SMOOTH_TEST SMOOTH_SCREEN SMOOTH_DDC SMOOTH_WAVE
unset CODEX_HOME CLAUDE_CONFIG_DIR T3CODE_HOME PIPEWIRE_REMOTE
export PULSE_SERVER="unix:$d/no-audio"
export XDG_STATE_HOME=$d/state LANG=C.UTF-8
# Leave space for both sample windows regardless of the distro's default pins.
mkdir -p "$SMOOTH_HOME"
printf '[bar]\npins = []\n' >"$SMOOTH_HOME/config.toml"
(cd linux/extension && zip -qr "$d/ext.zip" .)
if ! timeout 75 dbus-run-session bash -eu -c '
    export DBUS_SYSTEM_BUS_ADDRESS=$DBUS_SESSION_BUS_ADDRESS
    "$1" &
    pid=$!
    trap "kill $pid 2>/dev/null || :" EXIT
    gnome-shell-test-tool --headless --extension "$2/ext.zip" "$PWD/linux/windows.js"
    "$1" --quit
    wait "$pid"
    trap - EXIT
' -- "$exe" "$d" >"$d/run.log" 2>&1 || ! grep -q SMOOTH_OK "$d/run.log"; then
    tail -90 "$d/run.log" >&2
    exit 1
fi
grep SMOOTH_OK "$d/run.log"
