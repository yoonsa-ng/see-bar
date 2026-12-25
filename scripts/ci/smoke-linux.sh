#!/bin/bash
# Runs the built Linux app on a screen nobody sees: does it start, reserve its
# strip, keep other windows off it, take typing and give the strip back? For
# GitHub's machines and throwaway containers: it writes to the real vault folder.
set -euo pipefail
[ "${GITHUB_ACTIONS:-}" = true ] || [ -f /.dockerenv ] || { echo "Only for throwaway machines."; exit 1; }
cd "$(dirname "$0")/../.."
if [ "${1:-}" != inside ]; then
  exec dbus-run-session -- xvfb-run -a -s "-screen 0 1920x1080x24" "$0" inside
fi
mkdir -p smoke
app=${SEE_BAR:-src-tauri/target/release/see-bar}
data="${XDG_DATA_HOME:-$HOME/.local/share}/ng.yoonsa.seebar"
fail() { echo "FAILED: $1"; cat smoke/app.log 2>/dev/null; import -window root smoke/failed.png || true; exit 1; }
workarea() { xprop -root _NET_WORKAREA | sed 's/.*= //' | cut -d, -f1-4; }

echo -n made-up | gnome-keyring-daemon --unlock --components=secrets > /dev/null
${WM:-openbox} > /dev/null 2>&1 &
sleep 2
before=$(workarea)

# Made-up keys, sealed with a key the desktop's keyring keeps.
(cd src-tauri && cargo run --locked --example seed_fake_keys)
if grep -aq "FAKE-TEST" "$data/vault.db"; then fail "a key is readable in the vault file"; fi

# Nowhere to go: the made-up keys aren't sent to anyone.
HTTPS_PROXY=http://127.0.0.1:9 HTTP_PROXY=http://127.0.0.1:9 "$app" > smoke/app.log 2>&1 &
pid=$!
w=""
for _ in $(seq 30); do
  sleep 1
  w=$(xdotool search --onlyvisible --name '^See Bar$' 2>/dev/null | head -1 || true)
  [ -n "$w" ] && break
done
[ -n "$w" ] || fail "no panel"
sleep 6
xwininfo -id "$w" > smoke/window.txt
xprop -id "$w" _NET_WM_WINDOW_TYPE _NET_WM_STATE _NET_WM_STRUT_PARTIAL | tee -a smoke/window.txt
grep -q "Absolute upper-left X:  0$" smoke/window.txt || fail "not at the left edge"
grep -q "Width: 360$" smoke/window.txt || fail "not 360 wide"
[ "$(workarea)" = "360, 0, 1560, 1080" ] || fail "no strip reserved: $(workarea)"

# A maximized window stops beside it; a fullscreen one covers it.
xterm -maximized -T beside -e sleep 60 & beside=$!
sleep 2
x=$(xwininfo -name beside | awk '/Absolute upper-left X/ { print $NF }')
[ "$x" -ge 360 ] || fail "a maximized window starts at $x, under the panel"
import -window root smoke/panel.png
kill $beside

# Red all over: also where the panel stands.
xterm -fullscreen -bg '#ff0000' -T full -e sleep 60 & full=$!
sleep 3
import -window root smoke/fullscreen.png
color=$(convert smoke/fullscreen.png -format '%[hex:u.p{200,700}]' info:)
[ "${color:0:6}" = FF0000 ] || fail "a fullscreen app is covered ($color)"
kill $full

[ -S "$data/claude-plan.sock" ] || fail "not listening for Claude Code"
[ "$(stat -c %a "$data")" = 700 ] || fail "others can read the vault folder"
kill -0 $pid || fail "See Bar stopped by itself"
kill $pid
sleep 2
[ "$(workarea)" = "$before" ] || fail "the strip stayed: $(workarea)"
echo "Linux: good"
