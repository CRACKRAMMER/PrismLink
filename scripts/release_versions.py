# SPDX-License-Identifier: MPL-2.0
"""Version mappings shared by local packaging and release validation."""
from __future__ import annotations

from pathlib import Path
import re

CARGO_LOCKS = ('Cargo.lock', 'apps/desktop-launcher/src-tauri/Cargo.lock')
APP_PLIST = 'packaging/macos/Info.plist'
HAL_PLIST = 'packaging/macos/PrismLinkAudioPlugin/Info.plist'


def rpm_version(version: str) -> str:
    """RPM sorts a tilde before the end of the corresponding stable version."""
    return version.replace('-', '~')


def normalize_pkgver(raw: str) -> str:
    """Keep prereleases below the final release under pacman's vercmp."""
    cleaned = raw.strip().lstrip('vV')
    core, separator, suffix = cleaned.partition('-')
    if separator:
        # A dot before 'rc' sorts *after* the final version. Numeric suffixes
        # need an alphabetic prefix so they don't become part of the patch.
        if not re.match(r'[A-Za-z]', suffix):
            suffix = f'pre.{suffix}'
        cleaned = core + suffix.replace('-', '.')
    if not re.fullmatch(r'[0-9A-Za-z._+]+', cleaned):
        raise ValueError(f'Invalid Arch pkgver: {raw!r}')
    return cleaned


def local_lock_entries(path: Path) -> tuple[str, list[re.Match[str]]]:
    """Locate path packages in Cargo's generated lock format, preserving all other bytes."""
    text = path.read_text(encoding='utf-8')
    entries = []
    for block in re.finditer(r'^\[\[package\]\]\n.*?(?=^\[|\Z)', text, re.M | re.S):
        if re.search(r'^source\s*=', block[0], re.M):
            continue
        entry = re.compile(
            r'^name\s*=\s*"(?P<name>prismlink(?:-[\w-]+)?)"\s*\nversion\s*=\s*"(?P<version>[^"]+)"',
            re.M,
        ).search(text, block.start(), block.end())
        if entry:
            entries.append(entry)
    if not entries:
        raise ValueError(f'{path} has no local PrismLink packages')
    return text, entries


def updated_lock_text(path: Path, version: str) -> str:
    text, entries = local_lock_entries(path)
    for entry in reversed(entries):
        start, end = entry.span('version')
        text = text[:start] + version + text[end:]
    return text


def plist_field(text: str, key: str, path: str) -> re.Match[str]:
    match = re.search(rf'<key>{key}</key>\s*<string>([^<]+)</string>', text)
    if not match:
        raise ValueError(f'{path} is missing {key}')
    return match


def plist_versions(version: str) -> dict[str, dict[str, str]]:
    return {
        APP_PLIST: {'CFBundleShortVersionString': version},
        HAL_PLIST: {
            'CFBundleShortVersionString': version,
            'CFBundleVersion': version.split('-', 1)[0],
        },
    }
