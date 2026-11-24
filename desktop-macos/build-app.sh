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
ICONSET_DIR="$SCRIPT_DIR/build/AppIcon.iconset"

echo "1/4 Building homestead-hub (release)…"
cargo build --release -p homestead-hub --manifest-path "$REPO_ROOT/Cargo.toml"

echo "2/4 Building Homestead SwiftUI app (release)…"
swift build -c release --package-path "$SCRIPT_DIR"

echo "3/4 Generating AppIcon.icns…"
rm -rf "$ICONSET_DIR"
swift "$SCRIPT_DIR/scripts/generate-icon.swift" "$ICONSET_DIR"

echo "4/4 Packaging Homestead.app…"
rm -rf "$APP_DIR"
mkdir -p "$APP_DIR/Contents/MacOS" "$APP_DIR/Contents/Helpers" "$APP_DIR/Contents/Resources"

cp "$SCRIPT_DIR/.build/release/Homestead" "$APP_DIR/Contents/MacOS/Homestead"
cp "$REPO_ROOT/target/release/homestead-hub" "$APP_DIR/Contents/Helpers/homestead-hub"
iconutil -c icns "$ICONSET_DIR" -o "$APP_DIR/Contents/Resources/AppIcon.icns"
rm -rf "$ICONSET_DIR"

cat > "$APP_DIR/Contents/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleDevelopmentRegion</key>
  <string>en</string>
  <key>CFBundleExecutable</key>
  <string>Homestead</string>
  <key>CFBundleIconFile</key>
  <string>AppIcon</string>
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
  <key>CFBundleDocumentTypes</key>
  <array>
    <dict>
      <key>CFBundleTypeName</key>
      <string>Homestead Encrypted Backup</string>
      <key>CFBundleTypeRole</key>
      <string>Viewer</string>
      <key>LSHandlerRank</key>
      <string>Owner</string>
      <key>LSItemContentTypes</key>
      <array>
        <string>dev.myhomestead.backup</string>
      </array>
    </dict>
  </array>
  <key>UTExportedTypeDeclarations</key>
  <array>
    <dict>
      <key>UTTypeIdentifier</key>
      <string>dev.myhomestead.backup</string>
      <key>UTTypeDescription</key>
      <string>Homestead Encrypted Backup</string>
      <key>UTTypeConformsTo</key>
      <array>
        <string>public.data</string>
      </array>
      <key>UTTypeTagSpecification</key>
      <dict>
        <key>public.filename-extension</key>
        <array>
          <string>hsbackup</string>
        </array>
      </dict>
    </dict>
  </array>
</dict>
</plist>
PLIST

echo "Built: $APP_DIR"
echo "Run with: open \"$APP_DIR\""
