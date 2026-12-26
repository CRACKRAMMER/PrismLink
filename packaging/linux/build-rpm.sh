#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "$0")/../.." && pwd)"
RAW_VERSION="${PRISMLINK_VERSION:-0.1.0}"
CLEAN_VERSION="${RAW_VERSION#v}"
# Keep the prerelease in Version. Release only tracks packaging revisions.
BASE_VERSION="${CLEAN_VERSION//-/\~}"
RPM_RELEASE="${PRISMLINK_RPM_RELEASE:-1}"

ARCH="$(rpm --eval '%{_target_cpu}' 2>/dev/null || uname -m)"
OUT_DIR="${PRISMLINK_OUT_DIR:-$ROOT_DIR/releases}"
OUT_RPM="${PRISMLINK_RPM_OUT:-$OUT_DIR/prismlink-${BASE_VERSION}-${RPM_RELEASE}.${ARCH}.rpm}"

if ! command -v rpmbuild >/dev/null 2>&1; then
  echo "Error: rpmbuild not found in PATH" >&2
  exit 1
fi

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

STAGE_TMP="$(mktemp -d)"
cleanup() {
  rm -rf "$STAGE_TMP"
}
trap cleanup EXIT

TOPDIR="$STAGE_TMP/rpmbuild"
PREBUILT="$STAGE_TMP/prebuilt"
mkdir -p "$TOPDIR"/{BUILD,BUILDROOT,RPMS,SOURCES,SPECS,SRPMS} \
  "$PREBUILT/bin" \
  "$PREBUILT/packaging/linux" \
  "$PREBUILT/packaging/relay" \
  "$PREBUILT/icons"

install -Dm755 "$UNIFIED_BIN" "$PREBUILT/bin/prismlink"
install -Dm755 "$ROOT_DIR/target/release/prismlink-relay" "$PREBUILT/bin/prismlink-relay"
install -Dm644 "$ROOT_DIR/apps/desktop-launcher/src-tauri/icons/128x128.png" "$PREBUILT/icons/128x128.png"
install -Dm644 "$ROOT_DIR/apps/desktop-launcher/src-tauri/icons/icon.png" "$PREBUILT/icons/512x512.png"
install -Dm644 "$ROOT_DIR/apps/desktop-launcher/public/favicon.svg" "$PREBUILT/icons/com.crackrammer.prismlink.svg"
install -Dm644 "$ROOT_DIR/crates/client-desktop/assets/stream-window-icon-128.png" "$PREBUILT/icons/stream-128x128.png"
install -Dm644 "$ROOT_DIR/crates/client-desktop/assets/stream-window-icon-512.png" "$PREBUILT/icons/stream-512x512.png"
install -Dm644 "$ROOT_DIR/crates/client-desktop/assets/stream-window-icon.svg" "$PREBUILT/icons/com.crackrammer.prismlink.stream.svg"
install -Dm644 "$ROOT_DIR/packaging/linux/com.crackrammer.prismlink.desktop" "$PREBUILT/packaging/linux/com.crackrammer.prismlink.desktop"
install -Dm644 "$ROOT_DIR/packaging/linux/com.crackrammer.prismlink.stream.desktop" "$PREBUILT/packaging/linux/com.crackrammer.prismlink.stream.desktop"
install -Dm644 "$ROOT_DIR/packaging/linux/prismlink.service" "$PREBUILT/packaging/linux/prismlink.service"
install -Dm644 "$ROOT_DIR/packaging/linux/prismlink-daemon.service" "$PREBUILT/packaging/linux/prismlink-daemon.service"
install -Dm644 "$ROOT_DIR/packaging/linux/prismlink-greeter.service" "$PREBUILT/packaging/linux/prismlink-greeter.service"
install -Dm644 "$ROOT_DIR/packaging/linux/50-prismlink-unlock.rules" "$PREBUILT/packaging/linux/50-prismlink-unlock.rules"
install -Dm755 "$ROOT_DIR/packaging/linux/setup-sddm-unattended.sh" "$PREBUILT/packaging/linux/setup-sddm-unattended.sh"
install -Dm644 "$ROOT_DIR/packaging/relay/prismlink-relay.service" "$PREBUILT/packaging/relay/prismlink-relay.service"
install -Dm644 "$ROOT_DIR/packaging/linux/99-prismlink-uinput.rules" "$PREBUILT/packaging/linux/99-prismlink-uinput.rules"
install -Dm644 "$ROOT_DIR/packaging/linux/99-prismlink.conf" "$PREBUILT/packaging/linux/99-prismlink.conf"

echo "[2/3] Building .rpm via rpmbuild (${BASE_VERSION}-${RPM_RELEASE})..."
rpmbuild -bb \
  --define "_topdir $TOPDIR" \
  --define "pkg_version $BASE_VERSION" \
  --define "pkg_release $RPM_RELEASE" \
  --define "prebuilt_dir $PREBUILT" \
  "$ROOT_DIR/packaging/linux/prismlink.spec"

BUILT_RPM="$(find "$TOPDIR/RPMS" -type f -name '*.rpm' | head -n 1)"
if [ -z "$BUILT_RPM" ] || [ ! -f "$BUILT_RPM" ]; then
  echo "Error: No .rpm produced under $TOPDIR/RPMS" >&2
  exit 1
fi

echo "[3/3] Copying RPM -> $OUT_RPM..."
mkdir -p "$(dirname "$OUT_RPM")"
TMP_OUT="${OUT_RPM}.tmp.$$"
cp "$BUILT_RPM" "$TMP_OUT"
mv -f "$TMP_OUT" "$OUT_RPM"
echo "Created $OUT_RPM"
