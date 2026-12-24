#!/usr/bin/env python3
# SPDX-License-Identifier: MPL-2.0
"""Generate or update Homebrew Cask manifest for CRACKRAMMER/homebrew-tap."""
from __future__ import annotations

import argparse
from pathlib import Path
import re
import sys

DEFAULT_REPO = 'CRACKRAMMER/PrismLink'
DMG_ASSET_NAME = 'prismlink-v#{version}-macos-arm64.dmg'
LEGACY_DMG_ASSET_NAME = 'prismlink-macos-arm64.dmg'
SHA256_RE = re.compile(r'^[0-9a-f]{64}$')


def dmg_asset_name(version: str) -> str:
    return f'prismlink-v{normalize_version(version)}-macos-arm64.dmg'


def normalize_version(raw: str) -> str:
    cleaned = raw.strip().lstrip('vV')
    if not re.fullmatch(r'[0-9A-Za-z._+-]+', cleaned):
        raise ValueError(f'Invalid release version: {raw!r}')
    return cleaned


def parse_checksums_file(path: Path) -> dict[str, str]:
    mapping: dict[str, str] = {}
    for line in path.read_text(encoding='utf-8').splitlines():
        stripped = line.strip()
        if not stripped or stripped.startswith('#'):
            continue
        parts = stripped.split(None, 1)
        if len(parts) != 2:
            continue
        digest = parts[0].strip().lower()
        name = parts[1].strip().lstrip('*')
        if SHA256_RE.fullmatch(digest):
            mapping[Path(name).name] = digest
    return mapping


def render_cask(
    *,
    version: str,
    sha256: str,
    asset_name: str = DMG_ASSET_NAME,
    repo: str = DEFAULT_REPO,
) -> str:
    ver = normalize_version(version)
    digest = sha256.strip().lower()
    if not SHA256_RE.fullmatch(digest):
        raise ValueError(f'Invalid SHA-256 for prismlink: {sha256!r}')

    return f'''cask "prismlink" do
  version "{ver}"
  sha256 "{digest}"

  url "https://github.com/{repo}/releases/download/v#{{version}}/{asset_name}"
  name "PrismLink"
  desc "Cross-platform competitive low-latency remote desktop & game streaming"
  homepage "https://github.com/{repo}"

  livecheck do
    url :url
    strategy :github_latest
  end

  depends_on arch: :arm64
  depends_on macos: :monterey

  app "PrismLink.app"

  postflight do
    system_command "/usr/bin/xattr",
                   args: ["-dr", "com.apple.quarantine", "#{{appdir}}/PrismLink.app"],
                   must_succeed: false
  end

  zap trash: [
    "~/Library/Application Support/com.crackrammer.prismlink",
    "~/Library/Application Support/PrismLink",
    "~/Library/Caches/com.crackrammer.prismlink",
    "~/Library/Preferences/com.crackrammer.prismlink.plist",
    "~/Library/Saved Application State/com.crackrammer.prismlink.savedState",
  ]

  caveats <<~EOS
    PrismLink requires macOS 12.3 or newer. After changing signing identities
    or upgrading an ad-hoc build, macOS may ask you to grant Accessibility
    and Screen Recording permissions again.

    To enable the virtual microphone, open the DMG and run ./install-hal-plugin.sh
    in Terminal as the PrismLink desktop user. This installs PrismLinkVirtualMic.driver,
    prepares its shared directory and briefly restarts CoreAudio.
  EOS
end
'''


def update_tap_cask(
    *,
    tap_dir: Path,
    version: str,
    sha256: str,
    asset_name: str = DMG_ASSET_NAME,
    repo: str = DEFAULT_REPO,
) -> Path:
    casks_dir = tap_dir / 'Casks'
    casks_dir.mkdir(parents=True, exist_ok=True)
    cask_path = casks_dir / 'prismlink.rb'
    cask_path.write_text(
        render_cask(version=version, sha256=sha256, asset_name=asset_name, repo=repo),
        encoding='utf-8',
    )
    return cask_path


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--tap-dir', type=Path, required=True, help='Root directory of homebrew-tap checkout')
    parser.add_argument('--version', required=True, help='Release version (e.g. 0.1.0 or v0.1.0)')
    parser.add_argument('--repo', default=DEFAULT_REPO, help='GitHub owner/repo hosting release DMGs')
    parser.add_argument('--checksums', type=Path, default=None, help='Path to SHA256SUMS.txt containing macOS DMG')
    parser.add_argument('--sha256', default='', help='Explicit SHA-256 for macOS ARM64 DMG')
    args = parser.parse_args(argv)

    sha = args.sha256.strip()
    asset_name = DMG_ASSET_NAME
    if args.checksums is not None and not sha:
        sums = parse_checksums_file(args.checksums)
        versioned = dmg_asset_name(args.version)
        if versioned in sums:
            sha = sums[versioned]
            asset_name = DMG_ASSET_NAME
        elif LEGACY_DMG_ASSET_NAME in sums:
            sha = sums[LEGACY_DMG_ASSET_NAME]
            asset_name = LEGACY_DMG_ASSET_NAME

    if not sha:
        raise SystemExit(f'Missing SHA-256 for {dmg_asset_name(args.version)} (or {LEGACY_DMG_ASSET_NAME})')

    written = update_tap_cask(
        tap_dir=args.tap_dir,
        version=args.version,
        sha256=sha,
        asset_name=asset_name,
        repo=args.repo,
    )
    print(written)
    return 0


if __name__ == '__main__':
    raise SystemExit(main())
