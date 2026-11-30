#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
REPO_ROOT="$(cd "$ROOT_DIR/../.." && pwd)"

echo "==> Building & testing Swift native bridge"
"$ROOT_DIR/native-bridge/build.sh"
"$ROOT_DIR/native-bridge/test.sh"

echo "==> Typechecking, testing & building frontend"
pnpm --dir "$ROOT_DIR" exec tsc --noEmit
pnpm --dir "$ROOT_DIR" run build
pnpm --dir "$ROOT_DIR" run test

echo "==> Running Rust clippy & tests"
cargo clippy --manifest-path "$ROOT_DIR/src-tauri/Cargo.toml" --all-targets -- -D warnings
cargo test --manifest-path "$ROOT_DIR/src-tauri/Cargo.toml"

echo "==> Packaging macOS .app via Tauri"
pnpm --dir "$ROOT_DIR" tauri build --bundles app "$@"

BUNDLE_DIR="$ROOT_DIR/src-tauri/target/release/bundle"
APP_PATH="$(find "$BUNDLE_DIR/macos" -maxdepth 1 -name '*.app' 2>/dev/null | head -n 1 || true)"

if [ -n "$APP_PATH" ]; then
  if [ -z "${APPLE_SIGNING_IDENTITY:-}" ] || [ "${APPLE_SIGNING_IDENTITY:-}" = "-" ]; then
    echo "==> Applying deep ad-hoc signature to $APP_PATH"
    BRIDGE_IN_APP="$APP_PATH/Contents/Resources/flip-macos-bridge"
    [ -f "$BRIDGE_IN_APP" ] && codesign --force --sign - "$BRIDGE_IN_APP"
    codesign --force --deep --sign - "$APP_PATH"
  fi
  "$ROOT_DIR/packaging/verify-bundle.sh" "$APP_PATH"
fi

echo "==> Packaging signed .dmg"
mkdir -p "$BUNDLE_DIR/dmg"
DMG_ARCH="$(uname -m)"
[ "$DMG_ARCH" = "arm64" ] && DMG_ARCH="aarch64"
DMG_PATH="$BUNDLE_DIR/dmg/FLIP_1.0.1_${DMG_ARCH}.dmg"
rm -f "$DMG_PATH" "${DMG_PATH}.sha256"
if [ -n "$APP_PATH" ]; then
  STAGING_DIR="$(mktemp -d)"
  trap 'rm -rf "$STAGING_DIR"' EXIT
  cp -R "$APP_PATH" "$STAGING_DIR/FLIP.app"
  ln -s /Applications "$STAGING_DIR/Applications"
  hdiutil create -volname "FLIP" -srcfolder "$STAGING_DIR" -ov -format UDZO "$DMG_PATH" >/dev/null
fi

if [ -n "$DMG_PATH" ] && [ -f "$DMG_PATH" ]; then
  shasum -a 256 "$DMG_PATH" > "${DMG_PATH}.sha256"
  echo "DMG ready: $DMG_PATH"
  echo "SHA256: $(cat "${DMG_PATH}.sha256")"
fi

echo "Done (repo root: $REPO_ROOT)"
