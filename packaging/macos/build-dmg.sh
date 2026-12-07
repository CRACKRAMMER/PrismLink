#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "$0")/../.." && pwd)"
VERSION="${PRISMLINK_VERSION:-0.1.0}"
VERSION="${VERSION#v}"
RAW_ARCH="${PRISMLINK_ARCH:-$(uname -m)}"
case "$RAW_ARCH" in
  arm64|aarch64)
    ARCH="arm64"
    ;;
  x86_64|amd64|x64)
    ARCH="x64"
    ;;
  *)
    ARCH="$RAW_ARCH"
    ;;
esac
OUT_DIR="${PRISMLINK_OUT_DIR:-$ROOT_DIR/releases}"
STAGE_BUILD="$ROOT_DIR/target/macos"
APP_DIR="$STAGE_BUILD/PrismLink.app"
HAL_DIR="$STAGE_BUILD/PrismLinkVirtualMic.driver"
if [ -n "${PRISMLINK_DMG_OUT:-}" ]; then
  OUT_DMG="$PRISMLINK_DMG_OUT"
elif [ "${PRISMLINK_CANONICAL_NAMES:-0}" = "1" ]; then
  OUT_DMG="$OUT_DIR/prismlink-macos-${ARCH}.dmg"
else
  OUT_DMG="$OUT_DIR/prismlink-v${VERSION}-macos-${ARCH}.dmg"
fi

if [ "${PRISMLINK_SKIP_BUILD:-0}" != "1" ]; then
  echo "[1/4] Building Web + Desktop UI assets & unified macOS binary..."
  (cd "$ROOT_DIR" && pnpm install --frozen-lockfile && pnpm --filter @prismlink/web build && pnpm --filter @prismlink/desktop-launcher build)
  (cd "$ROOT_DIR" && cargo build --release --locked --bin prismlink-relay)
  (cd "$ROOT_DIR" && cargo build --release --locked --manifest-path apps/desktop-launcher/src-tauri/Cargo.toml --bin prismlink)
else
  echo "[1/4] Reusing prebuilt macOS release binaries (PRISMLINK_SKIP_BUILD=1)..."
fi

UNIFIED_BIN="$ROOT_DIR/apps/desktop-launcher/src-tauri/target/release/prismlink"
if [ ! -f "$UNIFIED_BIN" ] && [ -f "$ROOT_DIR/target/release/prismlink" ]; then
  UNIFIED_BIN="$ROOT_DIR/target/release/prismlink"
fi

echo "[2/4] Assembling PrismLink.app bundle..."
rm -rf "$APP_DIR" "$HAL_DIR"
mkdir -p "$APP_DIR/Contents/MacOS" "$APP_DIR/Contents/Resources"
cp "$ROOT_DIR/packaging/macos/Info.plist" "$APP_DIR/Contents/Info.plist"
ICON_ICNS="$ROOT_DIR/apps/desktop-launcher/src-tauri/icons/icon.icns"
if [ ! -f "$ICON_ICNS" ]; then
  echo "Error: missing macOS app icon bundle at $ICON_ICNS" >&2
  exit 1
fi
cp "$ICON_ICNS" "$APP_DIR/Contents/Resources/PrismLink.icns"
cp "$UNIFIED_BIN" "$APP_DIR/Contents/MacOS/prismlink"
cp "$ROOT_DIR/target/release/prismlink-relay" "$APP_DIR/Contents/MacOS/prismlink-relay"
if command -v /usr/libexec/PlistBuddy >/dev/null 2>&1; then
  /usr/libexec/PlistBuddy -c "Set :CFBundleShortVersionString ${VERSION}" "$APP_DIR/Contents/Info.plist" || true
  /usr/libexec/PlistBuddy -c "Set :CFBundleExecutable prismlink" "$APP_DIR/Contents/Info.plist" || true
fi

echo "[3/4] Building CoreAudio user-space AudioServerPlugIn virtual mic driver..."
mkdir -p "$HAL_DIR/Contents/MacOS"
cp "$ROOT_DIR/packaging/macos/PrismLinkAudioPlugin/Info.plist" "$HAL_DIR/Contents/Info.plist"
clang -bundle -O3 -Wall -Wextra -Werror -framework CoreAudio -framework CoreFoundation \
  "$ROOT_DIR/packaging/macos/PrismLinkAudioPlugin/PrismLinkAudioPlugin.c" \
  -o "$HAL_DIR/Contents/MacOS/PrismLinkVirtualMic"

ENTITLEMENTS="$ROOT_DIR/packaging/macos/entitlements.plist"
if [ -n "${APPLE_SIGNING_IDENTITY:-}" ] && [ "${APPLE_SIGNING_IDENTITY}" != "-" ]; then
  echo "Signing macOS bundles with Developer ID: ${APPLE_SIGNING_IDENTITY}..."
  codesign --force --options runtime --timestamp --identifier com.crackrammer.prismlink.virtualmic --sign "$APPLE_SIGNING_IDENTITY" "$HAL_DIR/Contents/MacOS/PrismLinkVirtualMic"
  codesign --force --options runtime --timestamp --identifier com.crackrammer.prismlink.virtualmic --sign "$APPLE_SIGNING_IDENTITY" "$HAL_DIR"
  codesign --force --options runtime --timestamp --identifier com.crackrammer.prismlink.relay --sign "$APPLE_SIGNING_IDENTITY" "$APP_DIR/Contents/MacOS/prismlink-relay"
  codesign --force --options runtime --timestamp --entitlements "$ENTITLEMENTS" --identifier com.crackrammer.prismlink --sign "$APPLE_SIGNING_IDENTITY" "$APP_DIR/Contents/MacOS/prismlink"
  codesign --force --options runtime --timestamp --entitlements "$ENTITLEMENTS" --identifier com.crackrammer.prismlink --sign "$APPLE_SIGNING_IDENTITY" "$APP_DIR"
else
  echo "APPLE_SIGNING_IDENTITY not set (or '-'); falling back to ad-hoc codesign..."
  codesign --force --identifier com.crackrammer.prismlink.virtualmic --sign - "$HAL_DIR/Contents/MacOS/PrismLinkVirtualMic"
  codesign --force --identifier com.crackrammer.prismlink.virtualmic --sign - "$HAL_DIR"
  codesign --force --identifier com.crackrammer.prismlink.relay --sign - "$APP_DIR/Contents/MacOS/prismlink-relay"
  codesign --force --identifier com.crackrammer.prismlink --sign - "$APP_DIR/Contents/MacOS/prismlink"
  codesign --force --identifier com.crackrammer.prismlink --sign - "$APP_DIR"
fi

echo "[4/4] Creating ${OUT_DMG}..."
STAGE="$STAGE_BUILD/dmg-stage"
rm -rf "$STAGE"
mkdir -p "$STAGE" "$(dirname "$OUT_DMG")"
cp -R "$APP_DIR" "$STAGE/"
cp -R "$HAL_DIR" "$STAGE/"
cp "$ROOT_DIR/packaging/macos/install-hal-plugin.sh" "$STAGE/"
chmod 0755 "$STAGE/install-hal-plugin.sh"
hdiutil create -volname "PrismLink ${VERSION}" -srcfolder "$STAGE" -ov -format UDZO "$OUT_DMG"
echo "Created $OUT_DMG"
