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
    (root / 'packaging/macos/PrismLinkAudioPlugin').mkdir(parents=True, exist_ok=True)

    (root / 'Cargo.toml').write_text(f'[workspace]\n[workspace.package]\nversion = "{version}"\n', encoding='utf-8')
    (root / 'apps/desktop-launcher/src-tauri/Cargo.toml').write_text(
        f'[package]\nname = "prismlink-launcher"\nversion = "{version}"\n', encoding='utf-8'
    )
    for rel in ('Cargo.lock', 'apps/desktop-launcher/src-tauri/Cargo.lock'):
        (root / rel).write_text(
            'version = 4\n\n'
            f'[[package]]\nname = "prismlink-net"\nversion = "{version}"\n\n'
            f'[[package]]\nname = "prismlink-protocol"\nversion = "{version}"\n\n'
            '[[package]]\nname = "prismlink-external"\nversion = "8.0.0"\nsource = "registry+example"\n\n'
            '[[package]]\nname = "unrelated"\nversion = "0.2.3"\n',
            encoding='utf-8',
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
    arch_ver = version.replace('-', '', 1).replace('-', '.')
    for rel in ('packaging/arch/prismlink/PKGBUILD', 'packaging/arch/prismlink-relay/PKGBUILD'):
        (root / rel).write_text(f'pkgver={arch_ver}\n_sourcever={version}\npkgrel=1\n', encoding='utf-8')
    spec_ver = version.replace('-', '~')
    (root / 'packaging/linux/prismlink.spec').write_text(
        f'%{{!?pkg_version:%define pkg_version {spec_ver}}}\nVersion: %{{pkg_version}}\n',
        encoding='utf-8',
    )
    (root / 'packaging/macos/Info.plist').write_text(
        f'<dict><key>CFBundleShortVersionString</key><string>{version}</string>'
        '<key>CFBundleVersion</key><string>7</string></dict>\n',
        encoding='utf-8',
    )
    (root / 'packaging/macos/PrismLinkAudioPlugin/Info.plist').write_text(
        f'<dict><key>CFBundleShortVersionString</key><string>{version}</string>'
        f'<key>CFBundleVersion</key><string>{version}</string></dict>\n',
        encoding='utf-8',
    )


class ReleaseScriptTests(unittest.TestCase):
    def test_validate_version_matches_real_repo(self) -> None:
        repo_root = Path(__file__).resolve().parents[1]
        version = build_local_release.read_repo_version(repo_root)
        self.assertEqual(release.validate_version(repo_root, f'v{version}'), version)

    def test_arch_revision_only_resets_when_the_version_changes(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            _seed_manifests(root, '0.3.0')
            templates = list((root / 'packaging/arch').glob('*/PKGBUILD'))
            self.assertEqual(len(templates), 2)
            for template in templates:
                template.write_text(template.read_text().replace('pkgrel=1', 'pkgrel=2'))
            for version, rel in [('v0.3.0', '2'), ('v0.3.1', '1')]:
                build_local_release.bump_repo_version(root, version)
                for template in templates:
                    self.assertIn(f'pkgrel={rel}\n', template.read_text())

    def test_bump_repo_version_round_trip_and_mismatch_detection(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            _seed_manifests(root, '0.1.0')
            self.assertEqual(release.validate_version(root, 'v0.1.0'), '0.1.0')

            updated = build_local_release.bump_repo_version(root, 'v1.4.0-rc.2')
            self.assertEqual(len(updated), 15)
            for rel in ('Cargo.lock', 'apps/desktop-launcher/src-tauri/Cargo.lock'):
                text = (root / rel).read_text(encoding='utf-8')
                self.assertEqual(text.count('version = "1.4.0-rc.2"'), 2)
                self.assertIn('version = "8.0.0"', text)
                self.assertIn('version = "0.2.3"', text)
            self.assertIn('pkgver=1.4.0rc.2', (root / 'packaging/arch/prismlink/PKGBUILD').read_text())
            hal = (root / 'packaging/macos/PrismLinkAudioPlugin/Info.plist').read_text()
            self.assertIn('<string>1.4.0-rc.2</string>', hal)
            self.assertIn('<string>1.4.0</string>', hal)
            build_local_release.bump_repo_version(root, 'v1.4.0-rc.2')
            self.assertIn('<string>8</string>', (root / 'packaging/macos/Info.plist').read_text())
            self.assertEqual(release.validate_version(root, 'v1.4.0-rc.2'), '1.4.0-rc.2')

            (root / 'packaging/macos/Info.plist').write_text(
                '<dict><key>CFBundleShortVersionString</key><string>0.9.9</string></dict>\n',
                encoding='utf-8',
            )
            with self.assertRaisesRegex(ValueError, 'Info.plist'):
                release.validate_version(root, 'v1.4.0-rc.2')

    def test_validation_detects_stale_lock_and_hal_metadata(self) -> None:
        for rel, field in (
            ('packaging/arch/prismlink/PKGBUILD', '_sourcever'),
            ('packaging/arch/prismlink-relay/PKGBUILD', '_sourcever'),
            ('Cargo.lock', 'prismlink-protocol'),
            ('apps/desktop-launcher/src-tauri/Cargo.lock', 'prismlink-protocol'),
            ('packaging/macos/PrismLinkAudioPlugin/Info.plist', 'CFBundleShortVersionString'),
            ('packaging/macos/PrismLinkAudioPlugin/Info.plist', 'CFBundleVersion'),
        ):
            with self.subTest(rel=rel, field=field), tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp)
                _seed_manifests(root)
                path = root / rel
                head, _, tail = path.read_text(encoding='utf-8').partition(field)
                path.write_text(head + field + tail.replace('0.1.0', '0.0.9', 1), encoding='utf-8')
                with self.assertRaisesRegex(ValueError, field):
                    release.validate_version(root, 'v0.1.0')

    def test_empty_cargo_lock_rejected_before_changing_the_manifest(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            _seed_manifests(root)
            (root / 'Cargo.lock').write_text('version = 4\n', encoding='utf-8')
            with self.assertRaisesRegex(ValueError, 'Cargo.lock'):
                release.validate_version(root, 'v0.1.0')
            with self.assertRaisesRegex(ValueError, 'Cargo.lock'):
                build_local_release.bump_repo_version(root, '0.1.1')
            self.assertEqual(build_local_release.read_repo_version(root), '0.1.0')

    def test_collect_selects_highest_attempt_and_writes_checksums(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            downloads = root / 'downloads'
            out = root / 'out'
            sha = 'deadbeef'
            version = '0.3.0'

            # Populate attempt 1 for all platforms, plus attempt 2 for linux-x64.
            for platform, suffixes in release.PLATFORMS.items():
                folder = downloads / f'prismlink-{platform}-{sha}-1'
                folder.mkdir(parents=True)
                for sfx in suffixes:
                    (folder / f'prismlink-v{version}-{platform}{sfx}').write_bytes(f'v1-{platform}{sfx}'.encode())

            folder_v2 = downloads / f'prismlink-linux-x64-{sha}-2'
            folder_v2.mkdir(parents=True)
            for sfx in release.PLATFORMS['linux-x64']:
                (folder_v2 / f'prismlink-v{version}-linux-x64{sfx}').write_bytes(f'v2-linux-x64{sfx}'.encode())

            result = release.collect(downloads, out, sha, version)
            checksum_file = out / 'SHA256SUMS.txt'
            self.assertIn(checksum_file, result)
            self.assertEqual((out / 'prismlink-v0.3.0-linux-x64.deb').read_bytes(), b'v2-linux-x64.deb')
            sums_text = checksum_file.read_text(encoding='utf-8')
            self.assertIn('prismlink-v0.3.0-relay-linux-arm64.tar.gz', sums_text)
            self.assertIn('prismlink-v0.3.0-android-arm64.apk', sums_text)
            self.assertIn('prismlink-v0.3.0-macos-arm64.dmg', sums_text)

            # Legacy unversioned asset set covers all primary platforms cleanly.
            legacy = release.legacy_unversioned_asset_names()
            self.assertIn('prismlink-android-arm64.apk', legacy)
            self.assertIn('prismlink-macos-arm64.dmg', legacy)
            self.assertNotIn('prismlink-0.3.0-1-x86_64.pkg.tar.zst', legacy)

            # Empty asset must fail fast.
            (out / 'prismlink-v0.3.0-android-arm64.apk').unlink()
            (downloads / f'prismlink-android-arm64-{sha}-1' / 'prismlink-v0.3.0-android-arm64.apk').write_bytes(b'')
            with self.assertRaisesRegex(ValueError, 'Missing or invalid package'):
                release.collect(downloads, out, sha, version)


if __name__ == '__main__':
    unittest.main()
