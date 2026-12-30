#!/bin/bash
# Runs the built app through its demo and leaves pictures in $1. Used by CI.
set -euo pipefail
out=${1:?output folder}
mkdir -p "$out"
out=$(cd "$out" && pwd)
app="$(cd "$(dirname "$0")/.." && pwd)/dist/OpenShot.app"
OPENSHOT_DEMO="$out" "$app/Contents/MacOS/openshot" > "$out/log.txt" 2>&1 &
pid=$!
for _ in $(seq 60); do kill -0 $pid 2>/dev/null || break; sleep 1; done
if kill -0 $pid 2>/dev/null; then
  screencapture -x "$out/stuck.png" || true
  sample $pid 1 > "$out/sample.txt" 2>&1 || true
  kill $pid
fi
cat "$out/log.txt"
grep -q "demo ok" "$out/log.txt"
