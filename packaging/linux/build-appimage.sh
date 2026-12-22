#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "$0")/../.." && pwd)"
VERSION="${PRISMLINK_VERSION:-0.1.0}"
ARCH="${ARCH:-$(uname -m)}"
OUT_DIR="${PRISMLINK_OUT_DIR:-$ROOT_DIR/releases}"
APPDIR="$ROOT_DIR/target/appimage/PrismLink.AppDir"
OUT="${PRISMLINK_APPIMAGE_OUT:-$OUT_DIR/PrismLink-${VERSION}-linux-${ARCH}.AppImage}"
CACHE_DIR="${XDG_CACHE_HOME:-$HOME/.cache}/tauri"

PLUGIN_EXTRACT_DIR=""
VERIFY_DIR=""
TMP_OUT=""
cleanup() {
  if [ -n "$TMP_OUT" ]; then
    rm -f "$TMP_OUT"
  fi
  if [ -n "$PLUGIN_EXTRACT_DIR" ] && [ -d "$PLUGIN_EXTRACT_DIR" ]; then
    rm -rf "$PLUGIN_EXTRACT_DIR"
  fi
  if [ -n "$VERIFY_DIR" ] && [ -d "$VERIFY_DIR" ]; then
    rm -rf "$VERIFY_DIR"
  fi
}
trap cleanup EXIT

resolve_runtime_file() {
  local cand="${LDAI_RUNTIME_FILE:-}"
  if [ -n "$cand" ] && [ -f "$cand" ] && [ "$(wc -c < "$cand")" -gt 100000 ]; then
    printf '%s\n' "$cand"
    return 0
  fi
  cand="$CACHE_DIR/runtime-${ARCH}"
  if [ -f "$cand" ] && [ "$(wc -c < "$cand")" -gt 100000 ]; then
    printf '%s\n' "$cand"
    return 0
  fi
  return 1
}

resolve_appimagetool() {
  if APPIMAGETOOL_BIN="$(command -v appimagetool)"; then
    return 0
  fi
  local cached_tool="$CACHE_DIR/appimagetool-${ARCH}.AppImage"
  if [ -x "$cached_tool" ]; then
    APPIMAGETOOL_BIN="$cached_tool"
    return 0
  fi
  local plugin_appimage="$CACHE_DIR/linuxdeploy-plugin-appimage.AppImage"
  if [ -x "$plugin_appimage" ]; then
    PLUGIN_EXTRACT_DIR="$(mktemp -d)" || return 1
    (cd "$PLUGIN_EXTRACT_DIR" && APPIMAGE_EXTRACT_AND_RUN=1 "$plugin_appimage" --appimage-extract >/dev/null) || return 1
    local extracted="$PLUGIN_EXTRACT_DIR/squashfs-root/usr/bin/appimagetool"
    if [ -x "$extracted" ]; then
      APPIMAGETOOL_BIN="$extracted"
      return 0
    fi
  fi
  return 1
}

if [ "${PRISMLINK_SKIP_BUILD:-0}" != "1" ]; then
  echo "[1/3] Building Web + Desktop UI assets & unified prismlink binary..."
  (cd "$ROOT_DIR" && pnpm install --frozen-lockfile && pnpm --filter @prismlink/web build && pnpm --filter @prismlink/desktop-launcher build)
  (cd "$ROOT_DIR" && cargo build --release --locked --bin prismlink-relay)
  (cd "$ROOT_DIR" && cargo build --release --locked --manifest-path apps/desktop-launcher/src-tauri/Cargo.toml --bin prismlink)
else
  echo "[1/3] Reusing prebuilt release binaries (PRISMLINK_SKIP_BUILD=1)..."
fi

UNIFIED_BIN="$ROOT_DIR/apps/desktop-launcher/src-tauri/target/release/prismlink"
if [ ! -f "$UNIFIED_BIN" ] && [ -f "$ROOT_DIR/target/release/prismlink" ]; then
  UNIFIED_BIN="$ROOT_DIR/target/release/prismlink"
fi

echo "[2/3] Assembling AppDir..."
rm -rf "$APPDIR"
mkdir -p "$APPDIR/usr/bin" "$APPDIR/usr/share/applications" \
  "$APPDIR/usr/share/icons/hicolor/128x128/apps" \
  "$APPDIR/usr/share/icons/hicolor/512x512/apps" \
  "$APPDIR/usr/share/icons/hicolor/scalable/apps"
install -Dm755 "$UNIFIED_BIN" "$APPDIR/usr/bin/prismlink"
install -Dm755 "$ROOT_DIR/target/release/prismlink-relay" "$APPDIR/usr/bin/prismlink-relay"

if [ -f "$ROOT_DIR/apps/desktop-launcher/src-tauri/icons/128x128.png" ]; then
  cp "$ROOT_DIR/apps/desktop-launcher/src-tauri/icons/128x128.png" "$APPDIR/prismlink.png"
  cp "$ROOT_DIR/apps/desktop-launcher/src-tauri/icons/128x128.png" "$APPDIR/.DirIcon"
  cp "$ROOT_DIR/apps/desktop-launcher/src-tauri/icons/128x128.png" \
    "$APPDIR/usr/share/icons/hicolor/128x128/apps/prismlink.png"
  cp "$ROOT_DIR/apps/desktop-launcher/src-tauri/icons/128x128.png" \
    "$APPDIR/usr/share/icons/hicolor/128x128/apps/com.crackrammer.prismlink.png"
