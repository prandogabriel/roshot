#!/bin/bash
# Builds dist/OpenShot.app. Set UNIVERSAL=1 to include Intel Macs.
# Signs with $SIGN_IDENTITY, else the first code signing identity in the keychain, else ad hoc.
set -euo pipefail
cd "$(dirname "$0")/.."
export MACOSX_DEPLOYMENT_TARGET=14.0
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
app=dist/OpenShot.app
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"

if [[ "${UNIVERSAL:-}" == 1 ]]; then
  bins=()
  for t in aarch64-apple-darwin x86_64-apple-darwin; do
    rustup target add "$t" >/dev/null
    cargo build --release --locked --target "$t"
    bins+=("target/$t/release/openshot")
  done
  lipo -create "${bins[@]}" -output "$app/Contents/MacOS/openshot"
else
  cargo build --release --locked --target-dir target
  cp target/release/openshot "$app/Contents/MacOS/openshot"
fi

sed "s/@VERSION@/$version/" assets/Info.plist > "$app/Contents/Info.plist"
cp assets/AppIcon.icns "$app/Contents/Resources/"

identity=${SIGN_IDENTITY:-}
if [[ -z "$identity" ]]; then
  identity=$(security find-identity -v -p codesigning | sed -n 's/.*) \([0-9A-F]\{40\}\) .*/\1/p' | head -1)
fi
if [[ -n "$identity" && "$identity" != "-" ]]; then
  codesign --force --options runtime --entitlements assets/entitlements.plist --sign "$identity" "$app"
  echo "Signed with a certificate: macOS will remember the screen permission across updates."
else
  codesign --force --entitlements assets/entitlements.plist --sign - "$app"
  echo "Signed ad hoc: macOS will ask for the screen permission again after each update."
fi
codesign --verify --strict "$app"
echo "Built $app"
