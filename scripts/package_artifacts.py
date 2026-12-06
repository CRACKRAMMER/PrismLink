#!/usr/bin/env python3
# SPDX-License-Identifier: MPL-2.0
"""Normalize platform installers into canonical lowercase release asset names."""
from __future__ import annotations

import argparse
import os
from pathlib import Path
import shutil

PLATFORMS: dict[str, tuple[str, tuple[str, ...]]] = {
    'linux-x64': ('x86_64-unknown-linux-gnu', ('.tar.gz', '.deb', '.rpm', '.AppImage')),
    'windows-x64': ('x86_64-pc-windows-msvc', ('.msi', '.zip')),
    'macos-arm64': ('aarch64-apple-darwin', ('.dmg',)),
    'relay-linux-x64': ('x86_64-unknown-linux-gnu', ('.tar.gz',)),
    'relay-linux-arm64': ('aarch64-unknown-linux-gnu', ('.tar.gz',)),
    'android-arm64': ('aarch64-linux-android', ('.apk',)),
}


def _select_installer(candidates: list[Path], suffix: str, platform: str) -> Path:
    matching = [p for p in candidates if p.name.endswith(suffix)]
    if platform == 'linux-x64' and suffix == '.tar.gz':
        matching = [
            p for p in matching
            if not p.name.startswith('prismlink-relay') and '-relay-' not in p.name
        ]
    elif platform.startswith('relay-'):
        plat_token = platform.removeprefix('relay-')
        scoped = [p for p in matching if plat_token in p.name]
        if scoped:
            matching = scoped

    if not matching:
        raise FileNotFoundError(f'No {suffix} installer found for {platform}')

    if suffix == '.apk':
        signed_release = [
            p for p in matching
            if 'release' in p.name.lower() and 'unsigned' not in p.name.lower()
        ]
        pool = signed_release or matching
        for token in ('arm64', 'universal'):
            for path in pool:
                if token in path.name.lower():
                    return path
        return pool[0]

    return matching[0]


def package(
    root: Path,
    platform: str,
    target: str,
    *,
    source_dir: Path | None = None,
    output_dir: Path | None = None,
) -> list[Path]:
    if platform not in PLATFORMS:
        raise ValueError(f'Unsupported platform {platform!r}')
    expected_target, suffixes = PLATFORMS[platform]
    if target != expected_target:
        raise ValueError(f'{platform} requires {expected_target}, got {target}')

    if source_dir is None:
        if platform == 'android-arm64':
            src_root = root / 'apps' / 'android' / 'app' / 'build' / 'outputs' / 'apk'
        elif platform.startswith('relay-'):
            src_root = root / 'artifacts'
        else:
            src_root = root / 'releases'
    else:
        src_root = source_dir if source_dir.is_absolute() else (root / source_dir)

    if not src_root.is_dir():
        raise FileNotFoundError(f'Source directory does not exist: {src_root}')

    if platform == 'android-arm64':
        candidates = sorted(p for p in src_root.rglob('*.apk') if p.is_file() and not p.is_symlink())
    else:
        candidates = sorted(
            p for p in src_root.rglob('*')
            if p.is_file() and not p.is_symlink() and any(p.name.endswith(sfx) for sfx in suffixes)
        )

    out_root = output_dir if output_dir is not None else (root / 'artifacts')
    if not out_root.is_absolute():
        out_root = root / out_root
    out_root.mkdir(parents=True, exist_ok=True)

    exported: list[Path] = []
    for suffix in suffixes:
        installer = _select_installer(candidates, suffix, platform)
        dest = out_root / f'prismlink-{platform}{suffix}'
        tmp = dest.with_name(f'.{dest.name}.tmp.{os.getpid()}')
        shutil.copy2(installer, tmp)
        if suffix == '.AppImage':
            tmp.chmod(0o755)
        os.replace(tmp, dest)
        exported.append(dest)
    return exported


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--platform', required=True, choices=tuple(PLATFORMS))
    parser.add_argument('--target', required=True)
    parser.add_argument('--source-dir', type=Path, default=None)
    parser.add_argument('--output-dir', type=Path, default=None)
    args = parser.parse_args(argv)

    root = Path(__file__).resolve().parents[1]
    for path in package(
        root,
        args.platform,
        args.target,
        source_dir=args.source_dir,
        output_dir=args.output_dir,
    ):
        print(path)
    return 0


if __name__ == '__main__':
    raise SystemExit(main())
