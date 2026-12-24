#!/usr/bin/env python3
# SPDX-License-Identifier: MPL-2.0
"""Normalize platform installers into canonical lowercase release asset names."""
from __future__ import annotations

import argparse
import json
import os
from pathlib import Path
import shutil
from zipfile import BadZipFile, ZipFile

if __package__:
    from .build_local_release import SEMVER_RE, read_repo_version
    from .release_versions import rpm_version
else:
    from build_local_release import SEMVER_RE, read_repo_version
    from release_versions import rpm_version

PLATFORMS: dict[str, tuple[str, tuple[str, ...]]] = {
    'linux-x64': ('x86_64-unknown-linux-gnu', ('.tar.gz', '.deb', '.rpm', '.AppImage')),
    'windows-x64': ('x86_64-pc-windows-msvc', ('.msi', '.zip')),
    'macos-arm64': ('aarch64-apple-darwin', ('.dmg',)),
    'relay-linux-x64': ('x86_64-unknown-linux-gnu', ('.tar.gz',)),
    'relay-linux-arm64': ('aarch64-unknown-linux-gnu', ('.tar.gz',)),
    'android-arm64': ('aarch64-linux-android', ('.apk',)),
}


def _release_version(
    root: Path,
    platform: str,
    candidates: list[Path],
    *,
    explicit_version: str | None = None,
) -> str | None:
    raw = explicit_version if explicit_version is not None else os.environ.get('PRISMLINK_VERSION', '')
    version = raw.strip().lstrip('vV')
    if not version and (root / 'Cargo.toml').is_file():
        version = read_repo_version(root)
    if version:
        if not SEMVER_RE.fullmatch(version):
            raise ValueError(f'Invalid release version: {version!r}')
        return version

    # A standalone staging directory may lack a workspace manifest. Do not guess
    # which build to publish by sorting versions, paths or modification times.
    versions: set[str] = set()
    for ext in PLATFORMS[platform][1]:
        ending = f'-{platform}{ext}'
        for p in candidates:
            if p.name.startswith('prismlink-v') and p.name.endswith(ending):
                v = p.name.removeprefix('prismlink-v').removesuffix(ending)
                if SEMVER_RE.fullmatch(v):
                    versions.add(v)
    if len(versions) > 1:
        raise ValueError(f'Ambiguous {platform} versions: {sorted(versions)}')
    return next(iter(versions), None)


def _matches_android_release(path: Path, version: str | None) -> bool:
    # Gradle produces app-release.apk even when restricted to a single ABI.
    # The workflow separately verifies the selected APK with apksigner.
    if path.name not in ('app-release.apk', 'app-arm64-v8a-release.apk', 'app-arm64-release.apk'):
        return False
    metadata = path.with_name('output-metadata.json')
    if metadata.is_file():
        info = json.loads(metadata.read_text(encoding='utf-8'))
        if info.get('variantName') != 'release' or info.get('applicationId') != 'com.crackrammer.prismlink':
            return False
        if not any(
            item.get('outputFile') == path.name and (version is None or item.get('versionName') == version)
            for item in info.get('elements', [])
        ):
            return False
    elif version is not None or path.name == 'app-release.apk':
        # A generic APK filename alone does not identify a release or its version.
        return False
    try:
        with ZipFile(path) as apk:
            libs = {name for name in apk.namelist() if name.startswith('lib/') and name.endswith('.so')}
    except BadZipFile:
        return False
    return (
        'lib/arm64-v8a/libprismlink_client_ffi.so' in libs
        and all(name.startswith('lib/arm64-v8a/') for name in libs)
    )


def _select_installer(
    candidates: list[Path], suffix: str, platform: str, version: str | None
) -> Path:
    canonical = f'prismlink-{platform}{suffix}'
    if platform == 'android-arm64':
        matching = [p for p in candidates if _matches_android_release(p, version)]
    elif platform == 'linux-x64' and version:
        # build_local_release.py emits different package-manager version formats.
        names = {
            '.tar.gz': {f'prismlink-v{version}-linux-x64.tar.gz'},
            '.deb': {f'prismlink_{version.replace("-", "~")}_amd64.deb'},
            '.rpm': {f'prismlink-{rpm_version(version)}-1.x86_64.rpm'},
            '.AppImage': {
                f'prismlink-v{version}-linux-x64.AppImage',
                f'PrismLink-{version}-linux-x86_64.AppImage',
            },
        }
        matching = [p for p in candidates if p.name in names[suffix]]
    else:
        # Prefer versioned inputs when a version is known; fall back to unversioned canonical names.
        matching = (
            [p for p in candidates if p.name == f'prismlink-v{version}-{platform}{suffix}']
            if version
            else []
        )
        if not matching:
            matching = [p for p in candidates if p.name == canonical]

    if not matching:
        raise FileNotFoundError(f'No matching {suffix} installer for {platform} (version {version or "unknown"})')
    if len(matching) > 1:
        raise ValueError(f'Ambiguous {platform} {suffix} installers: {", ".join(map(str, matching))}')
    return matching[0]


def package(
    root: Path,
    platform: str,
    target: str,
    *,
    version: str | None = None,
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

    candidates = sorted(
        p for p in src_root.rglob('*')
        if p.is_file() and not p.is_symlink() and p.name.endswith(suffixes)
        # A versioned relay archive also ends in "-linux-x64.tar.gz".
        and not (platform == 'linux-x64' and p.name.endswith('-relay-linux-x64.tar.gz'))
    )
    resolved_version = _release_version(root, platform, candidates, explicit_version=version)
    # Resolve every input before publishing any part of a multi-file bundle.
    selected = {suffix: _select_installer(candidates, suffix, platform, resolved_version) for suffix in suffixes}

    out_root = output_dir if output_dir is not None else (root / 'artifacts')
    if not out_root.is_absolute():
        out_root = root / out_root
    out_root.mkdir(parents=True, exist_ok=True)

    prefix = f'prismlink-v{resolved_version}' if resolved_version else 'prismlink'
    exported: list[Path] = []
    for suffix, installer in selected.items():
        dest = out_root / f'{prefix}-{platform}{suffix}'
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
    parser.add_argument('--version', default=None)
    parser.add_argument('--source-dir', type=Path, default=None)
    parser.add_argument('--output-dir', type=Path, default=None)
    args = parser.parse_args(argv)

    root = Path(__file__).resolve().parents[1]
    for path in package(
        root,
        args.platform,
        args.target,
        version=args.version,
        source_dir=args.source_dir,
        output_dir=args.output_dir,
    ):
        print(path)
    return 0


if __name__ == '__main__':
    raise SystemExit(main())
