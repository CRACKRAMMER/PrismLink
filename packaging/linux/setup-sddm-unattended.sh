#!/usr/bin/env bash
# SPDX-License-Identifier: MPL-2.0
# Interactive / parameterized helper to enable Linux SDDM remote control & opt-in auto-unlock:
#   --mode autologin-lock : Scheme B (SDDM autologin -> instant screen lock + Polkit auto-unlock)
#   --mode greeter-kms    : Scheme A (prismlink-greeter.service DRM/KMS + /dev/uinput + logind handover)
#   --mode both           : Enable both Scheme A and Scheme B
set -euo pipefail

MODE=""
TARGET_USER="${SUDO_USER:-$(id -un)}"
SESSION_NAME="plasma"
DRY_RUN=0

usage() {
  cat <<'EOF'
Usage: sudo setup-sddm-unattended.sh --mode <autologin-lock|greeter-kms|both> [options]

Options:
  --mode <MODE>        Required: autologin-lock | greeter-kms | both
  --user <USERNAME>    Target desktop user (default: $SUDO_USER or current user)
  --session <NAME>     SDDM desktop session name for autologin-lock (default: plasma)
  --dry-run            Print planned changes without writing files or running systemctl
  -h, --help           Show this help
EOF
}

while [ $# -gt 0 ]; do
  case "$1" in
    --mode)
      MODE="${2:-}"
      shift 2
      ;;
    --user)
      TARGET_USER="${2:-}"
      shift 2
      ;;
    --session)
      SESSION_NAME="${2:-}"
      shift 2
      ;;
    --dry-run)
      DRY_RUN=1
      shift
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      echo "Unknown option: $1" >&2
      usage >&2
      exit 2
      ;;
  esac
done

case "$MODE" in
  autologin-lock|greeter-kms|both) ;;
  *)
    echo "Error: --mode must be one of: autologin-lock, greeter-kms, both" >&2
    usage >&2
    exit 2
    ;;
esac

if [ "$DRY_RUN" -ne 1 ] && [ "$(id -u)" -ne 0 ]; then
  echo "Error: please run with sudo/root (or pass --dry-run to preview)." >&2
  exit 1
fi

if ! id "$TARGET_USER" >/dev/null 2>&1; then
  echo "Error: target user '$TARGET_USER' does not exist." >&2
  exit 1
fi

TARGET_HOME="$(getent passwd "$TARGET_USER" | cut -d: -f6)"
SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"

find_asset() {
  local name="$1"
  for cand in \
    "$SCRIPT_DIR/$name" \
    "/usr/share/prismlink/$name" \
    "/usr/share/polkit-1/rules.d/$name" \
    "/usr/lib/systemd/system/$name"; do
    if [ -f "$cand" ]; then
      echo "$cand"
      return 0
    fi
  done
  return 1
}

run_cmd() {
  if [ "$DRY_RUN" -eq 1 ]; then
    printf '[dry-run] %s\n' "$*"
  else
    "$@"
  fi
}

install_polkit_rule() {
  local src
  src="$(find_asset 50-prismlink-unlock.rules || true)"
  echo "[Scheme B] Installing minimal-privilege Polkit rule -> /usr/share/polkit-1/rules.d/50-prismlink-unlock.rules"
  if [ "$DRY_RUN" -eq 1 ]; then
    echo "[dry-run] install -Dm644 ${src:-50-prismlink-unlock.rules} /usr/share/polkit-1/rules.d/50-prismlink-unlock.rules"
    return
  fi
  if [ -n "$src" ] && [ "$src" != "/usr/share/polkit-1/rules.d/50-prismlink-unlock.rules" ]; then
    install -Dm644 "$src" /usr/share/polkit-1/rules.d/50-prismlink-unlock.rules
  elif [ ! -f /usr/share/polkit-1/rules.d/50-prismlink-unlock.rules ]; then
    echo "Error: 50-prismlink-unlock.rules asset not found." >&2
    exit 1
  fi
}

