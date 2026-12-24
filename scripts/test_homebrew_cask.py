#!/usr/bin/env python3
# SPDX-License-Identifier: MPL-2.0
"""Unit tests for scripts/update_homebrew_cask.py."""
from __future__ import annotations

from pathlib import Path
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))

import update_homebrew_cask  # noqa: E402


class HomebrewCaskTests(unittest.TestCase):
    def test_parse_checksums_and_update_cask(self) -> None:
        digest = 'a' * 64
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            sums = root / 'SHA256SUMS.txt'
            sums.write_text(
                f'{digest}  prismlink-v0.3.0-macos-arm64.dmg\n'
                f'{"b" * 64}  prismlink-v0.3.0-linux-x64.tar.gz\n',
                encoding='utf-8',
            )
            parsed = update_homebrew_cask.parse_checksums_file(sums)
            self.assertEqual(parsed['prismlink-v0.3.0-macos-arm64.dmg'], digest)

            tap_dir = root / 'homebrew-tap'
            self.assertEqual(
                update_homebrew_cask.main([
                    '--tap-dir', str(tap_dir),
                    '--version', 'v0.3.0',
                    '--repo', 'CRACKRAMMER/PrismLink',
                    '--checksums', str(sums),
                ]),
                0,
            )
            cask_path = tap_dir / 'Casks' / 'prismlink.rb'
            content = cask_path.read_text(encoding='utf-8')
            self.assertIn('cask "prismlink"', content)
            self.assertIn('version "0.3.0"', content)
            self.assertIn(f'sha256 "{digest}"', content)
            self.assertIn('https://github.com/CRACKRAMMER/PrismLink/releases/download/v#{version}/prismlink-v#{version}-macos-arm64.dmg', content)
            self.assertIn('depends_on macos: :monterey', content)
            self.assertNotIn('>= :monterey', content)
            self.assertNotIn('--no-quarantine', content)
            self.assertIn('postflight do', content)
            self.assertIn('"/usr/bin/xattr"', content)
            self.assertIn('"#{appdir}/PrismLink.app"', content)
            self.assertIn('PrismLinkVirtualMic.driver', content)
            self.assertIn('as the PrismLink desktop user', content)
            self.assertIn('macOS 12.3 or newer', content)

            # Backward-compatible fallback for older releases with unversioned DMG asset.
            legacy_sums = root / 'SHA256SUMS.legacy.txt'
            legacy_sums.write_text(f'{digest}  prismlink-macos-arm64.dmg\n', encoding='utf-8')
            self.assertEqual(
                update_homebrew_cask.main([
                    '--tap-dir', str(tap_dir),
                    '--version', 'v0.2.2',
                    '--repo', 'CRACKRAMMER/PrismLink',
                    '--checksums', str(legacy_sums),
                ]),
                0,
            )
            legacy_content = cask_path.read_text(encoding='utf-8')
            self.assertIn('https://github.com/CRACKRAMMER/PrismLink/releases/download/v#{version}/prismlink-macos-arm64.dmg', legacy_content)


if __name__ == '__main__':
    unittest.main()
