#!/bin/bash
# Builds Roshot on this Mac, puts it in Applications and opens it.
set -euo pipefail
cd "$(dirname "$0")/.."
command -v cargo >/dev/null || { echo "Rust is needed first: https://rustup.rs"; exit 1; }
xcode-select -p >/dev/null 2>&1 || { echo "Run this first: xcode-select --install"; exit 1; }
target=/Applications/Roshot.app
id=io.github.prandogabriel.roshot
# Never replace somebody else's app.
if [[ -e "$target" && "$(defaults read "$target/Contents/Info" CFBundleIdentifier 2>/dev/null)" != "$id" ]]; then
  echo "A different app is already at $target. Move or rename it, then run this again."
  exit 1
fi
./scripts/bundle.sh
osascript -e "tell application id \"$id\" to quit" >/dev/null 2>&1 || true
sleep 1
rm -rf "$target"
ditto dist/Roshot.app "$target"
# Roshot was called OpenShot for its first builds. Clear that one away, but only if it is ours: a video editor
# uses the same name.
old=/Applications/OpenShot.app
if [[ "$(defaults read "$old/Contents/Info" CFBundleIdentifier 2>/dev/null)" == io.github.prandogabriel.openshot ]]; then
  osascript -e 'tell application id "io.github.prandogabriel.openshot" to quit' >/dev/null 2>&1 || true
  sleep 1
  rm -rf "$old"
  echo "Removed the earlier OpenShot build."
fi
open "$target"
echo "Roshot is in Applications and running in your menu bar."
