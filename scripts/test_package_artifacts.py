#!/usr/bin/env python3
# SPDX-License-Identifier: MPL-2.0
"""Unit tests for scripts/package_artifacts.py."""
from __future__ import annotations

import json
import os
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch
from zipfile import ZipFile

sys.path.insert(0, str(Path(__file__).resolve().parent))

import package_artifacts  # noqa: E402


def write_apk(path: Path, *abis: str) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    with ZipFile(path, 'w') as archive:
        for abi in abis:
            archive.writestr(f'lib/{abi}/libprismlink_client_ffi.so', b'ffi')
            archive.writestr(f'lib/{abi}/libprismlink_aaudio.so', b'audio')


@patch.dict(os.environ, PRISMLINK_VERSION='')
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
            self.assertEqual(names['prismlink-v0.1.0-linux-x64.tar.gz'], b'desktop-tar')
            self.assertEqual(names['prismlink-v0.1.0-linux-x64.deb'], b'deb')
            self.assertEqual(names['prismlink-v0.1.0-linux-x64.rpm'], b'rpm')
            self.assertEqual(names['prismlink-v0.1.0-linux-x64.AppImage'], b'appimage')
            self.assertTrue((root / 'artifacts' / 'prismlink-v0.1.0-linux-x64.AppImage').stat().st_mode & 0o111)

            relay_arm64 = package_artifacts.package(
                root, 'relay-linux-arm64', 'aarch64-unknown-linux-gnu', source_dir=src
            )
            self.assertEqual(len(relay_arm64), 1)
            self.assertEqual(relay_arm64[0].name, 'prismlink-v0.1.0-relay-linux-arm64.tar.gz')
            self.assertEqual(relay_arm64[0].read_bytes(), b'relay-arm64')

    def test_selects_arm64_release_output_over_debug_and_unsigned_names(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            apk_dir = root / 'apps/android/app/build/outputs/apk'
            (apk_dir / 'debug').mkdir(parents=True)
            (apk_dir / 'release').mkdir(parents=True)
            (apk_dir / 'debug/app-arm64-debug.apk').write_bytes(b'debug')
            (apk_dir / 'release/app-release-unsigned.apk').write_bytes(b'unsigned')
            release = apk_dir / 'release/app-arm64-v8a-release.apk'
            write_apk(release, 'arm64-v8a')
            release.with_name('output-metadata.json').write_text(json.dumps({
                'applicationId': 'com.crackrammer.prismlink',
                'variantName': 'release',
                'elements': [{'versionName': '0.3.0', 'outputFile': release.name}],
            }))

            exported = package_artifacts.package(root, 'android-arm64', 'aarch64-linux-android', version='0.3.0')
            self.assertEqual(len(exported), 1)
            self.assertEqual(exported[0].name, 'prismlink-v0.3.0-android-arm64.apk')
            self.assertEqual(exported[0].read_bytes(), release.read_bytes())

    def test_rejects_mismatched_target(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            with self.assertRaisesRegex(ValueError, 'requires x86_64-pc-windows-msvc'):
                package_artifacts.package(Path(tmp), 'windows-x64', 'x86_64-unknown-linux-gnu')


@patch.dict(os.environ, PRISMLINK_VERSION='')
class ReleaseSelectionTests(unittest.TestCase):
    def setUp(self) -> None:
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.src = self.root / 'releases'
        self.src.mkdir()
        self.out = self.root / 'artifacts'

    def package(self, platform: str = 'linux-x64') -> list[Path]:
        return package_artifacts.package(
            self.root, platform, package_artifacts.PLATFORMS[platform][0], source_dir=self.src
        )

    def linux_inputs(self, version: str) -> list[Path]:
        names = [
            f'prismlink-v{version}-linux-x64.tar.gz',
            f'prismlink_{version.replace("-", "~")}_amd64.deb',
            f'prismlink-{version.replace("-", "~")}-1.x86_64.rpm',
            f'prismlink-v{version}-linux-x64.AppImage',
        ]
        paths = [self.src / name for name in names]
        for path in paths:
            path.write_text(version)
        return paths

    def test_linux_workflow_uses_requested_version_and_arch(self) -> None:
        version = '1.4.0-rc.2'
        os.environ['PRISMLINK_VERSION'] = version
        self.linux_inputs('0.1.0')
        self.linux_inputs(version)
        for name in (
            'prismlink-v1.4.0-rc.2-linux-arm64.tar.gz',
            'prismlink_1.4.0~rc.2_arm64.deb',
            'prismlink-1.4.0-1.aarch64.rpm',
            'prismlink-v1.4.0-rc.2-linux-arm64.AppImage',
            'prismlink-1.4.0-0.local.1.x86_64.rpm',
        ):
            (self.src / name).write_text('wrong')
        self.assertEqual([p.read_text() for p in self.package()], [version] * 4)

    def test_missing_rpm_cannot_be_replaced_by_another_channel(self) -> None:
        for requested, other in [('1.4.0', '1.4.0-rc.2'), ('1.4.0-rc.2', '1.4.0')]:
            with self.subTest(requested=requested):
                os.environ['PRISMLINK_VERSION'] = requested
                self.linux_inputs(other)
                self.linux_inputs(requested)[2].unlink()
                with self.assertRaisesRegex(FileNotFoundError, 'rpm'):
                    self.package()
                self.assertFalse(self.out.exists())

    def test_linux_rejects_stale_or_wrong_arch_assets_before_copying(self) -> None:
        (self.root / 'Cargo.toml').write_text('[workspace.package]\nversion = "1.4.0"\n')
        self.linux_inputs('0.1.0')
        for name in (
            'prismlink-linux-arm64.tar.gz', 'prismlink-linux-arm64.deb',
            'prismlink-linux-arm64.rpm', 'prismlink-linux-arm64.AppImage',
        ):
            (self.src / name).write_text('wrong')
        for missing in self.linux_inputs('1.4.0'):
            with self.subTest(missing=missing.name):
                missing.unlink()
                with self.assertRaises(FileNotFoundError):
                    self.package()
                self.assertFalse(list(self.out.glob('*')))
                missing.write_text('1.4.0')

    def test_multiple_versions_without_workspace_or_requested_version_fail(self) -> None:
        self.linux_inputs('1.4.0')
        self.linux_inputs('1.5.0')
        with self.assertRaisesRegex(ValueError, 'Ambiguous'):
            self.package()

    def test_duplicate_current_output_is_ambiguous(self) -> None:
        os.environ['PRISMLINK_VERSION'] = '1.4.0'
        duplicate = self.linux_inputs('1.4.0')[-1]
        (self.src / 'previous').mkdir()
        (self.src / 'previous' / duplicate.name).write_text('duplicate')
        with self.assertRaisesRegex(ValueError, 'Ambiguous'):
            self.package()
        self.assertFalse(list(self.out.glob('*')))

    def test_windows_and_macos_workflow_canonical_names(self) -> None:
        for platform in ('windows-x64', 'macos-arm64'):
            with self.subTest(platform=platform):
                for suffix in package_artifacts.PLATFORMS[platform][1]:
                    (self.src / f'other{suffix}').write_text('unrelated')
                    (self.src / f'prismlink-{platform}{suffix}').write_text(platform)
                for exported in self.package(platform):
                    self.assertEqual(exported.read_text(), platform)

    def test_missing_relay_never_falls_back_to_desktop_or_other_arch(self) -> None:
        for name in (
            'prismlink-v1.4.0-linux-arm64.tar.gz', 'prismlink-linux-x64.tar.gz',
            'prismlink-relay-linux-x64.tar.gz', 'prismlink-v1.4.0-relay-linux-x64.tar.gz',
        ):
            (self.src / name).write_text('wrong')
        with self.assertRaises(FileNotFoundError):
            self.package('relay-linux-arm64')
        self.assertFalse(list(self.out.glob('*')))

    def test_relay_supports_in_place_workflow_names(self) -> None:
        self.out.mkdir()
        for platform in ('relay-linux-arm64', 'relay-linux-x64'):
            path = self.out / f'prismlink-{platform}.tar.gz'
            path.write_text(platform)
            exported = package_artifacts.package(self.root, platform, package_artifacts.PLATFORMS[platform][0])
            self.assertEqual(exported, [path])
            self.assertEqual(path.read_text(), platform)

    def test_android_rejects_invalid_names_missing_metadata_and_mismatched_native_libs(self) -> None:
        for name, abis in (
            ('debug/app-debug.apk', ('arm64-v8a',)),
            ('release/app-release-unsigned.apk', ('arm64-v8a',)),
            ('release/app-x86_64-release.apk', ('x86_64',)),
            ('release/app-release.apk', ('arm64-v8a',)),  # Missing Gradle metadata.
            ('release/app-arm64-v8a-release.apk', ('x86_64',)),
            ('release/app-arm64-v8a-release.apk', ('arm64-v8a', 'x86_64')),
            ('release/app-arm64-v8a-release.apk', ()),
        ):
            with self.subTest(name=name, abis=abis):
                apk = self.src / name
                write_apk(apk, *abis)
                with self.assertRaises(FileNotFoundError):
                    self.package('android-arm64')
                apk.unlink()

    def test_android_gradle_single_apk_requires_matching_release_metadata(self) -> None:
        (self.root / 'Cargo.toml').write_text('[workspace.package]\nversion = "1.4.0"\n')
        path = self.src / 'release/app-release.apk'
        for variant, version, abi in (
            ('debug', '1.4.0', 'arm64-v8a'),
            ('release', '0.1.0', 'arm64-v8a'),
            ('release', '1.4.0', 'x86_64'),
            ('release', '1.4.0', 'arm64-v8a'),
        ):
            with self.subTest(variant=variant, version=version, abi=abi):
                write_apk(path, abi)
                path.with_name('output-metadata.json').write_text(json.dumps({
                    'applicationId': 'com.crackrammer.prismlink',
                    'variantName': variant,
                    'elements': [{'versionName': version, 'outputFile': path.name}],
                }))
                if (variant, version, abi) == ('release', '1.4.0', 'arm64-v8a'):
                    exported = self.package('android-arm64')
                    self.assertEqual(exported[0].name, 'prismlink-v1.4.0-android-arm64.apk')
                    self.assertEqual(exported[0].read_bytes(), path.read_bytes())
                else:
                    with self.assertRaises(FileNotFoundError):
                        self.package('android-arm64')


if __name__ == '__main__':
    unittest.main()
