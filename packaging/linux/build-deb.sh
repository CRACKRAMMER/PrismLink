#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "$0")/../.." && pwd)"
VERSION="${PRISMLINK_VERSION:-0.1.0}"
ARCH="$(dpkg --print-architecture 2>/dev/null || echo amd64)"
STAGE="$ROOT_DIR/target/deb/prismlink_${VERSION}_${ARCH}"

echo "[1/3] Building Lite Web assets & release binaries..."
(cd "$ROOT_DIR/apps/web" && npm ci --no-audit --no-fund && npm run build)
(cd "$ROOT_DIR" && cargo build --release --bin prismlink-host --bin prismlink-client)

echo "[2/3] Staging Debian package tree..."
rm -rf "$STAGE"
mkdir -p "$STAGE/DEBIAN" \
  "$STAGE/usr/bin" \
  "$STAGE/usr/share/applications" \
  "$STAGE/usr/lib/systemd/user" \
  "$STAGE/usr/lib/udev/rules.d"

install -Dm755 "$ROOT_DIR/target/release/prismlink-host" "$STAGE/usr/bin/prismlink-host"
install -Dm755 "$ROOT_DIR/target/release/prismlink-client" "$STAGE/usr/bin/prismlink-client"
install -Dm644 "$ROOT_DIR/packaging/linux/org.prismlink.Host.desktop" \
  "$STAGE/usr/share/applications/org.prismlink.Host.desktop"
install -Dm644 "$ROOT_DIR/packaging/linux/prismlink-host.service" \
  "$STAGE/usr/lib/systemd/user/prismlink-host.service"
install -Dm644 "$ROOT_DIR/packaging/linux/99-prismlink-uinput.rules" \
  "$STAGE/usr/lib/udev/rules.d/99-prismlink-uinput.rules"

cat >"$STAGE/DEBIAN/control" <<EOF
Package: prismlink
Version: ${VERSION}
Section: net
Priority: optional
Architecture: ${ARCH}
Depends: libpipewire-0.3-0t64 | libpipewire-0.3-0, libopus0, libva2, libavcodec-extra | libavcodec61 | libavcodec60, libvulkan1
Maintainer: PrismLink Contributors <dev@prismlink.org>
Description: Cross-platform competitive low-latency remote desktop & game streaming
 PrismLink provides GPU zero-copy Wayland streaming, multi-channel Opus audio,
 WebRTC AEC3 voice uplink, anti-loop lazy clipboard, and built-in str0m WebRTC.
EOF

echo "[3/3] Packing .deb..."
dpkg-deb --build --root-owner-group "$STAGE"
echo "Created ${STAGE}.deb"
