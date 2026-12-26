#!/bin/bash
# Run on the host. Use a private session bus, XDG tree and compositor.
set -euo pipefail
cd "$(dirname "$0")/.."
exe=$(realpath "${1:-target/debug/smooth}")
d=$(mktemp -d)
cleanup() {
    for i in {1..20}; do
        if ! mountpoint -q "$d/doc"; then
            rm -rf --one-file-system "$d"
            return
        fi
        sleep .1
    done
    echo "Waiting for portal mount to exit at $d/doc" >&2
}
trap cleanup EXIT
export XDG_RUNTIME_DIR=$d HOME=$d SMOOTH_HOME=$d/data LIBGL_ALWAYS_SOFTWARE=1 GSETTINGS_BACKEND=memory
export XDG_CONFIG_HOME=$d/config XDG_DATA_HOME=$d/share XDG_CACHE_HOME=$d/cache
unset DISPLAY WAYLAND_DISPLAY DBUS_SESSION_BUS_ADDRESS XDG_SESSION_ID
(cd linux/extension && zip -qr "$d/ext.zip" .)
if ! timeout 40 dbus-run-session bash -eu -c '
    "$1" --try &
    pid=$!
    trap "kill $pid 2>/dev/null || :" EXIT
    gnome-shell-test-tool --headless --extension "$2/ext.zip" "$PWD/linux/smoke.js"
    "$1" --quit
    wait "$pid"
    trap - EXIT
' -- "$exe" "$d" >"$d/run.log" 2>&1 || ! grep -q SMOOTH_OK "$d/run.log"; then
    tail -70 "$d/run.log" >&2
    exit 1
fi
grep SMOOTH_OK "$d/run.log"
export SMOOTH_TEST_BINARY="$exe"
if ! timeout 40 dbus-run-session gnome-shell-test-tool --headless --extension "$d/ext.zip" "$PWD/linux/recovery.js" >"$d/recovery.log" 2>&1 || ! grep -q SMOOTH_OK "$d/recovery.log"; then
    tail -70 "$d/recovery.log" >&2
    exit 1
fi
grep SMOOTH_OK "$d/recovery.log"
