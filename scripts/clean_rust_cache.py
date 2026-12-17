#!/usr/bin/env python3
# SPDX-License-Identifier: MPL-2.0
"""Clean PrismLink's Rust build caches across the workspace and Tauri launcher."""
from __future__ import annotations

import argparse
from dataclasses import dataclass
import os
from pathlib import Path
import shutil
import subprocess
import sys

TARGET_MANIFESTS: tuple[tuple[str, str], ...] = (
    ('workspace', 'Cargo.toml'),
    ('desktop-launcher', 'apps/desktop-launcher/src-tauri/Cargo.toml'),
)


@dataclass(frozen=True)
class CleanAction:
    label: str
    path: Path
    bytes_reclaimed: int


def format_bytes(num_bytes: int) -> str:
    value = float(num_bytes)
    for unit in ('B', 'KiB', 'MiB', 'GiB', 'TiB'):
        if value < 1024.0 or unit == 'TiB':
            return f'{int(value)} B' if unit == 'B' else f'{value:.2f} {unit}'
        value /= 1024.0
    return f'{num_bytes} B'


def path_size_bytes(path: Path) -> int:
    """Compute disk usage under *path*, deduplicating hardlinks like ``du``."""
    if not path.exists() and not path.is_symlink():
        return 0
    seen_inodes: set[tuple[int, int]] = set()
    stack: list[Path] = [path]
    total = 0
    while stack:
        current = stack.pop()
        try:
            st = current.lstat()
        except OSError:
            continue
        if current.is_symlink():
            total += st.st_size
            continue
        if current.is_dir():
            try:
                with os.scandir(current) as it:
                    for entry in it:
                        stack.append(Path(entry.path))
            except OSError:
                continue
            continue
        key = (st.st_dev, st.st_ino)
        if key in seen_inodes:
            continue
        seen_inodes.add(key)
        total += st.st_size
    return total


def target_dirs_for_root(root: Path) -> list[tuple[str, Path, Path]]:
    items: list[tuple[str, Path, Path]] = []
    for label, rel_manifest in TARGET_MANIFESTS:
        manifest = root / rel_manifest
        items.append((label, manifest, manifest.parent / 'target'))
    return items


def plan_clean(root: Path, mode: str) -> list[CleanAction]:
    if mode not in {'debug', 'incremental', 'all'}:
        raise ValueError(f'Unsupported clean mode {mode!r}')

    actions: list[CleanAction] = []
    for label, _, target_dir in target_dirs_for_root(root):
        if mode == 'all':
            candidates = [target_dir]
        elif mode == 'debug':
            candidates = [target_dir / 'debug']
        else:
            candidates = [target_dir / 'debug' / 'incremental', target_dir / 'release' / 'incremental']

        for candidate in candidates:
            if candidate.exists() or candidate.is_symlink():
                actions.append(
                    CleanAction(
                        label=label,
                        path=candidate,
                        bytes_reclaimed=path_size_bytes(candidate),
                    )
                )
    return actions


def execute_clean(root: Path, *, mode: str = 'debug', dry_run: bool = False) -> list[CleanAction]:
    actions = plan_clean(root, mode)
    if dry_run:
        return actions
    for action in actions:
        if action.path.is_symlink() or action.path.is_file():
            action.path.unlink(missing_ok=True)
        elif action.path.exists():
            shutil.rmtree(action.path)
    return actions


def run_cargo_sweep(root: Path, *, days: int, dry_run: bool = False) -> list[Path]:
    if days < 0:
        raise ValueError(f'--days must be >= 0, got {days}')
    sweep_bin = shutil.which('cargo-sweep')
    if not sweep_bin:
        raise FileNotFoundError(
            'cargo-sweep is not installed. Install with `cargo install cargo-sweep`, '
            'or use `--mode debug` / `--mode incremental`.'
        )

    swept_dirs: list[Path] = []
    for _, manifest, target_dir in target_dirs_for_root(root):
        if not manifest.is_file() or not target_dir.exists():
            continue
        cmd = [sweep_bin, 'sweep', '--time', str(days)]
        if dry_run:
            cmd.append('--dry-run')
        subprocess.run(cmd, cwd=str(manifest.parent), check=True)
        swept_dirs.append(target_dir)
    return swept_dirs


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description='Clean PrismLink Rust build caches (root workspace + desktop-launcher Tauri).'
    )
    parser.add_argument(
        '--mode',
        choices=('debug', 'incremental', 'all', 'sweep'),
        default='debug',
        help=(
            'debug: remove target/debug in both targets (keeps release & android-opus); '
            'incremental: remove only incremental caches; '
            'all: remove both target directories completely; '
            'sweep: run `cargo sweep --time DAYS` on both manifests.'
        ),
    )
    parser.add_argument(
        '--days',
        type=int,
        default=7,
        help='Age threshold in days when --mode sweep is used (default: 7).',
    )
    parser.add_argument(
        '--dry-run',
        action='store_true',
        help='Show what would be removed and how much space would be reclaimed without deleting.',
    )
    parser.add_argument(
        '--root',
        type=Path,
        default=Path(__file__).resolve().parent.parent,
        help=argparse.SUPPRESS,
    )
    args = parser.parse_args(argv)
    root = args.root.resolve()

    if args.mode == 'sweep':
        try:
            swept = run_cargo_sweep(root, days=args.days, dry_run=args.dry_run)
        except (FileNotFoundError, ValueError, subprocess.CalledProcessError) as exc:
            print(f'Error: {exc}', file=sys.stderr)
            return 1
        if not swept:
            print('No Rust target directories found to sweep.')
        return 0

    actions = execute_clean(root, mode=args.mode, dry_run=args.dry_run)
    if not actions:
        print(f'Nothing to clean for mode={args.mode}.')
        return 0

    prefix = '[dry-run] Would remove' if args.dry_run else 'Removed'
    total = 0
    for action in actions:
        total += action.bytes_reclaimed
        rel = action.path.relative_to(root)
        print(f'{prefix} ({action.label}): {rel} ({format_bytes(action.bytes_reclaimed)})')
    summary_label = 'Estimated reclaimable space' if args.dry_run else 'Total space reclaimed'
    print(f'{summary_label}: {format_bytes(total)}')
    return 0


if __name__ == '__main__':
    raise SystemExit(main())
