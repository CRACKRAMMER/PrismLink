#!/usr/bin/env python3
# SPDX-License-Identifier: MPL-2.0
"""Unit tests for scripts/release.py."""
from __future__ import annotations

import json
from pathlib import Path
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))

import build_local_release  # noqa: E402
import release  # noqa: E402


def _seed_manifests(root: Path, version: str = '0.1.0') -> None:
    (root / 'apps/web').mkdir(parents=True, exist_ok=True)
    (root / 'apps/desktop-launcher/src-tauri').mkdir(parents=True, exist_ok=True)
    (root / 'packages/ui').mkdir(parents=True, exist_ok=True)
    (root / 'apps/android/app').mkdir(parents=True, exist_ok=True)
    (root / 'packaging/arch/prismlink').mkdir(parents=True, exist_ok=True)
    (root / 'packaging/arch/prismlink-relay').mkdir(parents=True, exist_ok=True)
    (root / 'packaging/linux').mkdir(parents=True, exist_ok=True)
    (root / 'packaging/macos').mkdir(parents=True, exist_ok=True)

    (root / 'Cargo.toml').write_text(f'[workspace]\n[workspace.package]\nversion = "{version}"\n', encoding='utf-8')
    (root / 'apps/desktop-launcher/src-tauri/Cargo.toml').write_text(
        f'[package]\nname = "prismlink-launcher"\nversion = "{version}"\n', encoding='utf-8'
    )
    for rel in (
        'package.json',
        'apps/web/package.json',
        'apps/desktop-launcher/package.json',
        'packages/ui/package.json',
        'apps/desktop-launcher/src-tauri/tauri.conf.json',
    ):
        (root / rel).write_text(json.dumps({'name': rel, 'version': version}) + '\n', encoding='utf-8')

    (root / 'apps/android/app/build.gradle.kts').write_text(
        f'val baseVersionName = (project.findProperty("prismlinkVersionName") as String?) ?: "{version}"\n',
        encoding='utf-8',
    )
    arch_ver = version.replace('-', '.')
    for rel in ('packaging/arch/prismlink/PKGBUILD', 'packaging/arch/prismlink-relay/PKGBUILD'):
        (root / rel).write_text(f'pkgver={arch_ver}\npkgrel=1\n', encoding='utf-8')
    spec_ver = version.replace('-', '~')
    (root / 'packaging/linux/prismlink.spec').write_text(
        f'%{{!?pkg_version:%define pkg_version {spec_ver}}}\nVersion: %{{pkg_version}}\n',
        encoding='utf-8',
    )
    (root / 'packaging/macos/Info.plist').write_text(
        f'<dict><key>CFBundleShortVersionString</key><string>{version}</string></dict>\n',
        encoding='utf-8',
    )


class ReleaseScriptTests(unittest.TestCase):
    def test_validate_version_matches_real_repo(self) -> None:
        repo_root = Path(__file__).resolve().parents[1]
        version = build_local_release.read_repo_version(repo_root)
        self.assertEqual(release.validate_version(repo_root, f'v{version}'), version)

    def test_bump_repo_version_round_trip_and_mismatch_detection(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            _seed_manifests(root, '0.1.0')
            self.assertEqual(release.validate_version(root, 'v0.1.0'), '0.1.0')

            updated = build_local_release.bump_repo_version(root, 'v1.4.0-rc.2')
            self.assertEqual(len(updated), 12)
            self.assertEqual(release.validate_version(root, 'v1.4.0-rc.2'), '1.4.0-rc.2')

            (root / 'packaging/macos/Info.plist').write_text(
                '<dict><key>CFBundleShortVersionString</key><string>0.9.9</string></dict>\n',
                encoding='utf-8',
            )
            with self.assertRaisesRegex(ValueError, 'Info.plist'):
                release.validate_version(root, 'v1.4.0-rc.2')

    def test_collect_selects_highest_attempt_and_writes_checksums(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            downloads = root / 'downloads'
            out = root / 'out'
            sha = 'deadbeef'

            # Populate attempt 1 for all platforms, plus attempt 2 for linux-x64.
            for platform, suffixes in release.PLATFORMS.items():
                folder = downloads / f'prismlink-{platform}-{sha}-1'
                folder.mkdir(parents=True)
                for sfx in suffixes:
                    (folder / f'prismlink-{platform}{sfx}').write_bytes(f'v1-{platform}{sfx}'.encode())

            folder_v2 = downloads / f'prismlink-linux-x64-{sha}-2'
            folder_v2.mkdir(parents=True)
            for sfx in release.PLATFORMS['linux-x64']:
                (folder_v2 / f'prismlink-linux-x64{sfx}').write_bytes(f'v2-linux-x64{sfx}'.encode())

            result = release.collect(downloads, out, sha)
            checksum_file = out / 'SHA256SUMS.txt'
            self.assertIn(checksum_file, result)
            self.assertEqual((out / 'prismlink-linux-x64.deb').read_bytes(), b'v2-linux-x64.deb')
            sums_text = checksum_file.read_text(encoding='utf-8')
            self.assertIn('prismlink-relay-linux-arm64.tar.gz', sums_text)
            self.assertIn('prismlink-android-arm64.apk', sums_text)

            # Empty asset must fail fast.
            (out / 'prismlink-android-arm64.apk').unlink()
            (downloads / f'prismlink-android-arm64-{sha}-1' / 'prismlink-android-arm64.apk').write_bytes(b'')
            with self.assertRaisesRegex(ValueError, 'Missing or invalid package'):
                release.collect(downloads, out, sha)


if __name__ == '__main__':
    unittest.main()
