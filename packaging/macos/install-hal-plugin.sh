#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
SRC="${1:-$SCRIPT_DIR/PrismLinkVirtualMic.driver}"
DEST="/Library/Audio/Plug-Ins/HAL/PrismLinkVirtualMic.driver"

if [ ! -x "$SRC/Contents/MacOS/PrismLinkVirtualMic" ]; then
  echo "ERROR: PrismLinkVirtualMic.driver bundle not found at $SRC" >&2
  exit 1
fi

SHARED="/Library/Application Support/PrismLink"
if [ "$(id -u)" = 0 ]; then
  OWNER_USER="${SUDO_USER:-}"
else
  OWNER_USER="$(id -un)"
fi
if [ -z "$OWNER_USER" ] || ! uid="$(id -u "$OWNER_USER")" || [ "$uid" = 0 ]; then
  echo "ERROR: run this installer from the desktop account that runs PrismLink." >&2
  exit 1
fi
if [ -L "$SHARED" ]; then
  echo "ERROR: refusing to install into symlink $SHARED" >&2
  exit 1
fi

echo "Installing CoreAudio user-space HAL virtual microphone driver to $DEST..."
sudo rm -rf "$DEST"
sudo cp -R "$SRC" "$DEST"
sudo xattr -dr com.apple.quarantine "$DEST" 2>/dev/null || true
sudo chown -R root:wheel "$DEST"
echo "Preparing shared memory directory /Library/Application Support/PrismLink..."
sudo mkdir -p "$SHARED"
sudo chown "$OWNER_USER:wheel" "$SHARED"
sudo chmod 0755 "$SHARED"
echo "Restarting CoreAudio daemon (coreaudiod)..."
sudo killall coreaudiod || true
echo "PrismLink Virtual Microphone is ready."