setup_autologin_lock() {
  echo "[Scheme B] Configuring SDDM autologin + instant session lock for user '$TARGET_USER' (session: $SESSION_NAME)..."
  install_polkit_rule

  local sddm_conf="/etc/sddm.conf.d/prismlink-autologin.conf"
  local autostart_dir="$TARGET_HOME/.config/autostart"
  local lock_desktop="$autostart_dir/prismlink-lock-on-boot.desktop"

  if [ "$DRY_RUN" -eq 1 ]; then
    echo "[dry-run] write $sddm_conf (User=$TARGET_USER, Session=$SESSION_NAME)"
    echo "[dry-run] write $lock_desktop (Exec=loginctl lock-session)"
  else
    mkdir -p /etc/sddm.conf.d
    cat >"$sddm_conf" <<EOF
# Managed by PrismLink setup-sddm-unattended.sh (Scheme B: Autologin + Instant Lock)
[Autologin]
User=${TARGET_USER}
Session=${SESSION_NAME}
Relogin=false
EOF
    chmod 0644 "$sddm_conf"

    mkdir -p "$autostart_dir"
    cat >"$lock_desktop" <<'EOF'
[Desktop Entry]
Type=Application
Name=PrismLink Lock Session On Boot
Comment=Locks the autologged desktop immediately so unattended remote unlock stays protected
Exec=/usr/bin/loginctl lock-session
X-KDE-Autostart-Phase=0
NoDisplay=true
EOF
    chown -R "$TARGET_USER:$TARGET_USER" "$autostart_dir"
    chmod 0644 "$lock_desktop"
  fi
  echo "[Scheme B] Done. Enable 'Auto-Unlock Lock Screen for Paired Devices' in PrismLink Host Admin (default: off)."
}

setup_greeter_kms() {
  echo "[Scheme A] Configuring system-level prismlink-greeter.service (DRM/KMS + /dev/uinput + logind handover)..."
  local unit_src
  unit_src="$(find_asset prismlink-greeter.service || true)"
  if [ "$DRY_RUN" -eq 1 ]; then
    echo "[dry-run] install -Dm644 ${unit_src:-prismlink-greeter.service} /usr/lib/systemd/system/prismlink-greeter.service"
    echo "[dry-run] sync $TARGET_HOME/.local/share/prismlink/host/{host_identity.key,authorized_clients.toml} -> /var/lib/prismlink/"
    echo "[dry-run] systemctl daemon-reload && systemctl enable --now prismlink-greeter.service"
    return
  fi

  if [ -n "$unit_src" ] && [ "$unit_src" != "/usr/lib/systemd/system/prismlink-greeter.service" ]; then
    install -Dm644 "$unit_src" /usr/lib/systemd/system/prismlink-greeter.service
  elif [ ! -f /usr/lib/systemd/system/prismlink-greeter.service ]; then
    echo "Error: prismlink-greeter.service asset not found." >&2
    exit 1
  fi

  mkdir -p /var/lib/prismlink
  chmod 0750 /var/lib/prismlink

  local user_data="$TARGET_HOME/.local/share/prismlink/host"
  if [ -f "$user_data/host_identity.key" ]; then
    install -Dm600 "$user_data/host_identity.key" /var/lib/prismlink/host_identity.key
  elif [ -f "$user_data/identity_ed25519.key" ]; then
    install -Dm600 "$user_data/identity_ed25519.key" /var/lib/prismlink/host_identity.key
  fi
  if [ -f "$user_data/authorized_clients.toml" ]; then
    install -Dm600 "$user_data/authorized_clients.toml" /var/lib/prismlink/authorized_clients.toml
  fi

  run_cmd systemctl daemon-reload
  run_cmd systemctl enable --now prismlink-greeter.service
  echo "[Scheme A] Done. prismlink-greeter.service will serve on SDDM and automatically release ports on user login."
}

case "$MODE" in
  autologin-lock)
    setup_autologin_lock
    ;;
  greeter-kms)
    setup_greeter_kms
    ;;
  both)
    setup_autologin_lock
    setup_greeter_kms
    ;;
esac
