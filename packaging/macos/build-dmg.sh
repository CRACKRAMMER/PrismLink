#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "$0")/../.." && pwd)"
APP_DIR="$ROOT_DIR/target/macos/PrismLink.app"
HAL_DIR="$ROOT_DIR/target/macos/PrismLinkAudio.driver"

echo "[1/4] Building Lite Web frontend & macOS release binaries..."
(cd "$ROOT_DIR/apps/web" && npm ci --no-audit --no-fund && npm run build)
(cd "$ROOT_DIR" && cargo build --release --bin prismlink-host --bin prismlink-client)

echo "[2/4] Assembling PrismLink.app bundle..."
rm -rf "$APP_DIR" "$HAL_DIR"
mkdir -p "$APP_DIR/Contents/MacOS" "$APP_DIR/Contents/Resources"
cp "$ROOT_DIR/packaging/macos/Info.plist" "$APP_DIR/Contents/Info.plist"
cp "$ROOT_DIR/target/release/prismlink-client" "$APP_DIR/Contents/MacOS/prismlink-client"
cp "$ROOT_DIR/target/release/prismlink-host" "$APP_DIR/Contents/MacOS/prismlink-host"

echo "[3/4] Building CoreAudio user-space AudioServerPlugIn virtual mic driver..."
mkdir -p "$HAL_DIR/Contents/MacOS"
cp "$ROOT_DIR/packaging/macos/PrismLinkAudioPlugin/Info.plist" "$HAL_DIR/Contents/Info.plist"
clang -bundle -O3 -framework CoreAudio -framework CoreFoundation \
  "$ROOT_DIR/packaging/macos/PrismLinkAudioPlugin/PrismLinkAudioPlugin.c" \
  -o "$HAL_DIR/Contents/MacOS/PrismLinkAudioPlugin"

echo "[4/4] Creating PrismLink-0.1.0-macOS.dmg..."
STAGE="$ROOT_DIR/target/macos/dmg-stage"
rm -rf "$STAGE"
mkdir -p "$STAGE"
cp -R "$APP_DIR" "$STAGE/"
cp -R "$HAL_DIR" "$STAGE/"
hdiutil create -volname "PrismLink 0.1.0" -srcfolder "$STAGE" -ov -format UDZO \
  "$ROOT_DIR/target/macos/PrismLink-0.1.0-macOS.dmg"
echo "Created target/macos/PrismLink-0.1.0-macOS.dmg"
