#!/usr/bin/env bash
set -euo pipefail

# Builds `homestead-hub` and the native SwiftUI macOS app and packages them
# into `desktop-macos/build/Homestead.app`.
#
# Run on macOS 14+ with Xcode Command Line Tools and Rust installed:
#   ./desktop-macos/build-app.sh

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
APP_DIR="$SCRIPT_DIR/build/Homestead.app"

echo "1/3 Building homestead-hub (release)…"
cargo build --release -p homestead-hub --manifest-path "$REPO_ROOT/Cargo.toml"

echo "2/3 Building Homestead SwiftUI app (release)…"
swift build -c release --package-path "$SCRIPT_DIR"

echo "3/3 Packaging Homestead.app…"
rm -rf "$APP_DIR"
mkdir -p "$APP_DIR/Contents/MacOS" "$APP_DIR/Contents/Helpers" "$APP_DIR/Contents/Resources"

cp "$SCRIPT_DIR/.build/release/Homestead" "$APP_DIR/Contents/MacOS/Homestead"
cp "$REPO_ROOT/target/release/homestead-hub" "$APP_DIR/Contents/Helpers/homestead-hub"

cat > "$APP_DIR/Contents/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleDevelopmentRegion</key>
  <string>en</string>
  <key>CFBundleExecutable</key>
  <string>Homestead</string>
  <key>CFBundleIdentifier</key>
  <string>dev.myhomestead.homestead2</string>
  <key>CFBundleInfoDictionaryVersion</key>
  <string>6.0</string>
  <key>CFBundleName</key>
  <string>Homestead</string>
  <key>CFBundlePackageType</key>
  <string>APPL</string>
  <key>CFBundleShortVersionString</key>
  <string>0.1.0</string>
  <key>CFBundleVersion</key>
  <string>1</string>
  <key>LSMinimumSystemVersion</key>
  <string>14.0</string>
  <key>LSUIElement</key>
  <true/>
  <key>NSHighResolutionCapable</key>
  <true/>
  <key>NSLocalNetworkUsageDescription</key>
  <string>Homestead listens on your home Wi-Fi so your family's phones can connect.</string>
</dict>
</plist>
PLIST

echo "Built: $APP_DIR"
echo "Run with: open \"$APP_DIR\""
