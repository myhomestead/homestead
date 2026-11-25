#!/usr/bin/env bash
set -euo pipefail

# Fast macOS inner dev loop for Homestead.
# Builds a debug `.app` bundle (preserving Info.plist, icon, notifications,
# .hsbackup registration, and stable ad-hoc signing) in ~1-2 seconds on warm
# builds, and launches it with optional isolated dev state or UI-only mock mode.
#
# Usage:
#   ./desktop-macos/dev.sh [options]
#
# Options:
#   --with-hub             Force rebuilding `homestead-hub` (debug) even if present
#   --no-run               Build `build/Homestead-Dev.app` without launching it
#   --isolated             Use `/tmp/homestead-dev` and port 18787 (don't touch real data)
#   --fresh                Wipe `/tmp/homestead-dev-fresh`, use port 18787, and open Setup
#   --mock                 Run against in-memory mock data (no `homestead-hub` required)
#   --mock-state=<state>   running|setup|error|starting|backingUp|phoneConnected|localOnly
#   --step=<step>          Jump directly to Setup step: welcome|apps|phone|backups
#   --open-setup           Open Setup Assistant window on launch
#   --open-logs            Open Hub Logs window on launch
#   --port=<port>          Override hub port (sets HOMESTEAD_PORT)
#   --data-dir=<dir>       Override data directory (sets HOMESTEAD_DATA_DIR)
#   -h, --help             Show this help

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
BUILD_DIR="$SCRIPT_DIR/build"
APP_DIR="$BUILD_DIR/Homestead-Dev.app"
ICON_CACHE="$BUILD_DIR/AppIcon.icns"
ICONSET_DIR="$BUILD_DIR/AppIcon.iconset"
ICON_SCRIPT="$SCRIPT_DIR/scripts/generate-icon.swift"
PLIST_SRC="$SCRIPT_DIR/Resources/Info.plist"
HUB_DEBUG_BIN="$REPO_ROOT/target/debug/homestead-hub"
CODESIGN_IDENTITY="${HOMESTEAD_CODESIGN_IDENTITY:--}"

BUILD_HUB=false
SHOULD_RUN=true
MOCK_MODE=false
ISOLATED=false
FRESH=false
PORT_OVERRIDE="${HOMESTEAD_PORT:-}"
DATA_DIR_OVERRIDE="${HOMESTEAD_DATA_DIR:-}"
APP_ARGS=()

for arg in "$@"; do
  case "$arg" in
    --with-hub)
      BUILD_HUB=true
      ;;
    --no-run)
      SHOULD_RUN=false
      ;;
    --isolated)
      ISOLATED=true
      ;;
    --fresh)
      FRESH=true
      ;;
    --mock)
      MOCK_MODE=true
      APP_ARGS+=("--mock")
      ;;
    --mock-state=*)
      MOCK_MODE=true
      APP_ARGS+=("$arg")
      ;;
    --step=*)
      APP_ARGS+=("$arg")
      ;;
    --open-setup|--open-logs)
      APP_ARGS+=("$arg")
      ;;
    --port=*)
      PORT_OVERRIDE="${arg#--port=}"
      ;;
    --data-dir=*)
      DATA_DIR_OVERRIDE="${arg#--data-dir=}"
      ;;
    -h|--help)
      sed -n '3,26p' "$0" | sed 's/^# \{0,1\}//'
      exit 0
      ;;
    *)
      echo "Unknown option: $arg (use --help for usage)" >&2
      exit 1
      ;;
  esac
done

mkdir -p "$BUILD_DIR"

# 1. Build homestead-hub (debug) if needed (skipped in --mock mode unless --with-hub)
if [[ "$BUILD_HUB" == true ]] || { [[ "$MOCK_MODE" == false ]] && [[ ! -x "$HUB_DEBUG_BIN" ]]; }; then
  echo "▸ Building homestead-hub (debug)…"
  cargo build -p homestead-hub --manifest-path "$REPO_ROOT/Cargo.toml"
