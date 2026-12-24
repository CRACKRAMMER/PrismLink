#!/usr/bin/env python3
# SPDX-License-Identifier: MPL-2.0
"""Validate synchronized release versions and create/update a draft GitHub prerelease."""
from __future__ import annotations

import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys

if __package__:
    from . import release_versions
else:
    import release_versions

PLATFORMS: dict[str, tuple[str, ...]] = {
    'linux-x64': ('.tar.gz', '.deb', '.rpm', '.AppImage'),
    'windows-x64': ('.msi', '.zip'),
    'macos-arm64': ('.dmg',),
    'relay-linux-x64': ('.tar.gz',),
    'relay-linux-arm64': ('.tar.gz',),
    'android-arm64': ('.apk',),
}

TAG_RE = re.compile(r'^v(\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?)$')


def _read_cargo_section_version(path: Path, section_header: str) -> str:
    text = path.read_text(encoding='utf-8')
    _, sep, tail = text.partition(section_header)
    if not sep:
        raise ValueError(f'{path} is missing {section_header}')
    block = tail.split('\n[', 1)[0]
    match = re.search(r'^version\s*=\s*"([^"]+)"', block, re.M)
    if not match:
        raise ValueError(f'{path} {section_header} is missing version')
    return match.group(1).strip()


def validate_version(root: Path, tag: str) -> str:
    m = TAG_RE.fullmatch(tag.strip())
    if not m:
        raise ValueError(f'Expected a vMAJOR.MINOR.PATCH[-prerelease] tag, got {tag!r}')
    expected = m.group(1)

    checks: list[tuple[str, str, str]] = []

    checks.append(('Cargo.toml', _read_cargo_section_version(root / 'Cargo.toml', '[workspace.package]'), expected))

    for rel in (
        'package.json',
        'apps/web/package.json',
        'apps/desktop-launcher/package.json',
        'packages/ui/package.json',
        'apps/desktop-launcher/src-tauri/tauri.conf.json',
    ):
        val = str(json.loads((root / rel).read_text(encoding='utf-8'))['version']).strip()
        checks.append((rel, val, expected))

    checks.append((
        'apps/desktop-launcher/src-tauri/Cargo.toml',
        _read_cargo_section_version(root / 'apps/desktop-launcher/src-tauri/Cargo.toml', '[package]'),
        expected,
    ))

    gradle_text = (root / 'apps/android/app/build.gradle.kts').read_text(encoding='utf-8')
    gradle_match = re.search(
        r'findProperty\("prismlinkVersionName"\)[\s\S]*?\?:\s*"([^"]+)"',
        gradle_text,
    )
    if not gradle_match:
        raise ValueError('apps/android/app/build.gradle.kts is missing prismlinkVersionName default')
    checks.append(('apps/android/app/build.gradle.kts', gradle_match.group(1).strip(), expected))

    arch_expected = release_versions.normalize_pkgver(expected)
    for rel in ('packaging/arch/prismlink/PKGBUILD', 'packaging/arch/prismlink-relay/PKGBUILD'):
        pkg_text = (root / rel).read_text(encoding='utf-8')
        pkg_match = re.search(r'^pkgver=([^\s]+)', pkg_text, re.M)
        if not pkg_match:
            raise ValueError(f'{rel} is missing pkgver')
        checks.append((rel, pkg_match.group(1).strip(), arch_expected))
        source_match = re.search(r'^_sourcever=([^\s]+)', pkg_text, re.M)
        if not source_match:
            raise ValueError(f'{rel} is missing _sourcever')
        checks.append((f'{rel} [_sourcever]', source_match.group(1), expected))

    spec_expected = release_versions.rpm_version(expected)
    spec_text = (root / 'packaging/linux/prismlink.spec').read_text(encoding='utf-8')
    spec_match = re.search(r'^%\{\!\?pkg_version:%define\s+pkg_version\s+([^}\s]+)\}', spec_text, re.M)
    if not spec_match:
        raise ValueError('packaging/linux/prismlink.spec is missing pkg_version macro default')
    checks.append(('packaging/linux/prismlink.spec', spec_match.group(1).strip(), spec_expected))

    for rel in release_versions.CARGO_LOCKS:
        _, entries = release_versions.local_lock_entries(root / rel)
        for entry in entries:
            checks.append((f"{rel} [{entry['name']}]", entry['version'], expected))

    for rel, fields in release_versions.plist_versions(expected).items():
        text = (root / rel).read_text(encoding='utf-8')
        if rel == release_versions.APP_PLIST:
            build = release_versions.plist_field(text, 'CFBundleVersion', rel)[1]
            if not build.isdecimal():
                raise ValueError(f'{rel} CFBundleVersion must be an integer')
        for field, version in fields.items():
            value = release_versions.plist_field(text, field, rel)[1].strip()
            checks.append((f'{rel} [{field}]', value, version))

    mismatches = [
        f'{rel} ({actual!r} != {exp!r})'
        for rel, actual, exp in checks
        if actual != exp
    ]
    if mismatches:
        raise ValueError(f'Version mismatch against {tag}: ' + '; '.join(mismatches))

    return expected


def asset_filename(platform: str, suffix: str, version: str | None = None) -> str:
    clean = version.strip().lstrip('vV') if version else ''
    return f'prismlink-v{clean}-{platform}{suffix}' if clean else f'prismlink-{platform}{suffix}'


