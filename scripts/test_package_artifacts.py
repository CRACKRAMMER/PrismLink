#!/usr/bin/env python3
# SPDX-License-Identifier: MPL-2.0
"""Unit tests for scripts/package_artifacts.py."""
from __future__ import annotations

from pathlib import Path
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))

import package_artifacts  # noqa: E402


class PackageArtifactsTests(unittest.TestCase):
    def test_packages_linux_and_relay_without_collision(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            src = root / 'releases'
            src.mkdir()
            (src / 'prismlink-v0.1.0-linux-x64.tar.gz').write_bytes(b'desktop-tar')
            (src / 'prismlink-v0.1.0-relay-linux-x64.tar.gz').write_bytes(b'relay-x64')
            (src / 'prismlink-v0.1.0-relay-linux-arm64.tar.gz').write_bytes(b'relay-arm64')
            (src / 'prismlink_0.1.0_amd64.deb').write_bytes(b'deb')
            (src / 'prismlink-0.1.0-1.x86_64.rpm').write_bytes(b'rpm')
            (src / 'PrismLink-0.1.0-linux-x86_64.AppImage').write_bytes(b'appimage')

            desktop = package_artifacts.package(root, 'linux-x64', 'x86_64-unknown-linux-gnu', source_dir=src)
            names = {p.name: p.read_bytes() for p in desktop}
            self.assertEqual(names['prismlink-linux-x64.tar.gz'], b'desktop-tar')
            self.assertEqual(names['prismlink-linux-x64.deb'], b'deb')
            self.assertEqual(names['prismlink-linux-x64.rpm'], b'rpm')
            self.assertEqual(names['prismlink-linux-x64.AppImage'], b'appimage')
            self.assertTrue((root / 'artifacts' / 'prismlink-linux-x64.AppImage').stat().st_mode & 0o111)

            relay_arm64 = package_artifacts.package(
                root, 'relay-linux-arm64', 'aarch64-unknown-linux-gnu', source_dir=src
            )
            self.assertEqual(len(relay_arm64), 1)
            self.assertEqual(relay_arm64[0].name, 'prismlink-relay-linux-arm64.tar.gz')
            self.assertEqual(relay_arm64[0].read_bytes(), b'relay-arm64')

    def test_selects_signed_arm64_release_apk_over_debug(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            apk_dir = root / 'apps/android/app/build/outputs/apk'
            (apk_dir / 'debug').mkdir(parents=True)
            (apk_dir / 'release').mkdir(parents=True)
            (apk_dir / 'debug/app-arm64-debug.apk').write_bytes(b'debug')
            (apk_dir / 'release/app-release-unsigned.apk').write_bytes(b'unsigned')
            (apk_dir / 'release/app-arm64-v8a-release.apk').write_bytes(b'signed-arm64')

            exported = package_artifacts.package(root, 'android-arm64', 'aarch64-linux-android')
            self.assertEqual(len(exported), 1)
            self.assertEqual(exported[0].name, 'prismlink-android-arm64.apk')
            self.assertEqual(exported[0].read_bytes(), b'signed-arm64')

    def test_rejects_mismatched_target(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            with self.assertRaisesRegex(ValueError, 'requires x86_64-pc-windows-msvc'):
                package_artifacts.package(Path(tmp), 'windows-x64', 'x86_64-unknown-linux-gnu')


if __name__ == '__main__':
    unittest.main()
