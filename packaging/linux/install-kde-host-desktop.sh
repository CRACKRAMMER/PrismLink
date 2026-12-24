#!/usr/bin/env bash
set -euo pipefail

BIN_PATH="${1:-$(command -v prismlink || echo /usr/bin/prismlink)}"
DEST="/usr/share/applications/com.crackrammer.prismlink.desktop"
ROOT_DIR="$(cd "$(dirname "$0")/../.." && pwd)"
SRC="$ROOT_DIR/packaging/linux/com.crackrammer.prismlink.desktop"

if [ ! -f "$SRC" ]; then
  echo "ERROR: $SRC not found" >&2
  exit 1
fi

TMP_FILE="$(mktemp)"
trap 'rm -f "$TMP_FILE"' EXIT
awk -v bin="$BIN_PATH" '/^Exec=/{print "Exec=" bin; next} {print}' "$SRC" >"$TMP_FILE"

echo "Installing KDE restricted desktop entry to ${DEST} (Exec=${BIN_PATH})..."
install -Dm644 "$TMP_FILE" "$DEST"
if command -v kbuildsycoca6 >/dev/null 2>&1; then
  kbuildsycoca6 --noincremental || true
fi
echo "Done. Restart prismlink.service so KWin grants prompt-free ScreenCast + EIS RemoteDesktop."
