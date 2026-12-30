#!/bin/bash
# Builds OpenShot on this Mac, puts it in Applications and opens it.
set -euo pipefail
cd "$(dirname "$0")/.."
command -v cargo >/dev/null || { echo "Rust is needed first: https://rustup.rs"; exit 1; }
xcode-select -p >/dev/null 2>&1 || { echo "Run this first: xcode-select --install"; exit 1; }
./scripts/bundle.sh
osascript -e 'tell application id "io.github.prandogabriel.openshot" to quit' >/dev/null 2>&1 || true
sleep 1
rm -rf /Applications/OpenShot.app
ditto dist/OpenShot.app /Applications/OpenShot.app
open /Applications/OpenShot.app
echo "OpenShot is in Applications and running in your menu bar."
