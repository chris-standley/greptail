#!/usr/bin/env bash
# Builds dist/Greptail-macos-universal.zip from the two release binaries.
set -euo pipefail
cd "$(dirname "$0")/.."

version=$(grep -m1 '^version' Cargo.toml | cut -d'"' -f2)
app=dist/Greptail.app
rm -rf dist && mkdir -p "$app/Contents/MacOS"

lipo -create \
  target/aarch64-apple-darwin/release/greptail \
  target/x86_64-apple-darwin/release/greptail \
  -output "$app/Contents/MacOS/greptail"

cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>Greptail</string>
  <key>CFBundleDisplayName</key><string>Greptail</string>
  <key>CFBundleIdentifier</key><string>com.github.chris-standley.greptail</string>
  <key>CFBundleExecutable</key><string>greptail</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>${version}</string>
  <key>CFBundleVersion</key><string>${version}</string>
  <key>LSMinimumSystemVersion</key><string>11.0</string>
  <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
PLIST

# Ad-hoc signature so Apple Silicon will run it (not notarized).
codesign --force --deep --sign - "$app"
(cd dist && ditto -c -k --keepParent Greptail.app Greptail-macos-universal.zip)
