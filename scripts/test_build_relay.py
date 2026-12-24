# SPDX-License-Identifier: MPL-2.0
"""Verify the release payload without access to container engines or compilers."""
import json
import os
from pathlib import Path
import shutil
import sys
import tarfile
import tempfile
import unittest
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent))
import build_local_release as local  # noqa: E402
import build_relay as relay  # noqa: E402

ROOT = Path(__file__).resolve().parents[1]


def elf(machine: int, payload: bytes = b'') -> bytes:
    return b'\x7fELF\x02\x01\x01' + bytes(9) + b'\x03\x00' + machine.to_bytes(2, 'little') + bytes(44) + payload


class RelayPackageTests(unittest.TestCase):
    def setUp(self) -> None:
        tmp = tempfile.TemporaryDirectory(prefix='relay release ')
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        shutil.copytree(ROOT / 'packaging/relay', self.root / 'packaging/relay')
        shutil.copyfile(ROOT / 'LICENSE', self.root / 'LICENSE')
        (self.root / 'scripts').mkdir()
        shutil.copyfile(ROOT / 'scripts/build_relay.py', self.root / 'scripts/build_relay.py')
        patch = mock.patch.dict(os.environ, {'GITHUB_SHA': 'fixture', 'CARGO_TARGET_DIR': 'target'})
        patch.start()
        self.addCleanup(patch.stop)

    def write_binary(self, data: bytes, target: str = '') -> Path:
        path = self.root / 'target' / target / 'release' / 'prismlink-relay'
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(data)
        return path

    def test_deployable_payload_for_each_arch(self) -> None:
        for target, platform, machine in [
            ('x86_64-unknown-linux-gnu', 'linux-x64', 62),
            ('aarch64-unknown-linux-gnu', 'linux-arm64', 183),
        ]:
            self.write_binary(elf(machine), target)
            path = relay.build_relay(self.root, target=target, version='0.3.0', skip_build=True)
            self.assertEqual(path.name, f'prismlink-v0.3.0-relay-{platform}.tar.gz')
            with tarfile.open(path) as archive:
                prefix = f'prismlink-relay-{platform}/'
                dockerfile = archive.extractfile(prefix + 'Dockerfile').read().decode()
                # An external Dockerfile frontend forces an extra registry lookup even
                # when the base image is already loaded on an offline server.
                self.assertNotRegex(dockerfile, r'(?im)^\s*#\s*syntax\s*=')
                self.assertEqual(
                    [line.strip() for line in dockerfile.splitlines()
                     if line.strip().upper().startswith(('FROM ', 'RUN ', 'ADD '))],
                    ['FROM debian:bookworm-slim'],
                )
                self.assertNotIn('cargo build', dockerfile)
                self.assertIn('COPY --chmod=0755 prismlink-relay /usr/local/bin/prismlink-relay', dockerfile)
                entrypoint = next(line for line in dockerfile.splitlines() if line.startswith('ENTRYPOINT '))
                self.assertEqual(json.loads(entrypoint.split(' ', 1)[1]), ['/usr/local/bin/prismlink-relay'])
                self.assertIn('48995/tcp 48995/udp', dockerfile)
                self.assertEqual(archive.getmember(prefix + 'prismlink-relay').mode, 0o755)
                self.assertEqual(archive.extractfile(prefix + 'prismlink-relay').read(), elf(machine))
                self.assertIn(b'docker build', archive.extractfile(prefix + 'README.md').read())
                self.assertIn(b'ExecStart=/usr/bin/prismlink-relay', archive.extractfile(prefix + 'prismlink-relay.service').read())
                self.assertEqual(archive.extractfile(prefix + 'SOURCE_COMMIT.txt').read(), b'fixture\n')

    def test_rejects_mislabeled_and_incomplete_inputs(self) -> None:
        with self.assertRaises(ValueError):
            relay.build_relay(self.root, platform='linux-arm64', skip_build=True)
        for data in [b'not ELF', elf(183), elf(62)[:19]]:
            binary = self.write_binary(data)
            with self.assertRaises(ValueError):
                relay.build_relay(self.root, binary=binary, skip_build=True)
        binary = self.write_binary(elf(62))
        (self.root / 'packaging/relay/Dockerfile.prebuilt').unlink()
        with self.assertRaises(FileNotFoundError):
            relay.build_relay(self.root, binary=binary, skip_build=True)
        self.assertEqual(list(self.root.rglob('*.tar.gz')), [])

    def test_local_relay_uses_native_output_even_with_stale_target_build(self) -> None:
        self.write_binary(elf(62, b'old'), 'x86_64-unknown-linux-gnu')
        self.write_binary(elf(62, b'current'))
        with mock.patch.object(local, 'ROOT', self.root), \
                mock.patch.object(local.py_platform, 'system', return_value='Linux'), \
                mock.patch.object(local.py_platform, 'machine', return_value='x86_64'), \
                mock.patch.object(local, '_ensure_linux_binaries', side_effect=AssertionError('desktop build')):
            local.main(['--version', '1.4.0', '--targets', 'relay', '--release-version', '--skip-build'])
        path = self.root / 'releases/prismlink-v1.4.0-relay-linux-x64.tar.gz'
        with tarfile.open(path) as archive:
            self.assertEqual(archive.extractfile('prismlink-relay-linux-x64/prismlink-relay').read(), elf(62, b'current'))

    def test_mixed_build_uses_new_binaries_with_custom_cargo_target_dir(self) -> None:
        shutil.copytree(ROOT / 'packaging/linux', self.root / 'packaging/linux')
        self.write_binary(elf(62, b'old'))
        launcher = self.root / 'apps/desktop-launcher/src-tauri/target/release/prismlink'
        launcher.parent.mkdir(parents=True)
        launcher.write_bytes(elf(62, b'old'))
        run = local.run

        def simulate_build(cmd, *, cwd, env=None):
            if cmd[0] == 'pnpm':
                return
            if cmd[0] != 'cargo':
                return run(cmd, cwd=cwd, env=env)
            target = cmd[cmd.index('--target-dir') + 1] if '--target-dir' in cmd else os.environ['CARGO_TARGET_DIR']
            binary = Path(target) / 'release' / cmd[cmd.index('--bin') + 1]
            binary.parent.mkdir(parents=True, exist_ok=True)
            binary.write_bytes(elf(62, b'new'))

        with mock.patch.object(local, 'ROOT', self.root), \
                mock.patch.object(local.py_platform, 'system', return_value='Linux'), \
                mock.patch.object(local.py_platform, 'machine', return_value='x86_64'), \
                mock.patch.object(local, 'run', side_effect=simulate_build), \
                mock.patch.dict(os.environ, {'CARGO_TARGET_DIR': str(self.root / 'custom')}):
            local.main(['--version', '1.4.0', '--targets', 'linux-tarball,relay', '--release-version'])
        for suffix, files in [
            ('linux-x64', ['prismlink-v1.4.0-linux-x64/bin/prismlink', 'prismlink-v1.4.0-linux-x64/bin/prismlink-relay']),
            ('relay-linux-x64', ['prismlink-relay-linux-x64/prismlink-relay']),
        ]:
            with tarfile.open(self.root / f'releases/prismlink-v1.4.0-{suffix}.tar.gz') as archive:
                for name in files:
                    self.assertEqual(archive.extractfile(name).read(), elf(62, b'new'), name)


if __name__ == '__main__':
    unittest.main()
