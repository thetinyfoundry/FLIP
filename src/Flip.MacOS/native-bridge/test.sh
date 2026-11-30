#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
TMP_DIR="$(mktemp -d)"
trap 'rm -rf "$TMP_DIR"' EXIT

TEST_BIN="$TMP_DIR/flip-macos-bridge-tests"
SDK_PATH="$(xcrun --show-sdk-path)"
ARCH="$(uname -m)"

/usr/bin/swiftc \
  -Onone \
  -warnings-as-errors \
  -target "${ARCH}-apple-macosx15.0" \
  -swift-version 5 \
  -sdk "$SDK_PATH" \
  -framework Foundation \
  -framework AppKit \
  -framework CoreGraphics \
  -framework CoreImage \
  -framework CoreText \
  -framework CoreML \
  -framework Quartz \
  -framework ApplicationServices \
  -framework PDFKit \
  -framework Vision \
  -framework AVFoundation \
  -framework QuickLookThumbnailing \
  -framework UniformTypeIdentifiers \
  -framework ImageIO \
  -framework AudioToolbox \
  -framework IOKit \
  -framework Carbon \
  "$ROOT_DIR/Sources/Common.swift" \
  "$ROOT_DIR/Sources/Aura.swift" \
  "$ROOT_DIR/Sources/FinderBridge.swift" \
  "$ROOT_DIR/Sources/MediaAndDocs.swift" \
  "$ROOT_DIR/Sources/Monitor.swift" \
  "$ROOT_DIR/Tests/BridgeUnitTests.swift" \
  -o "$TEST_BIN"

"$TEST_BIN"
