#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
SRC="${1:-$SCRIPT_DIR/PrismLinkVirtualMic.driver}"
DEST="/Library/Audio/Plug-Ins/HAL/PrismLinkVirtualMic.driver"

if [ ! -d "$SRC" ]; then
  echo "ERROR: PrismLinkVirtualMic.driver bundle not found at $SRC" >&2
  exit 1
fi

echo "Installing CoreAudio user-space HAL virtual microphone driver to $DEST..."
sudo rm -rf "$DEST"
sudo cp -R "$SRC" "$DEST"
sudo xattr -dr com.apple.quarantine "$DEST" 2>/dev/null || true
sudo chown -R root:wheel "$DEST"
echo "Preparing shared memory directory /Library/Application Support/PrismLink..."
OWNER_USER="${SUDO_USER:-root}"
sudo mkdir -p "/Library/Application Support/PrismLink"
sudo chown "$OWNER_USER:wheel" "/Library/Application Support/PrismLink"
sudo chmod 0755 "/Library/Application Support/PrismLink"
echo "Restarting CoreAudio daemon (coreaudiod)..."
sudo killall coreaudiod || true
echo "PrismLink Virtual Microphone is ready."