fi
if [ -f "$ROOT_DIR/apps/desktop-launcher/src-tauri/icons/icon.png" ]; then
  cp "$ROOT_DIR/apps/desktop-launcher/src-tauri/icons/icon.png" \
    "$APPDIR/usr/share/icons/hicolor/512x512/apps/com.crackrammer.prismlink.png"
fi
if [ -f "$ROOT_DIR/apps/desktop-launcher/public/favicon.svg" ]; then
  cp "$ROOT_DIR/apps/desktop-launcher/public/favicon.svg" \
    "$APPDIR/usr/share/icons/hicolor/scalable/apps/com.crackrammer.prismlink.svg"
fi

if [ -f "$ROOT_DIR/crates/client-desktop/assets/stream-window-icon-128.png" ]; then
  cp "$ROOT_DIR/crates/client-desktop/assets/stream-window-icon-128.png" \
    "$APPDIR/usr/share/icons/hicolor/128x128/apps/com.crackrammer.prismlink.stream.png"
fi
if [ -f "$ROOT_DIR/crates/client-desktop/assets/stream-window-icon-512.png" ]; then
  cp "$ROOT_DIR/crates/client-desktop/assets/stream-window-icon-512.png" \
    "$APPDIR/usr/share/icons/hicolor/512x512/apps/com.crackrammer.prismlink.stream.png"
fi
if [ -f "$ROOT_DIR/crates/client-desktop/assets/stream-window-icon.svg" ]; then
  cp "$ROOT_DIR/crates/client-desktop/assets/stream-window-icon.svg" \
    "$APPDIR/usr/share/icons/hicolor/scalable/apps/com.crackrammer.prismlink.stream.svg"
fi

install -Dm644 "$ROOT_DIR/packaging/linux/com.crackrammer.prismlink.desktop" \
  "$APPDIR/usr/share/applications/com.crackrammer.prismlink.desktop"
install -Dm644 "$ROOT_DIR/packaging/linux/com.crackrammer.prismlink.stream.desktop" \
  "$APPDIR/usr/share/applications/com.crackrammer.prismlink.stream.desktop"

cat >"$APPDIR/com.crackrammer.prismlink.desktop" <<'EOF'
[Desktop Entry]
Type=Application
Name=PrismLink
Comment=Unified ultra-low-latency remote desktop and game streaming
Exec=AppRun
Icon=prismlink
Categories=Network;RemoteAccess;
StartupWMClass=com.crackrammer.prismlink
EOF

cat >"$APPDIR/AppRun" <<'EOF'
#!/bin/sh
HERE="$(dirname "$(readlink -f "$0")")"
export PATH="$HERE/usr/bin:$PATH"
exec "$HERE/usr/bin/prismlink" "$@"
EOF
chmod 0755 "$APPDIR/AppRun"

echo "[3/3] Packing AppImage -> $OUT..."
# Keep the extraction directory in this shell so the EXIT trap can remove it.
resolve_appimagetool || {
  echo "Error: neither appimagetool nor cached linuxdeploy-plugin-appimage.AppImage found in $CACHE_DIR" >&2
  exit 1
}

TOOL_ARGS=()
if RUNTIME_FILE="$(resolve_runtime_file)"; then
  echo "Using AppImage runtime: $RUNTIME_FILE"
  TOOL_ARGS+=(--runtime-file "$RUNTIME_FILE")
fi

mkdir -p "$(dirname "$OUT")"
TMP_OUT="$(realpath -m "${OUT}.tmp.$$")"
APPIMAGE_EXTRACT_AND_RUN=1 ARCH="$ARCH" "$APPIMAGETOOL_BIN" "${TOOL_ARGS[@]}" "$APPDIR" "$TMP_OUT"
chmod 0755 "$TMP_OUT"

echo "Verifying AppImage excludes libwayland-client.so* and bundles required binaries..."
VERIFY_DIR="$(mktemp -d)"
(cd "$VERIFY_DIR" && APPIMAGE_EXTRACT_AND_RUN=1 "$TMP_OUT" --appimage-extract >/dev/null)
if [ -d "$VERIFY_DIR/squashfs-root/usr/lib" ] && find "$VERIFY_DIR/squashfs-root/usr/lib" -name 'libwayland-client.so*' | grep -q .; then
  echo "Error: AppImage bundles host libwayland-client.so*" >&2
  exit 1
fi
for req_bin in prismlink prismlink-relay; do
  if [ ! -x "$VERIFY_DIR/squashfs-root/usr/bin/$req_bin" ]; then
    echo "Error: AppImage is missing usr/bin/$req_bin" >&2
    exit 1
  fi
done
mv -f "$TMP_OUT" "$OUT"
TMP_OUT=""
echo "Created $OUT"
