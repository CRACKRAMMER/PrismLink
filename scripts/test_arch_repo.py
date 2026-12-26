#!/usr/bin/env python3
# SPDX-License-Identifier: MPL-2.0
"""Unit tests for packaging/arch/build_repo.py."""
from __future__ import annotations

import hashlib
from pathlib import Path
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'packaging' / 'arch'))

import build_repo  # noqa: E402


class ArchRepoTests(unittest.TestCase):
    def test_parse_arch_pkgname_and_normalize(self) -> None:
        self.assertEqual(build_repo.parse_arch_pkgname('prismlink-0.1.0-1-x86_64.pkg.tar.zst'), 'prismlink')
        self.assertEqual(build_repo.parse_arch_pkgname('prismlink-relay-0.1.0.local.2-1-x86_64.pkg.tar.zst'), 'prismlink-relay')
        self.assertEqual(build_repo.normalize_pkgver('v0.1.0-rc.1'), '0.1.0rc.1')
        self.assertEqual(build_repo.normalize_pkgver('v0.1.0'), '0.1.0')
        self.assertEqual(build_repo.normalize_pkgver('0.1.0-1'), '0.1.0pre.1')
        self.assertEqual(build_repo.normalize_pkgver('0.1.0-preview-beta.1'), '0.1.0preview.beta.1')

    def test_stage_defaults_to_matching_template_revisions(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            tarball = root / 'input.tar.gz'
            tarball.write_bytes(b'source')
            for package in build_repo.PACKAGES:
                template = root / 'packaging' / 'arch' / package / 'PKGBUILD'
                template.parent.mkdir(parents=True)
                template.write_text("pkgver=0.3.0\npkgrel=2\nsha256sums=('SKIP')\n")
            for version, override, expected in [('0.3.0', '', '2'), ('0.3.0', '3', '3'), ('0.3.1', None, '1')]:
                info = build_repo.stage_pkgbuilds(root, root / 'out', version, override, tarball)
                self.assertEqual(info['pkgrel'], expected)
                for package in build_repo.PACKAGES:
                    self.assertIn(f'pkgrel={expected}\n', (root / 'out' / package / 'PKGBUILD').read_text())
            template.write_text("pkgver=0.3.0\npkgrel=1\nsha256sums=('SKIP')\n")
            with self.assertRaisesRegex(ValueError, 'disagree'):
                build_repo.stage_pkgbuilds(root, root / 'out', '0.3.0', tarball=tarball)

    def test_stage_pkgbuilds_renders_tarball_and_hashes(self) -> None:
        repo_root = Path(__file__).resolve().parents[1]
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            tarball = tmp_path / 'fake.tar.gz'
            tarball.write_bytes(b'fake-source-tarball')
            expected_hash = hashlib.sha256(b'fake-source-tarball').hexdigest()
            out = tmp_path / 'staged'
            info = build_repo.stage_pkgbuilds(
                repo_root,
                out,
                version='v0.2.0-beta.1',
                pkgrel='2',
                tarball=tarball,
            )
            self.assertEqual(info['tag'], 'v0.2.0-beta.1')
            self.assertEqual(info['pkgver'], '0.2.0beta.1')
            self.assertEqual(info['pkgrel'], '2')
            self.assertEqual(info['sha256'], expected_hash)
            for pkg in build_repo.PACKAGES:
                rendered = (out / pkg / 'PKGBUILD').read_text(encoding='utf-8')
                self.assertIn('pkgver=0.2.0beta.1', rendered)
                self.assertIn('pkgrel=2', rendered)
                self.assertIn('_sourcever=${pkgver}', rendered)
                self.assertIn('source=("PrismLink-${pkgver}.tar.gz")', rendered)
                self.assertIn(f"sha256sums=('{expected_hash}')", rendered)
                self.assertTrue((out / pkg / 'PrismLink-0.2.0beta.1.tar.gz').is_file())

    def test_build_site_incremental_merge_and_symlink_dereference(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            existing = tmp_path / 'existing'
            existing_arch = existing / 'arch' / 'x86_64'
            existing_arch.mkdir(parents=True)
            (existing / 'CNAME').write_text('arch.example.org\n', encoding='utf-8')
            (existing_arch / 'otherpkg-2.0.0-1-x86_64.pkg.tar.zst').write_bytes(b'otherpkg')
            (existing_arch / 'prismlink-0.0.9-1-x86_64.pkg.tar.zst').write_bytes(b'old-prismlink')

            new_pkgs = tmp_path / 'new_pkgs'
            new_pkgs.mkdir()
            (new_pkgs / 'prismlink-0.1.0-1-x86_64.pkg.tar.zst').write_bytes(b'new-prismlink')
            (new_pkgs / 'prismlink-relay-0.1.0-1-x86_64.pkg.tar.zst').write_bytes(b'new-relay')

            site = tmp_path / 'site'
            result = build_repo.build_site(
                pkg_dir=new_pkgs,
                site_dir=site,
                arch='x86_64',
                repo_name='crackrammer',
                pages_url='https://crackrammer.github.io/arch-repo',
                version='0.1.0',
                commit='abc1234',
                skip_repo_add=True,
                existing_site_dir=existing,
            )
            self.assertEqual(
                result['packages'],
                [
                    'otherpkg-2.0.0-1-x86_64.pkg.tar.zst',
                    'prismlink-0.1.0-1-x86_64.pkg.tar.zst',
                    'prismlink-relay-0.1.0-1-x86_64.pkg.tar.zst',
                ],
            )
            site_arch = site / 'arch' / 'x86_64'
            self.assertFalse((site_arch / 'prismlink-0.0.9-1-x86_64.pkg.tar.zst').exists())
            self.assertTrue((site_arch / 'otherpkg-2.0.0-1-x86_64.pkg.tar.zst').is_file())
            self.assertTrue((site / '.nojekyll').is_file())
            self.assertTrue((site / 'CNAME').is_file())
            self.assertIn('[crackrammer]', (site / 'index.html').read_text(encoding='utf-8'))

            # Test symlink dereferencing directly
            (site_arch / 'crackrammer.db.tar.gz').write_bytes(b'db-bytes')
            (site_arch / 'crackrammer.db').symlink_to('crackrammer.db.tar.gz')
            (site_arch / 'crackrammer.db.tar.gz.old').write_bytes(b'old-db')
            replaced = build_repo.dereference_repo_symlinks(site_arch)
            self.assertEqual(replaced, ['crackrammer.db'])
            self.assertFalse((site_arch / 'crackrammer.db').is_symlink())
            self.assertEqual((site_arch / 'crackrammer.db').read_bytes(), b'db-bytes')
            self.assertFalse((site_arch / 'crackrammer.db.tar.gz.old').exists())


if __name__ == '__main__':
    unittest.main()
