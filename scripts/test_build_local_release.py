#!/usr/bin/env python3
# SPDX-License-Identifier: MPL-2.0
"""Unit tests for scripts/build_local_release.py."""
from __future__ import annotations

import os
import shutil
import subprocess
from pathlib import Path
import sys
import tempfile
import unittest
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent))

import build_local_release  # noqa: E402


class BuildLocalReleaseTests(unittest.TestCase):
    def test_compute_android_version_code_monotonic(self) -> None:
        local_1 = build_local_release.compute_android_version_code('0.1.0', 1)
        local_2 = build_local_release.compute_android_version_code('0.1.0', 2)
        official = build_local_release.compute_android_version_code('0.1.0', None)
        next_patch = build_local_release.compute_android_version_code('0.1.1', 1)
        self.assertEqual(local_1, 100_001)
        self.assertEqual(local_2, 100_002)
        self.assertEqual(official, 100_999)
        self.assertLess(local_1, local_2)
        self.assertLess(local_2, official)
        self.assertLess(official, next_patch)

    def test_next_local_build_seq_increments_and_resets_on_version_change(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            state = Path(tmp) / '.local_build_seq.json'
            self.assertEqual(build_local_release.next_local_build_seq(state, '0.1.0'), 1)
            self.assertEqual(build_local_release.next_local_build_seq(state, '0.1.0'), 2)
            self.assertEqual(build_local_release.next_local_build_seq(state, '0.2.0'), 1)

    def test_arch_revisions_keep_local_below_release(self) -> None:
        with tempfile.TemporaryDirectory() as tmp, \
                mock.patch.object(build_local_release, '_ensure_linux_binaries'), \
                mock.patch.object(build_local_release, 'build_arch_packages', return_value=[]) as package:
            ordered = []
            for base, seq, version, revision in (
                ('0.1.7-rc.2', 1, '0.1.7rc.2', '0.1'),
                ('0.1.7-rc.2', None, '0.1.7rc.2', '1'),
                ('0.1.7', 1, '0.1.7', '0.1'),
                ('0.1.7', 2, '0.1.7', '0.2'),
                ('0.1.7', 998, '0.1.7', '0.998'),
                ('0.1.7', None, '0.1.7', '1'),
                ('0.1.8', 1, '0.1.8', '0.1'),
            ):
                args = ['--version', base, '--targets', 'arch', '--output-dir', tmp]
                args += ['--release-version'] if seq is None else ['--local-seq', str(seq)]
                self.assertEqual(build_local_release.main(args), 0)
                self.assertEqual(package.call_args.kwargs['pkgver'], version)
                self.assertEqual(package.call_args.kwargs['pkgrel'], revision)
                ordered.append(f'{version}-{revision}')
            if shutil.which('vercmp'):
                for older, newer in zip(ordered, ordered[1:]):
                    result = subprocess.check_output(['vercmp', older, newer], text=True)
                    self.assertLess(int(result), 0, f'{older} must be older than {newer}')

    def test_rpm_release_and_prerelease_use_distinct_versions(self) -> None:
        def package(_args, *, cwd, env):
            Path(env['PRISMLINK_RPM_OUT']).touch()

        with tempfile.TemporaryDirectory() as tmp, \
                mock.patch.object(build_local_release, '_ensure_linux_binaries'), \
                mock.patch.object(build_local_release, 'run', side_effect=package) as run:
            for base, version in [('1.4.0-rc.2', '1.4.0~rc.2'), ('1.4.0', '1.4.0')]:
                for flags, revision in [(['--local-seq', '5'], '0.local.5'), (['--release-version'], '1')]:
                    args = ['--version', base, '--targets', 'linux-rpm', '--output-dir', tmp, *flags]
                    self.assertEqual(build_local_release.main(args), 0)
                    env = run.call_args.kwargs['env']
                    self.assertEqual(env['PRISMLINK_VERSION'], base)
                    self.assertEqual(env['PRISMLINK_RPM_RELEASE'], revision)
                    arch = build_local_release.py_platform.machine()
                    self.assertEqual(Path(env['PRISMLINK_RPM_OUT']).name, f'prismlink-{version}-{revision}.{arch}.rpm')

    def test_format_versioned_artifact_name(self) -> None:
        self.assertEqual(
            build_local_release.format_versioned_artifact_name('v0.1.0-local.3', 'android-arm64.apk'),
            'prismlink-v0.1.0-local.3-android-arm64.apk',
        )

    def test_has_android_release_signing_detects_local_keystore_properties(self) -> None:
        old_env = {k: os.environ.pop(k, None) for k in (
            'ANDROID_KEYSTORE_PATH',
            'ANDROID_KEYSTORE_PASSWORD',
            'ANDROID_KEY_ALIAS',
            'ANDROID_KEY_PASSWORD',
        )}
        try:
            with tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp)
                self.assertFalse(build_local_release.has_android_release_signing(root))
                (root / 'keystore').mkdir()
                (root / 'keystore/keystore.properties').write_text('storeFile=release.jks\n', encoding='utf-8')
                self.assertTrue(build_local_release.has_android_release_signing(root))
        finally:
            for k, v in old_env.items():
                if v is not None:
                    os.environ[k] = v

    def test_write_checksums_excludes_dotfiles_and_self(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp)
            (out / '.local_build_seq.json').write_text('{"seq":1}\n', encoding='utf-8')
            (out / 'prismlink-v0.1.0-local.1-android-arm64.apk').write_bytes(b'apk')
            (out / 'prismlink-0.1.0.local.1-1-x86_64.pkg.tar.zst').write_bytes(b'pkg')
            sum_file = build_local_release.write_checksums(out)
            content = sum_file.read_text(encoding='utf-8')
            self.assertNotIn('.local_build_seq.json', content)
            self.assertNotIn('SHA256SUMS.txt', content)
            self.assertEqual(len(content.splitlines()), 2)

    def test_find_appimage_tool_and_runtime_from_cache(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            cache = Path(tmp)
            plugin = cache / 'linuxdeploy-plugin-appimage.AppImage'
            plugin.write_bytes(b'\x7fELFtool')
            plugin.chmod(0o755)
            runtime = cache / 'runtime-x86_64'
            runtime.write_bytes(b'\x7fELF' + b'\x00' * 120_000)

            old_path = os.environ.get('PATH', '')
            old_rt = os.environ.pop('LDAI_RUNTIME_FILE', None)
            try:
                os.environ['PATH'] = str(cache / 'empty-bin')
                self.assertEqual(build_local_release.find_appimage_tool('x86_64', cache_dir=cache), plugin)
                self.assertEqual(build_local_release.find_appimage_runtime('x86_64', cache_dir=cache), runtime)
            finally:
                os.environ['PATH'] = old_path
                if old_rt is not None:
                    os.environ['LDAI_RUNTIME_FILE'] = old_rt


if __name__ == '__main__':
    unittest.main()
