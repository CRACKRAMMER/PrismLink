#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "$0")/../.." && pwd)"
VERSION="${PRISMLINK_VERSION:-0.1.0}"
ARCH="$(dpkg --print-architecture 2>/dev/null || echo amd64)"
OUT_DIR="${PRISMLINK_OUT_DIR:-$ROOT_DIR/releases}"
STAGE="$ROOT_DIR/target/deb/prismlink_${VERSION}_${ARCH}"
OUT_DEB="${PRISMLINK_DEB_OUT:-$OUT_DIR/prismlink_${VERSION}_${ARCH}.deb}"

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

echo "[2/3] Staging Debian package tree..."
rm -rf "$STAGE"
mkdir -p "$STAGE/DEBIAN" \
  "$STAGE/usr/bin" \
  "$STAGE/usr/share/applications" \
  "$STAGE/usr/share/icons/hicolor/128x128/apps" \
  "$STAGE/usr/share/polkit-1/rules.d" \
  "$STAGE/usr/share/prismlink" \
  "$STAGE/usr/lib/systemd/user" \
  "$STAGE/usr/lib/systemd/system" \
  "$STAGE/usr/lib/udev/rules.d" \
  "$STAGE/usr/lib/sysctl.d"

install -Dm755 "$UNIFIED_BIN" "$STAGE/usr/bin/prismlink"
install -Dm755 "$ROOT_DIR/target/release/prismlink-relay" "$STAGE/usr/bin/prismlink-relay"
install -Dm644 "$ROOT_DIR/packaging/linux/com.crackrammer.prismlink.desktop" \
  "$STAGE/usr/share/applications/com.crackrammer.prismlink.desktop"
install -Dm644 "$ROOT_DIR/packaging/linux/prismlink.service" \
  "$STAGE/usr/lib/systemd/user/prismlink.service"
install -Dm644 "$ROOT_DIR/packaging/linux/prismlink-greeter.service" \
  "$STAGE/usr/lib/systemd/system/prismlink-greeter.service"
install -Dm644 "$ROOT_DIR/packaging/linux/50-prismlink-unlock.rules" \
  "$STAGE/usr/share/polkit-1/rules.d/50-prismlink-unlock.rules"
install -Dm755 "$ROOT_DIR/packaging/linux/setup-sddm-unattended.sh" \
  "$STAGE/usr/share/prismlink/setup-sddm-unattended.sh"
install -Dm644 "$ROOT_DIR/packaging/relay/prismlink-relay.service" \
  "$STAGE/usr/lib/systemd/system/prismlink-relay.service"
install -Dm644 "$ROOT_DIR/packaging/linux/99-prismlink-uinput.rules" \
  "$STAGE/usr/lib/udev/rules.d/99-prismlink-uinput.rules"
install -Dm644 "$ROOT_DIR/packaging/linux/99-prismlink.conf" \
  "$STAGE/usr/lib/sysctl.d/99-prismlink.conf"
if [ -f "$ROOT_DIR/apps/desktop-launcher/src-tauri/icons/128x128.png" ]; then
  install -Dm644 "$ROOT_DIR/apps/desktop-launcher/src-tauri/icons/128x128.png" \
    "$STAGE/usr/share/icons/hicolor/128x128/apps/com.crackrammer.prismlink.png"
fi
if [ -f "$ROOT_DIR/apps/desktop-launcher/src-tauri/icons/icon.png" ]; then
  install -Dm644 "$ROOT_DIR/apps/desktop-launcher/src-tauri/icons/icon.png" \
    "$STAGE/usr/share/icons/hicolor/512x512/apps/com.crackrammer.prismlink.png"
fi
if [ -f "$ROOT_DIR/apps/desktop-launcher/public/favicon.svg" ]; then
  install -Dm644 "$ROOT_DIR/apps/desktop-launcher/public/favicon.svg" \
    "$STAGE/usr/share/icons/hicolor/scalable/apps/com.crackrammer.prismlink.svg"
fi

cat >"$STAGE/DEBIAN/control" <<EOF
Package: prismlink
Version: ${VERSION}
Section: net
Priority: optional
Architecture: ${ARCH}
Depends: libpipewire-0.3-0t64 | libpipewire-0.3-0, libopus0, libva2, libavcodec-extra | libavcodec61 | libavcodec60, libavformat61 | libavformat60, libvulkan1
Maintainer: PrismLink Contributors <dev@prismlink.org>
Description: Unified cross-platform competitive low-latency remote desktop & game streaming
 PrismLink provides GPU zero-copy Wayland streaming, multi-channel Opus audio,
 WebRTC AEC3 voice uplink, anti-loop lazy clipboard, zero-knowledge relay, and built-in str0m WebRTC.
EOF

cat >"$STAGE/DEBIAN/postinst" <<'EOF'
#!/bin/sh
set -e
if command -v udevadm >/dev/null 2>&1; then
  udevadm control --reload-rules || true
  udevadm trigger /dev/uinput /dev/uhid || true
fi
if command -v sysctl >/dev/null 2>&1; then
  sysctl -p /usr/lib/sysctl.d/99-prismlink.conf >/dev/null 2>&1 || true
fi
exit 0
EOF
chmod 0755 "$STAGE/DEBIAN/postinst"

echo "[3/3] Packing .deb -> $OUT_DEB..."
mkdir -p "$OUT_DIR"
dpkg-deb --build --root-owner-group "$STAGE" "$OUT_DEB"
echo "Created $OUT_DEB"
