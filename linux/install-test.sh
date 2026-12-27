#!/bin/bash
# Only operate on the test user's private files and session bus.
set -euo pipefail
cd "$(dirname "$0")/.."
exe=$(realpath "${1:-target/debug/smooth}")
d=$(mktemp -d)
trap 'rm -rf -- "$d"' EXIT
export HOME=$d XDG_RUNTIME_DIR=$d XDG_DATA_HOME=$d/data XDG_CONFIG_HOME=$d/config XDG_CACHE_HOME=$d/cache
unset DBUS_SESSION_BUS_ADDRESS SMOOTH_HOME WAYLAND_DISPLAY DISPLAY CLAUDE_CONFIG_DIR
"$exe" --install
installed=$HOME/.local/bin/smooth
cmp "$exe" "$installed"
cmp linux/extension/extension.js "$XDG_DATA_HOME/gnome-shell/extensions/smooth@smooth-linux.local/extension.js"
test -s "$XDG_DATA_HOME/applications/smooth-linux.desktop"
test "$(stat -c %a "$XDG_DATA_HOME/smooth")" = 700
echo '[]' > "$XDG_DATA_HOME/smooth/todos.json"
"$installed" --install
"$installed" --uninstall
test ! -e "$installed"
test ! -e "$XDG_DATA_HOME/applications/smooth-linux.desktop"
test ! -d "$XDG_DATA_HOME/gnome-shell/extensions/smooth@smooth-linux.local"
test -s "$XDG_DATA_HOME/smooth/todos.json"
echo 'SMOOTH_OK install, reinstall, removal and user data preservation'