fi

# 2. Incremental Swift debug build
echo "▸ Building Homestead (debug)…"
swift build --package-path "$SCRIPT_DIR"
SWIFT_BIN="$SCRIPT_DIR/.build/debug/Homestead"

# 3. Cached AppIcon.icns
if [[ ! -f "$ICON_CACHE" || "$ICON_SCRIPT" -nt "$ICON_CACHE" ]]; then
  echo "▸ Generating cached AppIcon.icns…"
  rm -rf "$ICONSET_DIR"
  swift "$ICON_SCRIPT" "$ICONSET_DIR"
  iconutil -c icns "$ICONSET_DIR" -o "$ICON_CACHE"
  rm -rf "$ICONSET_DIR"
fi

# 4. Assemble debug .app bundle in place (fast copy, no full wipe needed)
mkdir -p "$APP_DIR/Contents/MacOS" "$APP_DIR/Contents/Helpers" "$APP_DIR/Contents/Resources"
cp "$SWIFT_BIN" "$APP_DIR/Contents/MacOS/Homestead"
if [[ -x "$HUB_DEBUG_BIN" ]]; then
  cp "$HUB_DEBUG_BIN" "$APP_DIR/Contents/Helpers/homestead-hub"
fi
cp "$ICON_CACHE" "$APP_DIR/Contents/Resources/AppIcon.icns"
cp "$PLIST_SRC" "$APP_DIR/Contents/Info.plist"

# Ad-hoc sign with stable identifier so macOS TCC permissions don't churn across rebuilds
if command -v codesign >/dev/null 2>&1; then
  if [[ "$CODESIGN_IDENTITY" == "-" ]]; then
    codesign --force --deep --sign - --identifier dev.myhomestead.homestead2 "$APP_DIR" >/dev/null 2>&1
  else
    codesign --force --deep --sign "$CODESIGN_IDENTITY" "$APP_DIR" >/dev/null 2>&1
  fi
fi

echo "✓ Built $APP_DIR"

if [[ "$SHOULD_RUN" == false ]]; then
  exit 0
fi

# Configure isolated / fresh dev environment
if [[ "$FRESH" == true ]]; then
  DATA_DIR_OVERRIDE="${DATA_DIR_OVERRIDE:-/tmp/homestead-dev-fresh}"
  PORT_OVERRIDE="${PORT_OVERRIDE:-18787}"
  rm -rf "$DATA_DIR_OVERRIDE"
  mkdir -p "$DATA_DIR_OVERRIDE"
  APP_ARGS+=("--open-setup")
elif [[ "$ISOLATED" == true ]]; then
  DATA_DIR_OVERRIDE="${DATA_DIR_OVERRIDE:-/tmp/homestead-dev}"
  PORT_OVERRIDE="${PORT_OVERRIDE:-18787}"
  mkdir -p "$DATA_DIR_OVERRIDE"
fi

# Stop any running dev instance cleanly
pkill -f "$APP_DIR/Contents/MacOS/Homestead" >/dev/null 2>&1 || true

OPEN_CMD=(open -n)
if [[ -n "$DATA_DIR_OVERRIDE" ]]; then
  OPEN_CMD+=(--env "HOMESTEAD_DATA_DIR=$DATA_DIR_OVERRIDE")
  echo "  Data dir: $DATA_DIR_OVERRIDE"
fi
if [[ -n "$PORT_OVERRIDE" ]]; then
  OPEN_CMD+=(--env "HOMESTEAD_PORT=$PORT_OVERRIDE")
  echo "  Port:     $PORT_OVERRIDE"
fi
OPEN_CMD+=("$APP_DIR")
if [[ "${#APP_ARGS[@]}" -gt 0 ]]; then
  echo "  Flags:    ${APP_ARGS[*]}"
  OPEN_CMD+=(--args "${APP_ARGS[@]}")
fi

echo "▸ Launching Homestead-Dev.app…"
"${OPEN_CMD[@]}"
