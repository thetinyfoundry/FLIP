#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
APP_PATH="${1:-$ROOT_DIR/src-tauri/target/release/bundle/macos/FLIP.app}"

if [ ! -d "$APP_PATH" ]; then
  echo "Bundle not found: $APP_PATH" >&2
  exit 1
fi

MAIN_EXE="$APP_PATH/Contents/MacOS/flip"
PLIST="$APP_PATH/Contents/Info.plist"
BRIDGE_RES="$APP_PATH/Contents/Resources/flip-macos-bridge"
BRIDGE_UP="$APP_PATH/Contents/Resources/_up_/native-bridge/out/flip-macos-bridge"

test -x "$MAIN_EXE" || { echo "Missing main executable: $MAIN_EXE" >&2; exit 1; }
test -f "$PLIST" || { echo "Missing Info.plist: $PLIST" >&2; exit 1; }

if [ -x "$BRIDGE_RES" ]; then
  BRIDGE="$BRIDGE_RES"
elif [ -x "$BRIDGE_UP" ]; then
  BRIDGE="$BRIDGE_UP"
else
  echo "Missing executable flip-macos-bridge in $APP_PATH/Contents/Resources" >&2
  exit 1
fi

BUNDLE_ID="$(/usr/libexec/PlistBuddy -c 'Print :CFBundleIdentifier' "$PLIST")"
if [ "$BUNDLE_ID" != "com.thetinyfoundry.flip" ]; then
  echo "Unexpected CFBundleIdentifier: $BUNDLE_ID" >&2
  exit 1
fi

"$BRIDGE" ping >/dev/null
"$MAIN_EXE" --test-input

echo "Verified FLIP.app bundle cleanly: $APP_PATH"
