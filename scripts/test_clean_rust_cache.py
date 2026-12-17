#!/usr/bin/env python3
# SPDX-License-Identifier: MPL-2.0
"""Unit tests for scripts/clean_rust_cache.py."""
from __future__ import annotations

from contextlib import redirect_stderr
import io
from pathlib import Path
import sys
import tempfile
import unittest
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent))

import clean_rust_cache  # noqa: E402


class CleanRustCacheTests(unittest.TestCase):
    def _create_fake_targets(self, root: Path) -> None:
        (root / 'Cargo.toml').write_text('[workspace]\n', encoding='utf-8')
        tauri_dir = root / 'apps/desktop-launcher/src-tauri'
        tauri_dir.mkdir(parents=True)
        (tauri_dir / 'Cargo.toml').write_text('[package]\n', encoding='utf-8')

        for base in (root / 'target', tauri_dir / 'target'):
            (base / 'debug/incremental/crate_a').mkdir(parents=True)
            (base / 'debug/incremental/crate_a/cache.bin').write_bytes(b'x' * 100)
            (base / 'debug/deps').mkdir(parents=True)
            (base / 'debug/deps/bin_a').write_bytes(b'y' * 200)
            (base / 'release').mkdir(parents=True)
            (base / 'release/prismlink').write_bytes(b'z' * 50)

        (root / 'target/android-opus').mkdir(parents=True)
        (root / 'target/android-opus/libopus.a').write_bytes(b'o' * 80)

    def test_debug_mode_preserves_release_and_android_opus(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            self._create_fake_targets(root)

            dry = clean_rust_cache.execute_clean(root, mode='debug', dry_run=True)
            self.assertEqual(len(dry), 2)
            self.assertEqual(sum(a.bytes_reclaimed for a in dry), 600)
            self.assertTrue((root / 'target/debug').exists())

            done = clean_rust_cache.execute_clean(root, mode='debug', dry_run=False)
            self.assertEqual(sum(a.bytes_reclaimed for a in done), 600)
            self.assertFalse((root / 'target/debug').exists())
            self.assertFalse((root / 'apps/desktop-launcher/src-tauri/target/debug').exists())
            self.assertTrue((root / 'target/release/prismlink').is_file())
            self.assertTrue((root / 'target/android-opus/libopus.a').is_file())
            self.assertTrue((root / 'apps/desktop-launcher/src-tauri/target/release/prismlink').is_file())

    def test_incremental_mode_keeps_deps(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            self._create_fake_targets(root)

            done = clean_rust_cache.execute_clean(root, mode='incremental', dry_run=False)
            self.assertEqual(sum(a.bytes_reclaimed for a in done), 200)
            self.assertFalse((root / 'target/debug/incremental').exists())
            self.assertTrue((root / 'target/debug/deps/bin_a').is_file())
            self.assertFalse((root / 'apps/desktop-launcher/src-tauri/target/debug/incremental').exists())

    def test_all_mode_removes_entire_targets(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            self._create_fake_targets(root)

            done = clean_rust_cache.execute_clean(root, mode='all', dry_run=False)
            self.assertEqual(sum(a.bytes_reclaimed for a in done), 780)
            self.assertFalse((root / 'target').exists())
            self.assertFalse((root / 'apps/desktop-launcher/src-tauri/target').exists())

    def test_hardlink_is_counted_once(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            d = root / 'target/debug'
            (d / 'deps').mkdir(parents=True)
            original = d / 'deps/bin'
            original.write_bytes(b'a' * 1024)
            (d / 'bin').hardlink_to(original)
            self.assertEqual(clean_rust_cache.path_size_bytes(d), 1024)

    def test_sweep_requires_cargo_sweep_binary(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            self._create_fake_targets(root)
            buf = io.StringIO()
            with mock.patch('clean_rust_cache.shutil.which', return_value=None), redirect_stderr(buf):
                rc = clean_rust_cache.main(['--root', str(root), '--mode', 'sweep'])
            self.assertEqual(rc, 1)
            self.assertIn('cargo-sweep is not installed', buf.getvalue())


if __name__ == '__main__':
    unittest.main()
