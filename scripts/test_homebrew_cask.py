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
                f'{digest}  prismlink-macos-arm64.dmg\n'
                f'{"b" * 64}  prismlink-linux-x64.tar.gz\n',
                encoding='utf-8',
            )
            parsed = update_homebrew_cask.parse_checksums_file(sums)
            self.assertEqual(parsed['prismlink-macos-arm64.dmg'], digest)

            tap_dir = root / 'homebrew-tap'
            cask_path = update_homebrew_cask.update_tap_cask(
                tap_dir=tap_dir,
                version='v0.1.0',
                sha256=parsed['prismlink-macos-arm64.dmg'],
                repo='CRACKRAMMER/PrismLink',
            )
            self.assertEqual(cask_path, tap_dir / 'Casks' / 'prismlink.rb')
            content = cask_path.read_text(encoding='utf-8')
            self.assertIn('cask "prismlink"', content)
            self.assertIn('version "0.1.0"', content)
            self.assertIn(f'sha256 "{digest}"', content)
            self.assertIn('https://github.com/CRACKRAMMER/PrismLink/releases/download/v#{version}/prismlink-macos-arm64.dmg', content)
            self.assertIn('depends_on macos: :monterey', content)
            self.assertNotIn('>= :monterey', content)
            self.assertNotIn('--no-quarantine', content)
            self.assertIn('postflight do', content)
            self.assertIn('"/usr/bin/xattr"', content)
            self.assertIn('"#{appdir}/PrismLink.app"', content)
            self.assertIn('PrismLinkVirtualMic.driver', content)
            self.assertIn('as the PrismLink desktop user', content)
            self.assertIn('macOS 12.3 or newer', content)


if __name__ == '__main__':
    unittest.main()
