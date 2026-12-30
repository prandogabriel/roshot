#!/bin/bash
# Builds OpenShot on this Mac, puts it in Applications and opens it.
set -euo pipefail
cd "$(dirname "$0")/.."
command -v cargo >/dev/null || { echo "Rust is needed first: https://rustup.rs"; exit 1; }
xcode-select -p >/dev/null 2>&1 || { echo "Run this first: xcode-select --install"; exit 1; }
target=/Applications/OpenShot.app
id=io.github.prandogabriel.openshot
# The OpenShot video editor installs to the same path. Never replace somebody else's app.
if [[ -e "$target" && "$(defaults read "$target/Contents/Info" CFBundleIdentifier 2>/dev/null)" != "$id" ]]; then
  echo "A different app is already at $target. Move or rename it, then run this again."
  exit 1
fi
./scripts/bundle.sh
osascript -e "tell application id \"$id\" to quit" >/dev/null 2>&1 || true
sleep 1
rm -rf "$target"
ditto dist/OpenShot.app "$target"
open "$target"
echo "OpenShot is in Applications and running in your menu bar."
