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

if [[ ! "$TARGET_USER" =~ ^[A-Za-z0-9._-]+$ ]]; then
  echo "Error: invalid target username '$TARGET_USER'." >&2
  exit 2
fi

if [[ ! "$SESSION_NAME" =~ ^[A-Za-z0-9._-]+$ ]]; then
  echo "Error: invalid SDDM --session '$SESSION_NAME' (allowed: A-Za-z0-9._-)." >&2
  exit 2
fi

if ! id "$TARGET_USER" >/dev/null 2>&1; then
  echo "Error: target user '$TARGET_USER' does not exist." >&2
  exit 1
fi

TARGET_UID="$(id -u "$TARGET_USER")"
TARGET_HOME="$(getent passwd "$TARGET_USER" | cut -d: -f6)"
if [ -z "$TARGET_HOME" ] || [ ! -d "$TARGET_HOME" ] || [ -L "$TARGET_HOME" ]; then
  echo "Error: target user home directory '$TARGET_HOME' is missing or a symlink." >&2
  exit 1
fi
SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"

run_as_target_user() {
  if command -v runuser >/dev/null 2>&1; then
    runuser -u "$TARGET_USER" -- "$@"
  else
    su -s /bin/sh "$TARGET_USER" -c 'exec "$@"' -- _ "$@"
  fi
}

copy_user_secret_to_root() {
  local src="$1"
  local dest="$2"
  if [ -L "$src" ] || [ ! -f "$src" ]; then
    return 1
  fi
  local owner_uid
  owner_uid="$(stat -c '%u' "$src" 2>/dev/null || echo "")"
  if [ "$owner_uid" != "$TARGET_UID" ]; then
    echo "Warning: skipping $src (not owned by $TARGET_USER)" >&2
    return 1
  fi
  local tmp
  tmp="$(mktemp "${dest}.XXXXXX")"
  chmod 0600 "$tmp"
  if run_as_target_user /bin/cat -- "$src" >"$tmp"; then
    chown root:root "$tmp"
    chmod 0600 "$tmp"
    mv -f "$tmp" "$dest"
    return 0
  fi
  rm -f "$tmp"
  return 1
}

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
  local dest="/etc/polkit-1/rules.d/50-prismlink-unlock.rules"
  echo "[Scheme B] Installing user-scoped minimal-privilege Polkit rule -> $dest"
  if [ "$DRY_RUN" -eq 1 ]; then
    echo "[dry-run] write $dest (subject.local && subject.active && subject.user === \"$TARGET_USER\")"
    return
  fi
  mkdir -p /etc/polkit-1/rules.d
  local tmp
  tmp="$(mktemp "${dest}.XXXXXX")"
  cat >"$tmp" <<EOF
// Managed by PrismLink setup-sddm-unattended.sh (Scheme B: Opt-In Local Active Seat Only)
// Allows ONLY the opted-in local user on an active graphical seat to invoke lock-sessions.
polkit.addRule(function(action, subject) {
    if (action.id === "org.freedesktop.login1.lock-sessions" &&
        subject.local && subject.active &&
        subject.user === "${TARGET_USER}") {
        return polkit.Result.YES;
    }
});
EOF
  chmod 0644 "$tmp"
  chown root:root "$tmp"
  mv -f "$tmp" "$dest"
}

setup_autologin_lock() {
  echo "[Scheme B] Configuring SDDM autologin + instant session lock for user '$TARGET_USER' (session: $SESSION_NAME)..."
  install_polkit_rule

  local sddm_conf="/etc/sddm.conf.d/prismlink-autologin.conf"
  local autostart_dir="$TARGET_HOME/.config/autostart"
  local lock_desktop="$autostart_dir/prismlink-lock-on-boot.desktop"

  if [ "$DRY_RUN" -eq 1 ]; then
    echo "[dry-run] write $sddm_conf (User=$TARGET_USER, Session=$SESSION_NAME)"
    echo "[dry-run] run as $TARGET_USER: write $lock_desktop (Exec=/usr/bin/loginctl lock-session)"
  else
    mkdir -p /etc/sddm.conf.d
    local tmp_sddm
    tmp_sddm="$(mktemp "${sddm_conf}.XXXXXX")"
    cat >"$tmp_sddm" <<EOF
# Managed by PrismLink setup-sddm-unattended.sh (Scheme B: Autologin + Instant Lock)
[Autologin]
User=${TARGET_USER}
Session=${SESSION_NAME}
Relogin=false
EOF
    chmod 0644 "$tmp_sddm"
    chown root:root "$tmp_sddm"
    mv -f "$tmp_sddm" "$sddm_conf"

    # Drop privileges before touching anything inside $TARGET_HOME and refuse symlinks.
    run_as_target_user /bin/sh -eu -c '
      home="$1"
      cfg="$home/.config"
      dir="$cfg/autostart"
      dst="$dir/prismlink-lock-on-boot.desktop"
      if [ -L "$cfg" ] || [ -L "$dir" ] || [ -L "$dst" ]; then
        echo "Error: refusing to write through symlink in user autostart directory" >&2
        exit 1
      fi
      mkdir -p "$dir"
      tmp="$(mktemp "$dir/.prismlink-lock-on-boot.desktop.XXXXXX")"
      cat >"$tmp" <<'\''DESK'\''
[Desktop Entry]
Type=Application
Name=PrismLink Lock Session On Boot
Comment=Locks the autologged desktop immediately so unattended remote unlock stays protected
Exec=/usr/bin/loginctl lock-session
X-KDE-Autostart-Phase=0
NoDisplay=true
DESK
      chmod 0644 "$tmp"
      mv -f "$tmp" "$dst"
    ' _ "$TARGET_HOME"
  fi
  echo "[Scheme B] Done. Enable 'Auto-Unlock Lock Screen for Paired Devices' in PrismLink Host Admin (default: off)."
}

setup_greeter_kms() {
  echo "[Scheme A] Configuring system-level prismlink-greeter.service (DRM/KMS + /dev/uinput + logind handover)..."
  local unit_src
  unit_src="$(find_asset prismlink-greeter.service || true)"
  if [ "$DRY_RUN" -eq 1 ]; then
    echo "[dry-run] install -Dm644 ${unit_src:-prismlink-greeter.service} /usr/lib/systemd/system/prismlink-greeter.service"
    echo "[dry-run] sync $TARGET_HOME/.local/share/prismlink/host/{host_identity.key,paired_devices.toml,authorized_clients.toml} -> /var/lib/prismlink/"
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
  if [ ! -L "$user_data" ] && [ -d "$user_data" ]; then
    if ! copy_user_secret_to_root "$user_data/host_identity.key" /var/lib/prismlink/host_identity.key; then
      if ! copy_user_secret_to_root "$user_data/device_identity.key" /var/lib/prismlink/host_identity.key; then
        copy_user_secret_to_root "$user_data/identity_ed25519.key" /var/lib/prismlink/host_identity.key || true
      fi
    fi
    copy_user_secret_to_root "$user_data/paired_devices.toml" /var/lib/prismlink/paired_devices.toml || true
    copy_user_secret_to_root "$user_data/authorized_clients.toml" /var/lib/prismlink/authorized_clients.toml || true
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
