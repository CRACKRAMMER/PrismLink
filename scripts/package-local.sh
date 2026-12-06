#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
PY_ARGS=()

while [ $# -gt 0 ]; do
  case "$1" in
    --target)
      case "$2" in
        auto|all)
          PY_ARGS+=(--targets "$2")
          ;;
        linux)
          PY_ARGS+=(--no-android)
          ;;
        arch|linux-tarball|linux-rpm|linux-deb|linux-appimage|relay|android|macos)
          PY_ARGS+=(--targets "$2")
          ;;
        *)
          PY_ARGS+=(--targets "$2")
          ;;
      esac
      shift 2
      ;;
    --version)
      PY_ARGS+=(--version "$2")
      shift 2
      ;;
    --out-dir)
      PY_ARGS+=(--output-dir "$2")
      shift 2
      ;;
    --skip-build|--skip-launcher|--no-android|--android-release|--offline|--release-version)
      PY_ARGS+=("$1")
      shift
      ;;
    --bump-version)
      PY_ARGS+=(--bump-version "$2")
      shift 2
      ;;
    -h|--help)
      exec python3 "$ROOT_DIR/scripts/build_local_release.py" --help
      ;;
    *)
      PY_ARGS+=("$1")
      shift
      ;;
  esac
done

exec python3 "$ROOT_DIR/scripts/build_local_release.py" "${PY_ARGS[@]}"
