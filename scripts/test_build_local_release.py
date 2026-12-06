#!/usr/bin/env python3
# SPDX-License-Identifier: MPL-2.0
"""Unit tests for scripts/build_local_release.py."""
from __future__ import annotations

import os
from pathlib import Path
import sys
import tempfile
import unittest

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