def legacy_unversioned_asset_names() -> set[str]:
    return {
        f'prismlink-{platform}{suffix}'
        for platform, suffixes in PLATFORMS.items()
        for suffix in suffixes
    }


def collect(downloads: Path, output: Path, sha: str, version: str | None = None) -> list[Path]:
    selected: list[Path] = []
    for platform, suffixes in PLATFORMS.items():
        pattern = re.compile(rf'prismlink-{re.escape(platform)}-{re.escape(sha)}-(\d+)')
        candidates = [
            (int(m.group(1)), p)
            for p in downloads.iterdir()
            if p.is_dir() and (m := pattern.fullmatch(p.name))
        ]
        if not candidates:
            raise ValueError(f'Missing artifact folder for {platform} ({sha}) under {downloads}')
        folder = max(candidates, key=lambda item: item[0])[1]
        for suffix in suffixes:
            asset = folder / asset_filename(platform, suffix, version)
            if not asset.is_file() or asset.is_symlink() or asset.stat().st_size == 0:
                raise ValueError(f'Missing or invalid package: {asset}')
            selected.append(asset)

    output.mkdir(parents=True, exist_ok=True)
    result: list[Path] = []
    for asset in selected:
        dest = output / asset.name
        shutil.copyfile(asset, dest)
        if dest.suffix == '.AppImage':
            dest.chmod(0o755)
        result.append(dest)

    checksum = output / 'SHA256SUMS.txt'
    lines: list[str] = []
    for asset in sorted(result, key=lambda p: p.name):
        digest = hashlib.sha256()
        with asset.open('rb') as stream:
            for block in iter(lambda: stream.read(1024 * 1024), b''):
                digest.update(block)
        lines.append(f'{digest.hexdigest()}  {asset.name}\n')
    checksum.write_text(''.join(lines), encoding='utf-8')
    return result + [checksum]


def main() -> int:
    root = Path(__file__).resolve().parents[1]
    tag = os.environ['GITHUB_REF_NAME']
    sha = os.environ.get('GITHUB_SHA', '')
    version = validate_version(root, tag)
    if os.environ.get('RELEASE_VALIDATE_ONLY') == '1':
        print(f'Validated all manifest versions match {tag}')
        return 0

    repo = os.environ['GITHUB_REPOSITORY']
    downloaded = root / 'release-downloads'
    output = root / 'release-assets'
    subprocess.run(
        [
            'gh', 'run', 'download', os.environ['GITHUB_RUN_ID'],
            '--repo', repo,
            '--pattern', f'prismlink-*-{sha}-*',
            '--dir', str(downloaded),
        ],
        check=True,
    )
    assets = collect(downloaded, output, sha, version)
    notes = output / 'RELEASE_NOTES.md'
    notes.write_text(
        f'PrismLink {tag}\n\n'
        f'Source commit: {sha}\n\n'
        'Packages:\n'
        f'- Desktop Suite (`prismlink-v{version}-*`): '
        'Linux x64 (`.tar.gz`, `.deb`, `.rpm`, `.AppImage`), Windows x64 (`.msi`, `.zip`), '
        'macOS ARM64 (`.dmg` with `PrismLinkVirtualMic.driver` HAL plugin).\n'
        f'- Standalone Zero-Knowledge Relay (`prismlink-v{version}-relay-linux-{{x64,arm64}}.tar.gz`): '
        'Linux x64 & ARM64.\n'
        f'- Android ARM64 (`prismlink-v{version}-android-arm64.apk`): Signed Release APK with 16 KB ELF page-aligned '
        'UniFFI + static `libopus` + lock-free AAudio.\n'
        '- Arch Linux native packages (`prismlink` & `prismlink-relay`) are built via `arch-repo.yml`.\n\n'
        'Verify downloads against `SHA256SUMS.txt` before publishing.\n',
        encoding='utf-8',
    )

    existing = subprocess.run(
        ['gh', 'release', 'view', tag, '--repo', repo, '--json', 'isDraft,assets'],
        capture_output=True,
        text=True,
    )
    if existing.returncode == 0:
        existing_info = json.loads(existing.stdout)
        if not existing_info['isDraft']:
            raise RuntimeError(f'Refusing to modify an already published release ({tag})')
        subprocess.run(
            [
                'gh', 'release', 'edit', tag, '--repo', repo, '--draft', '--prerelease',
                '--title', f'PrismLink {tag}', '--notes-file', str(notes),
            ],
            check=True,
        )
        subprocess.run(
            ['gh', 'release', 'upload', tag, '--repo', repo, '--clobber', *map(str, assets)],
            check=True,
        )
        new_names = {asset.name for asset in assets}
        stale_legacy = legacy_unversioned_asset_names() - new_names
        for old_asset in existing_info.get('assets', []):
            old_name = old_asset.get('name', '')
            if old_name in stale_legacy:
                subprocess.run(
                    ['gh', 'release', 'delete-asset', tag, old_name, '--repo', repo, '--yes'],
                    check=True,
                )
    else:
        subprocess.run(
            [
                'gh', 'release', 'create', tag, '--repo', repo, '--verify-tag',
                '--draft', '--prerelease', '--title', f'PrismLink {tag}',
                '--notes-file', str(notes), *map(str, assets),
            ],
            check=True,
        )
    return 0


if __name__ == '__main__':
    raise SystemExit(main())
