#!/usr/bin/env python3
# SPDX-License-Identifier: MPL-2.0
"""Build a standalone portable Linux archive for prismlink-relay."""
from __future__ import annotations

import argparse
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile

RELAY_TARGETS: dict[str, str] = {
    'x86_64-unknown-linux-gnu': 'linux-x64',
    'aarch64-unknown-linux-gnu': 'linux-arm64',
}
SEMVER_RE = re.compile(r'^\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?$')


def detect_host_triple() -> str:
    output = subprocess.check_output(['rustc', '-vV'], text=True)
    for line in output.splitlines():
        if line.startswith('host: '):
            return line.split(': ', 1)[1].strip()
    raise RuntimeError('Unable to detect host Rust triple from rustc -vV')


def resolve_commit(root: Path) -> str:
    env_sha = os.environ.get('GITHUB_SHA', '').strip()
    if env_sha:
        return env_sha
    res = subprocess.run(
        ['git', '-C', str(root), 'rev-parse', 'HEAD'],
        capture_output=True,
        text=True,
        check=False,
    )
    if res.returncode == 0 and res.stdout.strip():
        return res.stdout.strip()
    return 'local'


def _check_relay_binary(path: Path, platform: str) -> None:
    """Check ELF class, byte order and machine before labelling an archive."""
    with path.open('rb') as binary:
        header = binary.read(64)
    machine = {'linux-x64': 62, 'linux-arm64': 183}[platform]
    if (len(header) != 64 or header[:7] != b'\x7fELF\x02\x01\x01'
            or int.from_bytes(header[16:18], 'little') not in (2, 3)
            or int.from_bytes(header[18:20], 'little') != machine):
        raise ValueError(f'Expected a {platform} ELF binary at {path}')


def build_relay(
    root: Path,
    *,
    target: str = 'x86_64-unknown-linux-gnu',
    platform: str | None = None,
    version: str | None = None,
    output_dir: Path | None = None,
    skip_build: bool = False,
    binary: Path | None = None,
) -> Path:
    if target not in RELAY_TARGETS:
        raise ValueError(f'Unsupported relay target {target!r} (expected one of {sorted(RELAY_TARGETS)})')
    resolved_platform = RELAY_TARGETS[target]
    if platform is not None and platform != resolved_platform:
        raise ValueError(f'Platform {platform!r} does not match target {target!r}')
    if binary is not None and not skip_build:
        raise ValueError('--binary requires --skip-build')
    clean_version: str | None = None
    if version is not None and version.strip():
        clean_version = version.strip().lstrip('vV')
        if not SEMVER_RE.fullmatch(clean_version):
            raise ValueError(f'Invalid release version: {version!r}')

    env = os.environ.copy()
    if target == 'aarch64-unknown-linux-gnu':
        env.setdefault('CC_aarch64_unknown_linux_gnu', 'aarch64-linux-gnu-gcc')
        env.setdefault('CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER', 'aarch64-linux-gnu-gcc')

    if not skip_build:
        subprocess.run(
            ['cargo', 'build', '--release', '--locked', '--target', target, '--bin', 'prismlink-relay'],
            cwd=str(root),
            env=env,
            check=True,
        )

    target_dir = root / env.get('CARGO_TARGET_DIR', 'target')
    binary_path = target_dir / target / 'release' / 'prismlink-relay'
    if binary is not None:
        binary_path = root / binary
    elif skip_build and not binary_path.is_file() and target == detect_host_triple():
        binary_path = target_dir / 'release' / 'prismlink-relay'
    _check_relay_binary(binary_path, resolved_platform)

    out_dir = output_dir if output_dir is not None else (root / 'artifacts')
    if not out_dir.is_absolute():
        out_dir = root / out_dir
    out_dir.mkdir(parents=True, exist_ok=True)

    folder_name = f'prismlink-relay-{resolved_platform}'
    archive_name = (
        f'prismlink-v{clean_version}-relay-{resolved_platform}.tar.gz'
        if clean_version
        else f'{folder_name}.tar.gz'
    )
    archive_path = out_dir / archive_name

    with tempfile.TemporaryDirectory(prefix='prismlink-relay-stage-') as tmp_dir:
        stage = Path(tmp_dir) / folder_name
        stage.mkdir(parents=True, exist_ok=True)

        staged_bin = stage / 'prismlink-relay'
        shutil.copy2(binary_path, staged_bin)
        staged_bin.chmod(0o755)

        for rel_src, dst_name in (
            ('packaging/relay/prismlink-relay.service', 'prismlink-relay.service'),
            ('packaging/relay/Dockerfile.prebuilt', 'Dockerfile'),
            ('packaging/relay/README.md', 'README.md'),
            ('LICENSE', 'LICENSE'),
        ):
            shutil.copy2(root / rel_src, stage / dst_name)

        (stage / 'SOURCE_COMMIT.txt').write_text(resolve_commit(root) + '\n', encoding='utf-8')

        tmp_archive = archive_path.with_name(f'.{archive_path.name}.tmp.{os.getpid()}')
        with tarfile.open(tmp_archive, 'w:gz') as tar:
            tar.add(stage, arcname=folder_name)
        os.replace(tmp_archive, archive_path)

    return archive_path


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        '--target',
        default='x86_64-unknown-linux-gnu',
        choices=tuple(RELAY_TARGETS),
        help='Rust target triple to build (default: x86_64-unknown-linux-gnu)',
    )
    parser.add_argument('--platform', default=None, help='Archive platform suffix (e.g. linux-x64, linux-arm64)')
    parser.add_argument('--version', default=None, help='Optional release version prefix (e.g. 0.3.0 -> prismlink-v0.3.0-relay-...)')
    parser.add_argument('--output-dir', type=Path, default=None, help='Destination directory for .tar.gz')
    parser.add_argument('--binary', type=Path, help='Explicit relay executable for --skip-build')
    parser.add_argument('--skip-build', action='store_true', help='Reuse existing release binary instead of rebuilding')
    args = parser.parse_args(argv)

    root = Path(__file__).resolve().parents[1]
    archive = build_relay(
        root,
        target=args.target,
        platform=args.platform,
        version=args.version,
        output_dir=args.output_dir,
        skip_build=args.skip_build,
        binary=args.binary,
    )
    print(archive)
    return 0


if __name__ == '__main__':
    raise SystemExit(main())
