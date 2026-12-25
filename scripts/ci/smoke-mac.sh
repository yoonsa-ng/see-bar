#!/bin/bash
# Runs the built Mac app on GitHub's machine: does it start, open its
# vault, and stand at the left edge? Never run this on a Mac in use:
# it writes to the real vault folder and Keychain.
set -euo pipefail
[ "${GITHUB_ACTIONS:-}" = true ] || { echo "Only for GitHub's machines."; exit 1; }
cd "$(dirname "$0")/../.."
mkdir -p smoke

app="src-tauri/target/universal-apple-darwin/release/bundle/macos/See Bar.app"
data="$HOME/Library/Application Support/ng.yoonsa.seebar"
codesign --verify --deep --strict "$app"
lipo -archs "$app/Contents/MacOS/see-bar" | tee smoke/archs.txt
grep -q arm64 smoke/archs.txt && grep -q x86_64 smoke/archs.txt

# Made-up keys in a vault of their own: sealed with a key the Keychain keeps,
# and opened again by the same program (another one would have to ask a person).
(
  export SEE_BAR_DATA_DIR="$PWD/smoke-vault"
  cd src-tauri
  cargo run --locked --example seed_fake_keys
  cargo run --locked --example seed_fake_keys -- --clear
  cargo run --locked --example seed_fake_keys
)
if grep -aq "FAKE-TEST" smoke-vault/vault.db; then echo "A key is readable in the vault file"; exit 1; fi

# The real app, with an empty vault and no way out.
export HTTPS_PROXY=http://127.0.0.1:9 HTTP_PROXY=http://127.0.0.1:9
"$app/Contents/MacOS/see-bar" > smoke/app.log 2>&1 &
pid=$!
for _ in $(seq 30); do
  sleep 1
  swift scripts/ci/windows.swift > smoke/windows.txt
  grep -q ^window smoke/windows.txt && break
done
sleep 5
swift scripts/ci/windows.swift | tee smoke/windows.txt
screencapture -x smoke/panel.png || echo "no screenshot"
kill -0 $pid || { cat smoke/app.log; echo "See Bar stopped by itself"; exit 1; }
[ -S "$data/claude-plan.sock" ] || { echo "Not listening for Claude Code"; exit 1; }
[ "$(stat -f %Lp "$data")" = 700 ] || { echo "Others can read the vault folder"; exit 1; }

# 360 wide at the usable area's left edge, as tall as it, above normal windows.
read -r _ ux uy _ uh < <(grep ^usable smoke/windows.txt)
awk -v x="$ux" -v y="$uy" -v h="$uh" '
  $1 == "window" && $3 == x && $4 == y && $5 == 360 && $6 == h && $2 > 0 { ok = 1 }
  END { exit !ok }' smoke/windows.txt || { cat smoke/app.log; echo "The panel isn't where it should be"; exit 1; }
kill $pid
echo "Mac: good"
