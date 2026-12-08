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
SIGN_MODE="${APPLE_SIGNING_MODE:-auto}"
SIGN_ID="${APPLE_SIGNING_IDENTITY:-}"
KEYCHAIN_ARGS=()
if [ -n "${APPLE_SIGNING_KEYCHAIN:-}" ]; then
  KEYCHAIN_ARGS=(--keychain "$APPLE_SIGNING_KEYCHAIN")
fi

if [ "$SIGN_MODE" = "auto" ]; then
  if [ -z "$SIGN_ID" ] || [ "$SIGN_ID" = "-" ]; then
    SIGN_MODE="ad-hoc"
  elif [[ "$SIGN_ID" == "Developer ID Application:"* ]] || [[ "$SIGN_ID" == "Apple Distribution:"* ]]; then
    SIGN_MODE="developer-id"
  else
    SIGN_MODE="self-signed"
  fi
fi

if [ "$SIGN_MODE" = "developer-id" ]; then
  echo "Signing macOS bundles with Developer ID: ${SIGN_ID}..."
  codesign --force ${KEYCHAIN_ARGS[@]+"${KEYCHAIN_ARGS[@]}"} --options runtime --timestamp --identifier com.crackrammer.prismlink.virtualmic --sign "$SIGN_ID" "$HAL_DIR/Contents/MacOS/PrismLinkVirtualMic"
  codesign --force ${KEYCHAIN_ARGS[@]+"${KEYCHAIN_ARGS[@]}"} --options runtime --timestamp --identifier com.crackrammer.prismlink.virtualmic --sign "$SIGN_ID" "$HAL_DIR"
  codesign --force ${KEYCHAIN_ARGS[@]+"${KEYCHAIN_ARGS[@]}"} --options runtime --timestamp --identifier com.crackrammer.prismlink.relay --sign "$SIGN_ID" "$APP_DIR/Contents/MacOS/prismlink-relay"
  codesign --force ${KEYCHAIN_ARGS[@]+"${KEYCHAIN_ARGS[@]}"} --options runtime --timestamp --entitlements "$ENTITLEMENTS" --identifier com.crackrammer.prismlink --sign "$SIGN_ID" "$APP_DIR/Contents/MacOS/prismlink"
  codesign --force ${KEYCHAIN_ARGS[@]+"${KEYCHAIN_ARGS[@]}"} --options runtime --timestamp --entitlements "$ENTITLEMENTS" --identifier com.crackrammer.prismlink --sign "$SIGN_ID" "$APP_DIR"
elif [ "$SIGN_MODE" = "self-signed" ]; then
  CERT_SHA1="${APPLE_SIGNING_CERT_SHA1:-}"
  if [ -z "$CERT_SHA1" ] && command -v security >/dev/null 2>&1; then
    if [ -n "${APPLE_SIGNING_KEYCHAIN:-}" ]; then
      CERT_SHA1="$(security find-certificate -c "$SIGN_ID" -a -Z "$APPLE_SIGNING_KEYCHAIN" 2>/dev/null | awk '/SHA-1 hash:/ {print $3; exit}')"
    else
      CERT_SHA1="$(security find-certificate -c "$SIGN_ID" -a -Z 2>/dev/null | awk '/SHA-1 hash:/ {print $3; exit}')"
    fi
  fi
  CERT_SHA1_LOWER="$(printf '%s' "$CERT_SHA1" | tr '[:upper:]' '[:lower:]')"
  if ! [[ "$CERT_SHA1_LOWER" =~ ^[0-9a-f]{40}$ ]]; then
    echo "Error: self-signed mode requires a valid 40-hex SHA-1 certificate fingerprint (got '$CERT_SHA1')." >&2
    exit 1
  fi
  echo "Signing macOS bundles with persistent self-signed certificate (SHA-1: ${CERT_SHA1_LOWER})..."
  # Explicitly pin Designated Requirement to bundle identifier + stable certificate root hash so
  # macOS TCC (Accessibility / Screen Recording / Microphone) persists across upgrades and reinstalls
  # without requiring a paid Developer ID or importing the cert into users' Keychains.
  sign_self() {
    local ident="$1"
    local target="$2"
    local with_ent="${3:-0}"
    local dr="designated => identifier \"${ident}\" and certificate root = H\"${CERT_SHA1_LOWER}\""
    if [ "$with_ent" = "1" ]; then
      codesign --force ${KEYCHAIN_ARGS[@]+"${KEYCHAIN_ARGS[@]}"} --timestamp=none --entitlements "$ENTITLEMENTS" --identifier "$ident" -r="$dr" --sign "$SIGN_ID" "$target"
    else
      codesign --force ${KEYCHAIN_ARGS[@]+"${KEYCHAIN_ARGS[@]}"} --timestamp=none --identifier "$ident" -r="$dr" --sign "$SIGN_ID" "$target"
    fi
  }
  sign_self "com.crackrammer.prismlink.virtualmic" "$HAL_DIR/Contents/MacOS/PrismLinkVirtualMic" 0
  sign_self "com.crackrammer.prismlink.virtualmic" "$HAL_DIR" 0
  sign_self "com.crackrammer.prismlink.relay" "$APP_DIR/Contents/MacOS/prismlink-relay" 0
  sign_self "com.crackrammer.prismlink" "$APP_DIR/Contents/MacOS/prismlink" 1
  sign_self "com.crackrammer.prismlink" "$APP_DIR" 1
else
  echo "No signing certificate configured; falling back to ad-hoc codesign..."
  codesign --force --identifier com.crackrammer.prismlink.virtualmic --sign - "$HAL_DIR/Contents/MacOS/PrismLinkVirtualMic"
  codesign --force --identifier com.crackrammer.prismlink.virtualmic --sign - "$HAL_DIR"
  codesign --force --identifier com.crackrammer.prismlink.relay --sign - "$APP_DIR/Contents/MacOS/prismlink-relay"
  codesign --force --identifier com.crackrammer.prismlink --sign - "$APP_DIR/Contents/MacOS/prismlink"
  codesign --force --identifier com.crackrammer.prismlink --sign - "$APP_DIR"
fi

if [ "$SIGN_MODE" != "ad-hoc" ]; then
  echo "Verifying certificate-signed PrismLink.app Designated Requirement..."
  codesign --verify --deep --strict --verbose=2 "$APP_DIR"
  DR_OUT="$(codesign -d -r- "$APP_DIR" 2>&1)"
  echo "$DR_OUT"
  if printf '%s\n' "$DR_OUT" | grep -q 'cdhash H"'; then
    echo "Error: certificate-signed PrismLink.app unexpectedly fell back to volatile cdhash DR!" >&2
    exit 1
  fi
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
