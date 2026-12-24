#!/usr/bin/env bash
set -euo pipefail

# Builds `homestead` and the native SwiftUI macOS app and packages them
# into `desktop-macos/build/Homestead.app`.
#
# Run on macOS 14+ with Xcode Command Line Tools and Rust installed:
#   ./desktop-macos/build-app.sh
#
# Optional environment variables:
#   HOMESTEAD_CODESIGN_IDENTITY   Signing identity (default: "-" for ad-hoc signing)

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
APP_DIR="$SCRIPT_DIR/build/Homestead.app"
ICON_CACHE="$SCRIPT_DIR/build/AppIcon.icns"
ICONSET_DIR="$SCRIPT_DIR/build/AppIcon.iconset"
ICON_SCRIPT="$SCRIPT_DIR/scripts/generate-icon.swift"
PLIST_SRC="$SCRIPT_DIR/Resources/Info.plist"
CODESIGN_IDENTITY="${HOMESTEAD_CODESIGN_IDENTITY:--}"

mkdir -p "$SCRIPT_DIR/build"

echo "1/4 Building homestead (release)…"
cargo build --release -p homestead-cli --bin homestead --manifest-path "$REPO_ROOT/Cargo.toml"

echo "2/4 Building Homestead SwiftUI app (release)…"
swift build -c release --package-path "$SCRIPT_DIR"

if [[ ! -f "$ICON_CACHE" || "$ICON_SCRIPT" -nt "$ICON_CACHE" ]]; then
  echo "3/4 Generating AppIcon.icns…"
  rm -rf "$ICONSET_DIR"
  swift "$ICON_SCRIPT" "$ICONSET_DIR"
  iconutil -c icns "$ICONSET_DIR" -o "$ICON_CACHE"
  rm -rf "$ICONSET_DIR"
else
  echo "3/4 Reusing cached AppIcon.icns…"
fi

echo "4/4 Packaging & signing Homestead.app…"
rm -rf "$APP_DIR"
mkdir -p "$APP_DIR/Contents/MacOS" "$APP_DIR/Contents/Helpers" "$APP_DIR/Contents/Resources"

cp "$SCRIPT_DIR/.build/release/Homestead" "$APP_DIR/Contents/MacOS/Homestead"
cp "$REPO_ROOT/target/release/homestead" "$APP_DIR/Contents/Helpers/homestead"
cp "$ICON_CACHE" "$APP_DIR/Contents/Resources/AppIcon.icns"
cp "$PLIST_SRC" "$APP_DIR/Contents/Info.plist"

if command -v codesign >/dev/null 2>&1; then
  if [[ "$CODESIGN_IDENTITY" == "-" ]]; then
    codesign --force --deep --sign - --identifier dev.myhomestead.homestead "$APP_DIR"
  else
    codesign --force --deep --options runtime --timestamp --sign "$CODESIGN_IDENTITY" "$APP_DIR"
  fi
fi

echo "Built: $APP_DIR"
echo "Run with: open \"$APP_DIR\""
