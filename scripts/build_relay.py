#!/usr/bin/env python3
# SPDX-License-Identifier: MPL-2.0
"""Build a standalone portable Linux archive for prismlink-relay."""
from __future__ import annotations

import argparse
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tarfile
import tempfile

RELAY_TARGETS: dict[str, str] = {
    'x86_64-unknown-linux-gnu': 'linux-x64',
    'aarch64-unknown-linux-gnu': 'linux-arm64',
}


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


def _locate_relay_binary(root: Path, target: str) -> Path:
    candidates = [root / 'target' / target / 'release' / 'prismlink-relay']
    try:
        if target == detect_host_triple():
            candidates.append(root / 'target' / 'release' / 'prismlink-relay')
    except Exception:
        pass
    for candidate in candidates:
        if candidate.is_file():
            return candidate
    raise FileNotFoundError(
        f'Prebuilt prismlink-relay binary not found in: {", ".join(str(c) for c in candidates)}'
    )


def build_relay(
    root: Path,
    *,
    target: str = 'x86_64-unknown-linux-gnu',
    platform: str | None = None,
    output_dir: Path | None = None,
    skip_build: bool = False,
) -> Path:
    if target not in RELAY_TARGETS:
        raise ValueError(f'Unsupported relay target {target!r} (expected one of {sorted(RELAY_TARGETS)})')
    resolved_platform = platform or RELAY_TARGETS[target]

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

    binary_path = _locate_relay_binary(root, target)

    out_dir = output_dir if output_dir is not None else (root / 'artifacts')
    if not out_dir.is_absolute():
        out_dir = root / out_dir
    out_dir.mkdir(parents=True, exist_ok=True)

    folder_name = f'prismlink-relay-{resolved_platform}'
    archive_path = out_dir / f'{folder_name}.tar.gz'

    with tempfile.TemporaryDirectory(prefix='prismlink-relay-stage-') as tmp_dir:
        stage = Path(tmp_dir) / folder_name
        stage.mkdir(parents=True, exist_ok=True)

        staged_bin = stage / 'prismlink-relay'
        shutil.copy2(binary_path, staged_bin)
        staged_bin.chmod(0o755)

        for rel_src, dst_name in (
            ('packaging/relay/prismlink-relay.service', 'prismlink-relay.service'),
            ('packaging/relay/Dockerfile', 'Dockerfile'),
        ):
            src_path = root / rel_src
            if src_path.is_file():
                shutil.copy2(src_path, stage / dst_name)

        for optional_doc in ('README.md', 'LICENSE'):
            doc_path = root / optional_doc
            if doc_path.is_file():
                shutil.copy2(doc_path, stage / optional_doc)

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
    parser.add_argument('--output-dir', type=Path, default=None, help='Destination directory for .tar.gz')
    parser.add_argument('--skip-build', action='store_true', help='Reuse existing release binary instead of rebuilding')
    args = parser.parse_args(argv)

    root = Path(__file__).resolve().parents[1]
    archive = build_relay(
        root,
        target=args.target,
        platform=args.platform,
        output_dir=args.output_dir,
        skip_build=args.skip_build,
    )
    print(archive)
    return 0


if __name__ == '__main__':
    raise SystemExit(main())
