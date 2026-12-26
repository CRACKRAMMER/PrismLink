#!/usr/bin/env python3
# SPDX-License-Identifier: MPL-2.0
"""Build local PrismLink release packages into ./releases/ with monotonic .local.<N> versioning."""
from __future__ import annotations

import argparse
import hashlib
import json
import os
from pathlib import Path
import platform as py_platform
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile

if __package__:
    from . import release_versions
else:
    import release_versions

ROOT = Path(__file__).resolve().parents[1]
VALID_TARGETS = (
    'auto',
    'all',
    'arch',
    'linux-tarball',
    'linux-rpm',
    'linux-deb',
    'linux-appimage',
    'relay',
    'android',
    'macos',
)
SEMVER_RE = re.compile(r'^(\d+)\.(\d+)\.(\d+)(?:-[0-9A-Za-z.-]+)?$')


def run(cmd: list[str], *, cwd: Path = ROOT, env: dict[str, str] | None = None) -> None:
    print('==>', ' '.join(cmd), flush=True)
    subprocess.run(cmd, cwd=str(cwd), env=env, check=True)


def normalize_arch_label(machine: str | None = None) -> str:
    raw = (machine or py_platform.machine()).strip().lower()
    if raw in ('x86_64', 'amd64', 'x64'):
        return 'x64'
    if raw in ('aarch64', 'arm64'):
        return 'arm64'
    return raw


def format_versioned_artifact_name(version: str, target_suffix: str) -> str:
    """Format a versioned filename under releases/ such as prismlink-v0.1.0-local.1-android-arm64.apk."""
    clean_ver = version.strip().lstrip('vV')
    if not clean_ver:
        raise ValueError('Version must not be empty')
    clean_suffix = target_suffix.strip().lstrip('-')
    return f'prismlink-v{clean_ver}-{clean_suffix}'


def read_repo_version(root: Path = ROOT) -> str:
    cargo_toml = (root / 'Cargo.toml').read_text(encoding='utf-8')
    _, sep, tail = cargo_toml.partition('[workspace.package]')
    section = tail.split('\n[', 1)[0] if sep else cargo_toml
    match = re.search(r'^version\s*=\s*"([^"]+)"', section, re.M)
    if not match:
        raise ValueError('Could not read workspace version from Cargo.toml')
    return match.group(1).strip()


def next_local_build_seq(state_file: Path, base_version: str) -> int:
    """Persistently increment 1..998 build counter per base_version without dirtying git."""
    seq = 1
    if state_file.is_file():
        try:
            saved = json.loads(state_file.read_text(encoding='utf-8'))
            if saved.get('version') == base_version and isinstance(saved.get('seq'), int):
                seq = saved['seq'] + 1
        except (ValueError, OSError):
            seq = 1
    if seq > 998:
        seq = 998
    state_file.parent.mkdir(parents=True, exist_ok=True)
    tmp = state_file.with_name(f'.{state_file.name}.tmp.{os.getpid()}')
    tmp.write_text(json.dumps({'version': base_version, 'seq': seq}, indent=2) + '\n', encoding='utf-8')
    os.replace(tmp, state_file)
    return seq


def compute_android_version_code(version: str, local_seq: int | None = None) -> int:
    """Mirror apps/android/app/build.gradle.kts monotonic versionCode formula."""
    match = SEMVER_RE.fullmatch(version.strip())
    if not match:
        raise ValueError(f'Invalid semver version: {version!r}')
    major, minor, patch = int(match.group(1)), int(match.group(2)), int(match.group(3))
    if local_seq is not None and not (1 <= local_seq <= 998):
        raise ValueError(f'local_seq must be in 1..998, got {local_seq}')
    offset = local_seq if local_seq is not None else 999
    return major * 10_000_000 + minor * 100_000 + patch * 1_000 + offset


def bump_repo_version(root: Path, new_version: str) -> list[str]:
    """Synchronize version string across Cargo, npm, Tauri, Android, Arch, RPM, and macOS manifests."""
    clean = new_version.strip().lstrip('vV')
    if not SEMVER_RE.fullmatch(clean):
        raise ValueError(f'Expected MAJOR.MINOR.PATCH[-prerelease], got {new_version!r}')
    metadata = {
        rel: release_versions.updated_lock_text(root / rel, clean)
        for rel in release_versions.CARGO_LOCKS
    }
    for rel, fields in release_versions.plist_versions(clean).items():
        text = (root / rel).read_text(encoding='utf-8')
        if rel == release_versions.APP_PLIST:
            previous = release_versions.plist_field(text, 'CFBundleShortVersionString', rel)[1]
            build = release_versions.plist_field(text, 'CFBundleVersion', rel)[1]
            if previous != clean:
                fields['CFBundleVersion'] = str(int(build) + 1)
        for field, version in fields.items():
            match = release_versions.plist_field(text, field, rel)
            text = text[:match.start(1)] + version + text[match.end(1):]
        metadata[rel] = text

    updated: list[str] = []
    cargo_root = root / 'Cargo.toml'
    if cargo_root.is_file():
        text = cargo_root.read_text(encoding='utf-8')
        head, sep, tail = text.partition('[workspace.package]')
        if sep:
            ws_block, next_sep, rest = tail.partition('\n[')
            ws_block, n = re.subn(r'^(version\s*=\s*")[^"]+(")', rf'\g<1>{clean}\2', ws_block, count=1, flags=re.M)
            if n:
                cargo_root.write_text(head + sep + ws_block + next_sep + rest, encoding='utf-8')
                updated.append('Cargo.toml')

    tauri_cargo = root / 'apps/desktop-launcher/src-tauri/Cargo.toml'
    if tauri_cargo.is_file():
        text = tauri_cargo.read_text(encoding='utf-8')
        head, sep, tail = text.partition('[package]')
        if sep:
            pkg_block, next_sep, rest = tail.partition('\n[')
            pkg_block, n = re.subn(r'^(version\s*=\s*")[^"]+(")', rf'\g<1>{clean}\2', pkg_block, count=1, flags=re.M)
            if n:
                tauri_cargo.write_text(head + sep + pkg_block + next_sep + rest, encoding='utf-8')
                updated.append('apps/desktop-launcher/src-tauri/Cargo.toml')

    for rel in (
        'package.json',
        'apps/web/package.json',
        'apps/desktop-launcher/package.json',
        'packages/ui/package.json',
        'apps/desktop-launcher/src-tauri/tauri.conf.json',
    ):
        p = root / rel
        if p.is_file():
            text = p.read_text(encoding='utf-8')
            next_text, n = re.subn(r'("version"\s*:\s*")[^"]+(")', rf'\g<1>{clean}\2', text, count=1)
            if n:
                p.write_text(next_text, encoding='utf-8')
                updated.append(rel)

    gradle_path = root / 'apps/android/app/build.gradle.kts'
    if gradle_path.is_file():
        text = gradle_path.read_text(encoding='utf-8')
        next_text, n = re.subn(
            r'(findProperty\("prismlinkVersionName"\)[\s\S]*?\?:\s*")[^"]+(")',
            rf'\g<1>{clean}\2',
            text,
            count=1,
        )
        if n:
            gradle_path.write_text(next_text, encoding='utf-8')
            updated.append('apps/android/app/build.gradle.kts')

    arch_ver = release_versions.normalize_pkgver(clean)
    for rel in ('packaging/arch/prismlink/PKGBUILD', 'packaging/arch/prismlink-relay/PKGBUILD'):
        p = root / rel
        if p.is_file():
            text = p.read_text(encoding='utf-8')
            next_text, n = re.subn(r'^(pkgver=)[^\s]+', rf'\g<1>{arch_ver}', text, count=1, flags=re.M)
            if n:
                if next_text != text:
                    next_text = re.sub(r'^pkgrel=.*$', 'pkgrel=1', next_text, flags=re.M)
                next_text = re.sub(r'^_sourcever=.*$', f'_sourcever={clean}', next_text, flags=re.M)
                p.write_text(next_text, encoding='utf-8')
                updated.append(rel)

    spec_ver = release_versions.rpm_version(clean)
    spec_path = root / 'packaging/linux/prismlink.spec'
    if spec_path.is_file():
        text = spec_path.read_text(encoding='utf-8')
        next_text, n = re.subn(
            r'^(%\{\!\?pkg_version:%define\s+pkg_version\s+)[^}\s]+(\})',
            rf'\g<1>{spec_ver}\2',
            text,
            count=1,
            flags=re.M,
        )
        if n:
            spec_path.write_text(next_text, encoding='utf-8')
            updated.append('packaging/linux/prismlink.spec')

    for rel, text in metadata.items():
        (root / rel).write_text(text, encoding='utf-8')
        updated.append(rel)

    return updated


def find_appimage_tool(arch: str | None = None, *, cache_dir: Path | None = None) -> Path | None:
    which_tool = shutil.which('appimagetool')
    if which_tool:
        return Path(which_tool)
    resolved_arch = arch or py_platform.machine()
    resolved_cache = cache_dir or (
        Path(os.environ.get('XDG_CACHE_HOME') or (Path.home() / '.cache')) / 'tauri'
    )
    for name in (f'appimagetool-{resolved_arch}.AppImage', 'linuxdeploy-plugin-appimage.AppImage'):
        cand = resolved_cache / name
        if cand.is_file() and os.access(cand, os.X_OK):
            return cand
    return None


def find_appimage_runtime(arch: str | None = None, *, cache_dir: Path | None = None) -> Path | None:
    resolved_arch = arch or py_platform.machine()
    env_runtime = os.environ.get('LDAI_RUNTIME_FILE', '').strip()
    candidates: list[Path] = []
    if env_runtime:
        candidates.append(Path(env_runtime))
    resolved_cache = cache_dir or (
        Path(os.environ.get('XDG_CACHE_HOME') or (Path.home() / '.cache')) / 'tauri'
    )
    candidates.append(resolved_cache / f'runtime-{resolved_arch}')
    for cand in candidates:
        if cand.is_file() and cand.stat().st_size > 100_000:
            try:
                if cand.read_bytes()[:4] == b'\x7fELF':
                    return cand
            except OSError:
                continue
    return None


def has_android_release_signing(root: Path = ROOT) -> bool:
    if (
        os.environ.get('ANDROID_KEYSTORE_PATH', '').strip()
        and os.environ.get('ANDROID_KEYSTORE_PASSWORD', '').strip()
        and os.environ.get('ANDROID_KEY_ALIAS', '').strip()
    ):
        return True
    return (root / 'keystore' / 'keystore.properties').is_file() or (
        root / 'apps' / 'android' / 'keystore.properties'
    ).is_file()


def _copy_atomic(src: Path, dest: Path, *, mode: int | None = None) -> Path:
    dest.parent.mkdir(parents=True, exist_ok=True)
    tmp = dest.with_name(f'.{dest.name}.tmp.{os.getpid()}')
    shutil.copy2(src, tmp)
    if mode is not None:
        tmp.chmod(mode)
    os.replace(tmp, dest)
    return dest


def _extract_pkgbuild_metadata(pkgbuild_path: Path) -> str:
    text = pkgbuild_path.read_text(encoding='utf-8')
    fn_match = re.search(r'^(?:prepare|build|check|package)\(\)', text, flags=re.M)
    header = text[: fn_match.start()] if fn_match else text
    header = re.sub(r'^pkgver=.*\n?', '', header, flags=re.M)
    header = re.sub(r'^pkgrel=.*\n?', '', header, flags=re.M)
    header = re.sub(r'^makedepends=\([^)]*\)\n?', '', header, flags=re.M | re.S)
    header = re.sub(r'^source=\([^)]*\)\n?', '', header, flags=re.M | re.S)
    header = re.sub(r"^sha256sums=\([^)]*\)\n?", '', header, flags=re.M | re.S)
    return header.strip() + '\n'


def _resolve_unified_linux_binary(root: Path) -> Path:
    primary = root / 'apps' / 'desktop-launcher' / 'src-tauri' / 'target' / 'release' / 'prismlink'
    if primary.is_file():
        return primary
    alt = root / 'target' / 'release' / 'prismlink'
    if alt.is_file():
        return alt
    return primary


def _build_linux_binary(root: Path, name: str, manifest: Path) -> None:
    # The installers consume these exact native paths, including when Cargo's
    # global target directory points elsewhere.
    cmd = ['cargo', 'build', '--release', '--locked', '--manifest-path', str(manifest),
           '--bin', name, '--target-dir', str(manifest.parent / 'target')]
    run(cmd, cwd=root)


def _ensure_linux_binaries(root: Path, *, skip_build: bool, skip_launcher: bool) -> None:
    _ = skip_launcher
    unified_bin = _resolve_unified_linux_binary(root)
    relay_bin = root / 'target' / 'release' / 'prismlink-relay'
    if skip_build and unified_bin.is_file() and relay_bin.is_file():
        return
    run(['pnpm', 'install', '--frozen-lockfile'], cwd=root)
    run(['pnpm', '--filter', '@prismlink/web', 'build'], cwd=root)
    run(['pnpm', '--filter', '@prismlink/desktop-launcher', 'build'], cwd=root)
    _build_linux_binary(root, 'prismlink-relay', root / 'Cargo.toml')
    launcher_toml = root / 'apps' / 'desktop-launcher' / 'src-tauri' / 'Cargo.toml'
    _build_linux_binary(root, 'prismlink', launcher_toml)


def build_arch_packages(
    root: Path,
    output_dir: Path,
    *,
    pkgver: str,
    pkgrel: str | None = None,
    skip_launcher: bool = False,
) -> list[Path]:
    _ = skip_launcher
    if pkgrel is None:
        pkgrel = release_versions.arch_pkgrel(root, pkgver)
    if shutil.which('makepkg') is None:
        raise RuntimeError('makepkg not found in PATH')

    pkg_files: dict[str, set[str]] = {}
    exported: list[Path] = []

    with tempfile.TemporaryDirectory(prefix='prismlink-arch-local-') as tmp_dir:
        tmp_root = Path(tmp_dir)
        for pkgname in ('prismlink', 'prismlink-relay'):
            template = root / 'packaging' / 'arch' / pkgname / 'PKGBUILD'
            header = _extract_pkgbuild_metadata(template)
            pkg_dir = tmp_root / pkgname
            pkg_dir.mkdir(parents=True, exist_ok=True)

            if pkgname == 'prismlink':
                unified_bin = _resolve_unified_linux_binary(root)
                icon_file = root / 'apps' / 'desktop-launcher' / 'src-tauri' / 'icons' / '128x128.png'
                icon_file_512 = root / 'apps' / 'desktop-launcher' / 'src-tauri' / 'icons' / 'icon.png'
                icon_file_svg = root / 'apps' / 'desktop-launcher' / 'public' / 'favicon.svg'
                stream_icon_128 = root / 'crates' / 'client-desktop' / 'assets' / 'stream-window-icon-128.png'
                stream_icon_512 = root / 'crates' / 'client-desktop' / 'assets' / 'stream-window-icon-512.png'
                stream_icon_svg = root / 'crates' / 'client-desktop' / 'assets' / 'stream-window-icon.svg'
                icon_install = ''
                if icon_file.is_file():
                    icon_install += f'  install -Dm644 "{icon_file}" "$pkgdir/usr/share/icons/hicolor/128x128/apps/com.crackrammer.prismlink.png"\n'
                if icon_file_512.is_file():
                    icon_install += f'  install -Dm644 "{icon_file_512}" "$pkgdir/usr/share/icons/hicolor/512x512/apps/com.crackrammer.prismlink.png"\n'
                if icon_file_svg.is_file():
                    icon_install += f'  install -Dm644 "{icon_file_svg}" "$pkgdir/usr/share/icons/hicolor/scalable/apps/com.crackrammer.prismlink.svg"\n'
                if stream_icon_128.is_file():
                    icon_install += f'  install -Dm644 "{stream_icon_128}" "$pkgdir/usr/share/icons/hicolor/128x128/apps/com.crackrammer.prismlink.stream.png"\n'
                if stream_icon_512.is_file():
                    icon_install += f'  install -Dm644 "{stream_icon_512}" "$pkgdir/usr/share/icons/hicolor/512x512/apps/com.crackrammer.prismlink.stream.png"\n'
                if stream_icon_svg.is_file():
                    icon_install += f'  install -Dm644 "{stream_icon_svg}" "$pkgdir/usr/share/icons/hicolor/scalable/apps/com.crackrammer.prismlink.stream.svg"\n'
                pkg_body = (
                    'package() {\n'
                    f'  install -Dm755 "{unified_bin}" "$pkgdir/usr/bin/prismlink"\n'
                    f'  install -Dm644 "{root}/packaging/linux/com.crackrammer.prismlink.desktop" "$pkgdir/usr/share/applications/com.crackrammer.prismlink.desktop"\n'
                    f'  install -Dm644 "{root}/packaging/linux/com.crackrammer.prismlink.stream.desktop" "$pkgdir/usr/share/applications/com.crackrammer.prismlink.stream.desktop"\n'
                    f'  install -Dm644 "{root}/packaging/linux/prismlink.service" "$pkgdir/usr/lib/systemd/user/prismlink.service"\n'
                    f'  install -Dm644 "{root}/packaging/linux/prismlink-daemon.service" "$pkgdir/usr/lib/systemd/user/prismlink-daemon.service"\n'
                    f'  install -Dm644 "{root}/packaging/linux/prismlink-greeter.service" "$pkgdir/usr/lib/systemd/system/prismlink-greeter.service"\n'
                    f'  install -Dm644 "{root}/packaging/linux/50-prismlink-unlock.rules" "$pkgdir/usr/share/prismlink/50-prismlink-unlock.rules"\n'
                    f'  install -Dm755 "{root}/packaging/linux/setup-sddm-unattended.sh" "$pkgdir/usr/share/prismlink/setup-sddm-unattended.sh"\n'
                    f'  install -Dm644 "{root}/packaging/linux/99-prismlink-uinput.rules" "$pkgdir/usr/lib/udev/rules.d/99-prismlink-uinput.rules"\n'
                    f'  install -Dm644 "{root}/packaging/linux/99-prismlink.conf" "$pkgdir/usr/lib/sysctl.d/99-prismlink.conf"\n'
                    f'{icon_install}'
                    f'  if [ -f "{root}/README.md" ]; then install -Dm644 "{root}/README.md" "$pkgdir/usr/share/doc/$pkgname/README.md"; fi\n'
                    f'  if [ -f "{root}/LICENSE" ]; then install -Dm644 "{root}/LICENSE" "$pkgdir/usr/share/licenses/$pkgname/LICENSE"; fi\n'
                    '}\n'
                )
            else:
                pkg_body = (
                    'package() {\n'
                    f'  install -Dm755 "{root}/target/release/prismlink-relay" "$pkgdir/usr/bin/prismlink-relay"\n'
                    f'  install -Dm644 "{root}/packaging/relay/prismlink-relay.service" "$pkgdir/usr/lib/systemd/system/prismlink-relay.service"\n'
                    f'  if [ -f "{root}/README.md" ]; then install -Dm644 "{root}/README.md" "$pkgdir/usr/share/doc/$pkgname/README.md"; fi\n'
                    f'  if [ -f "{root}/LICENSE" ]; then install -Dm644 "{root}/LICENSE" "$pkgdir/usr/share/licenses/$pkgname/LICENSE"; fi\n'
                    '}\n'
                )

            local_pkgbuild = (
                f'{header}\n'
                f'pkgver={pkgver}\n'
                f'pkgrel={pkgrel}\n'
                "makedepends=()\n"
                "source=()\n"
                "sha256sums=()\n\n"
                f'{pkg_body}'
            )
            (pkg_dir / 'PKGBUILD').write_text(local_pkgbuild, encoding='utf-8')
            pkg_env = os.environ.copy()
            pkg_env['PKGDEST'] = str(pkg_dir)
            run(['makepkg', '-f', '--noconfirm'], cwd=pkg_dir, env=pkg_env)

            built = sorted(p for p in pkg_dir.glob('*.pkg.tar.zst') if p.is_file() and not p.name.endswith('.sig'))
            if not built:
                raise FileNotFoundError(f'No .pkg.tar.zst built for {pkgname}')
            pkg_archive = built[0]
            run(['pacman', '-Qip', str(pkg_archive)])
            listed = subprocess.check_output(['pacman', '-Qlp', str(pkg_archive)], text=True)
            file_paths = {
                line.split(None, 1)[1].strip()
                for line in listed.splitlines()
                if len(line.split(None, 1)) == 2 and not line.strip().endswith('/')
            }
            pkg_files[pkgname] = file_paths
            exported.append(_copy_atomic(pkg_archive, output_dir / pkg_archive.name))

    overlap = pkg_files.get('prismlink', set()) & pkg_files.get('prismlink-relay', set())
    if overlap:
        raise RuntimeError(f'Arch packages prismlink and prismlink-relay share colliding files: {sorted(overlap)}')
    return exported


def build_linux_tarball(
    root: Path,
    output_dir: Path,
    *,
    resolved_ver: str,
    arch_label: str,
    skip_launcher: bool = False,
) -> Path:
    _ = skip_launcher
    folder_name = f'prismlink-v{resolved_ver}-linux-{arch_label}'
    dest = output_dir / format_versioned_artifact_name(resolved_ver, f'linux-{arch_label}.tar.gz')
    with tempfile.TemporaryDirectory(prefix='prismlink-tar-stage-') as tmp_dir:
        stage = Path(tmp_dir) / folder_name
        (stage / 'bin').mkdir(parents=True, exist_ok=True)
        (stage / 'share' / 'applications').mkdir(parents=True, exist_ok=True)
        (stage / 'share' / 'icons' / 'hicolor' / '128x128' / 'apps').mkdir(parents=True, exist_ok=True)
        (stage / 'share' / 'icons' / 'hicolor' / '512x512' / 'apps').mkdir(parents=True, exist_ok=True)
        (stage / 'share' / 'icons' / 'hicolor' / 'scalable' / 'apps').mkdir(parents=True, exist_ok=True)
        (stage / 'share' / 'prismlink').mkdir(parents=True, exist_ok=True)
        (stage / 'lib' / 'systemd' / 'user').mkdir(parents=True, exist_ok=True)
        (stage / 'lib' / 'systemd' / 'system').mkdir(parents=True, exist_ok=True)
        (stage / 'lib' / 'udev' / 'rules.d').mkdir(parents=True, exist_ok=True)
        (stage / 'lib' / 'sysctl.d').mkdir(parents=True, exist_ok=True)

        _copy_atomic(_resolve_unified_linux_binary(root), stage / 'bin' / 'prismlink', mode=0o755)
        _copy_atomic(root / 'target' / 'release' / 'prismlink-relay', stage / 'bin' / 'prismlink-relay', mode=0o755)

        shutil.copy2(root / 'packaging' / 'linux' / 'com.crackrammer.prismlink.desktop', stage / 'share' / 'applications' / 'com.crackrammer.prismlink.desktop')
        shutil.copy2(root / 'packaging' / 'linux' / 'com.crackrammer.prismlink.stream.desktop', stage / 'share' / 'applications' / 'com.crackrammer.prismlink.stream.desktop')
        shutil.copy2(root / 'packaging' / 'linux' / 'prismlink.service', stage / 'lib' / 'systemd' / 'user' / 'prismlink.service')
        shutil.copy2(root / 'packaging' / 'linux' / 'prismlink-daemon.service', stage / 'lib' / 'systemd' / 'user' / 'prismlink-daemon.service')
        shutil.copy2(root / 'packaging' / 'linux' / 'prismlink-greeter.service', stage / 'lib' / 'systemd' / 'system' / 'prismlink-greeter.service')
        shutil.copy2(root / 'packaging' / 'linux' / '50-prismlink-unlock.rules', stage / 'share' / 'prismlink' / '50-prismlink-unlock.rules')
        _copy_atomic(root / 'packaging' / 'linux' / 'setup-sddm-unattended.sh', stage / 'share' / 'prismlink' / 'setup-sddm-unattended.sh', mode=0o755)
        shutil.copy2(root / 'packaging' / 'relay' / 'prismlink-relay.service', stage / 'lib' / 'systemd' / 'system' / 'prismlink-relay.service')
        shutil.copy2(root / 'packaging' / 'linux' / '99-prismlink-uinput.rules', stage / 'lib' / 'udev' / 'rules.d' / '99-prismlink-uinput.rules')
        shutil.copy2(root / 'packaging' / 'linux' / '99-prismlink.conf', stage / 'lib' / 'sysctl.d' / '99-prismlink.conf')

        icon = root / 'apps' / 'desktop-launcher' / 'src-tauri' / 'icons' / '128x128.png'
        if icon.is_file():
            shutil.copy2(icon, stage / 'share' / 'icons' / 'hicolor' / '128x128' / 'apps' / 'com.crackrammer.prismlink.png')
        icon_512 = root / 'apps' / 'desktop-launcher' / 'src-tauri' / 'icons' / 'icon.png'
        if icon_512.is_file():
            shutil.copy2(icon_512, stage / 'share' / 'icons' / 'hicolor' / '512x512' / 'apps' / 'com.crackrammer.prismlink.png')
        icon_svg = root / 'apps' / 'desktop-launcher' / 'public' / 'favicon.svg'
        if icon_svg.is_file():
            shutil.copy2(icon_svg, stage / 'share' / 'icons' / 'hicolor' / 'scalable' / 'apps' / 'com.crackrammer.prismlink.svg')
        stream_icon = root / 'crates' / 'client-desktop' / 'assets' / 'stream-window-icon-128.png'
        if stream_icon.is_file():
            shutil.copy2(stream_icon, stage / 'share' / 'icons' / 'hicolor' / '128x128' / 'apps' / 'com.crackrammer.prismlink.stream.png')
        stream_icon_512 = root / 'crates' / 'client-desktop' / 'assets' / 'stream-window-icon-512.png'
        if stream_icon_512.is_file():
            shutil.copy2(stream_icon_512, stage / 'share' / 'icons' / 'hicolor' / '512x512' / 'apps' / 'com.crackrammer.prismlink.stream.png')
        stream_icon_svg = root / 'crates' / 'client-desktop' / 'assets' / 'stream-window-icon.svg'
        if stream_icon_svg.is_file():
            shutil.copy2(stream_icon_svg, stage / 'share' / 'icons' / 'hicolor' / 'scalable' / 'apps' / 'com.crackrammer.prismlink.stream.svg')
        for doc in ('README.md', 'LICENSE'):
            doc_path = root / doc
            if doc_path.is_file():
                shutil.copy2(doc_path, stage / doc)
        (stage / 'INSTALL-LINUX.txt').write_text(
            'PrismLink Linux Tarball Installation Notes\n'
            '==========================================\n\n'
            'The bundled systemd user units (lib/systemd/user/prismlink.service and\n'
            'lib/systemd/user/prismlink-daemon.service) expect /usr/bin/prismlink.\n\n'
            'Install binaries and user units:\n'
            '  sudo install -Dm755 bin/prismlink /usr/bin/prismlink\n'
            '  sudo install -Dm755 bin/prismlink-relay /usr/bin/prismlink-relay\n'
            '  install -Dm644 lib/systemd/user/prismlink.service ~/.config/systemd/user/prismlink.service\n'
            '  install -Dm644 lib/systemd/user/prismlink-daemon.service ~/.config/systemd/user/prismlink-daemon.service\n'
            '  systemctl --user daemon-reload\n'
            '  systemctl --user enable --now prismlink-daemon.service prismlink.service\n',
            encoding='utf-8',
        )

        tmp = dest.with_name(f'.{dest.name}.tmp.{os.getpid()}')
        with tarfile.open(tmp, 'w:gz') as tar:
            tar.add(stage, arcname=folder_name)
        os.replace(tmp, dest)
    return dest


def build_relay_archive(
    root: Path,
    output_dir: Path,
    *,
    resolved_ver: str,
    arch_label: str,
    skip_build: bool = False,
) -> Path:
    if arch_label not in ('x64', 'arm64'):
        raise ValueError(f'Unsupported Linux relay architecture: {arch_label}')
    target = 'x86_64-unknown-linux-gnu' if arch_label == 'x64' else 'aarch64-unknown-linux-gnu'
    plat = f'linux-{arch_label}'
    with tempfile.TemporaryDirectory(prefix='prismlink-relay-local-') as tmp_dir:
        cmd = [
            sys.executable,
            str(root / 'scripts' / 'build_relay.py'),
            '--target',
            target,
            '--platform',
            plat,
            '--output-dir',
            tmp_dir,
        ]
        if skip_build:
            # The desktop build uses Cargo's native output, not the --target tree.
            native = root / 'target' / 'release' / 'prismlink-relay'
            cmd.extend(['--skip-build', '--binary', str(native.resolve())])
        run(cmd, cwd=root)
        src = Path(tmp_dir) / f'prismlink-relay-{plat}.tar.gz'
        dest = output_dir / format_versioned_artifact_name(resolved_ver, f'relay-{plat}.tar.gz')
        return _copy_atomic(src, dest)


def build_android_apk(
    root: Path,
    output_dir: Path,
    *,
    base_version: str,
    local_seq: int | None,
    abis: str = 'arm64-v8a',
    skip_build: bool = False,
    force_release: bool = False,
    offline: bool = False,
) -> Path:
    abi_list = [a.strip() for a in abis.split(',') if a.strip()]
    if not abi_list:
        raise ValueError('Android ABIs must not be empty')

    jni_root = root / 'apps' / 'android' / 'app' / 'src' / 'main' / 'jniLibs'
    all_so_present = all(
        (jni_root / abi / 'libprismlink_client_ffi.so').is_file()
        and (jni_root / abi / 'libprismlink_aaudio.so').is_file()
        for abi in abi_list
    )

    if not skip_build or not all_so_present:
        run([str(root / 'scripts' / 'build-android.sh'), '--abis', ','.join(abi_list)], cwd=root)

    sdk = os.environ.get('ANDROID_SDK_ROOT') or os.environ.get('ANDROID_HOME') or str(Path.home() / 'Android' / 'Sdk')
    env = os.environ.copy()
    env['ANDROID_HOME'] = sdk
    env['ANDROID_SDK_ROOT'] = sdk
    if not env.get('JAVA_HOME') and Path('/usr/lib/jvm/java-21-openjdk').is_dir():
        env['JAVA_HOME'] = '/usr/lib/jvm/java-21-openjdk'
        env['PATH'] = f"{env['JAVA_HOME']}/bin:{env.get('PATH', '')}"

    if local_seq is not None:
        env['PRISMLINK_ANDROID_LOCAL_BUILD_SEQ'] = str(local_seq)
    else:
        env.pop('PRISMLINK_ANDROID_LOCAL_BUILD_SEQ', None)

    release_signed = has_android_release_signing(root)
    if force_release and not release_signed:
        raise RuntimeError(
            'Release signing requested (--android-release), but no keystore/keystore.properties or ANDROID_KEYSTORE_* env vars found'
        )

    use_release = release_signed
    resolved_ver = f'{base_version}-local.{local_seq}' if local_seq is not None else base_version
    resolved_code = compute_android_version_code(base_version, local_seq)
    print(f'==> Android APK version: versionName={resolved_ver} versionCode={resolved_code} abis={",".join(abi_list)}', flush=True)

    gradle_task = 'assembleRelease' if use_release else 'assembleDebug'
    gradle_cmd = [
        './gradlew',
        gradle_task,
        '--no-daemon',
        f'-PprismlinkVersionName={base_version}',
        f'-PprismlinkAbis={",".join(abi_list)}',
    ]
    if offline:
        gradle_cmd.append('--offline')

    android_dir = root / 'apps' / 'android'
    try:
        run(gradle_cmd, cwd=android_dir, env=env)
    except subprocess.CalledProcessError:
        if offline:
            raise
        print('==> Gradle online invocation failed; retrying with --offline...', flush=True)
        run([*gradle_cmd, '--offline'], cwd=android_dir, env=env)

    apk_root = android_dir / 'app' / 'build' / 'outputs' / 'apk'
    if use_release:
        cand = apk_root / 'release' / 'app-release.apk'
        if not cand.is_file():
            matches = [
                p for p in apk_root.rglob('*.apk')
                if 'release' in p.name.lower() and 'unsigned' not in p.name.lower()
            ]
            if not matches:
                raise FileNotFoundError(f'No signed release APK produced under {apk_root}')
            cand = matches[0]
    else:
        cand = apk_root / 'debug' / 'app-debug.apk'
        if not cand.is_file():
            matches = [p for p in apk_root.rglob('*.apk') if 'debug' in p.name.lower()]
            if not matches:
                raise FileNotFoundError(f'No debug APK produced under {apk_root}')
            cand = matches[0]

    if abi_list == ['arm64-v8a']:
        abi_tag = 'arm64'
    elif abi_list == ['x86_64']:
        abi_tag = 'x64'
    else:
        abi_tag = '-'.join(a.replace('-v8a', '') for a in abi_list)

    suffix = f'android-{abi_tag}.apk' if use_release else f'android-{abi_tag}-debug.apk'
    dest = output_dir / format_versioned_artifact_name(resolved_ver, suffix)
    return _copy_atomic(cand, dest)


def write_checksums(output_dir: Path) -> Path:
    checksum_file = output_dir / 'SHA256SUMS.txt'
    assets = sorted(
        p for p in output_dir.iterdir()
        if p.is_file() and p.name != checksum_file.name and not p.name.startswith('.')
    )
    lines: list[str] = []
    for asset in assets:
        digest = hashlib.sha256()
        with asset.open('rb') as stream:
            for chunk in iter(lambda: stream.read(1024 * 1024), b''):
                digest.update(chunk)
        lines.append(f'{digest.hexdigest()}  {asset.name}\n')
    checksum_file.write_text(''.join(lines), encoding='utf-8')
    return checksum_file


def _resolve_targets(raw_targets: str, *, root: Path, no_android: bool) -> list[str]:
    tokens = [t.strip().lower() for t in raw_targets.split(',') if t.strip()]
    if not tokens:
        tokens = ['auto']
    invalid = [t for t in tokens if t not in VALID_TARGETS]
    if invalid:
        raise SystemExit(f'Unsupported target(s): {", ".join(invalid)} (valid: {", ".join(VALID_TARGETS)})')

    host_os = py_platform.system()
    if tokens == ['auto'] or tokens == ['all']:
        selected: list[str] = []
        if host_os == 'Linux':
            if shutil.which('makepkg'):
                selected.append('arch')
            selected.append('linux-tarball')
            if shutil.which('rpmbuild'):
                selected.append('linux-rpm')
            if shutil.which('dpkg-deb'):
                selected.append('linux-deb')
            if find_appimage_tool():
                selected.append('linux-appimage')
            selected.append('relay')
            sdk = Path(os.environ.get('ANDROID_SDK_ROOT') or os.environ.get('ANDROID_HOME') or (Path.home() / 'Android' / 'Sdk'))
            has_android = (sdk / 'ndk').is_dir() and (root / 'apps' / 'android' / 'gradlew').is_file()
            if not no_android and (tokens == ['all'] or has_android):
                selected.append('android')
        elif host_os == 'Darwin':
            selected.append('macos')
        else:
            raise SystemExit(f'Unsupported host OS {host_os!r}; use scripts/package-local.ps1 on Windows')
        return selected

    return [t for t in tokens if not (no_android and t == 'android')]


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        '--targets',
        default='auto',
        help=f'Comma-separated targets from {",".join(VALID_TARGETS)} (default: auto)',
    )
    parser.add_argument('--version', default='', help='Override base version string (default: read Cargo.toml)')
    parser.add_argument('--output-dir', type=Path, default=ROOT / 'releases', help='Output directory (default: ./releases)')
    parser.add_argument('--skip-build', action='store_true', help='Reuse existing compiled binaries when present')
    parser.add_argument('--skip-launcher', action='store_true', help='Skip building/bundling prismlink-launcher')
    parser.add_argument('--no-android', action='store_true', help='Skip Android APK even when SDK is detected')
    parser.add_argument('--android-release', action='store_true', help='Require release signing for Android APK')
    parser.add_argument('--android-abis', default='arm64-v8a', help='Android ABIs CSV (default: arm64-v8a)')
    parser.add_argument('--local-seq', type=int, default=None, help='Explicit local build sequence (1..998)')
    parser.add_argument('--release-version', action='store_true', help='Use official release version (no .local.<N>)')
    parser.add_argument('--bump-version', default='', help='Synchronize repository version across all manifests before building')
    parser.add_argument('--offline', action='store_true', help='Pass --offline to Gradle')
    args = parser.parse_args(argv)

    if args.bump_version:
        updated = bump_repo_version(ROOT, args.bump_version)
        print(f'==> Bumped repo version to {args.bump_version.lstrip("vV")} ({len(updated)} files updated)')

    output_dir = args.output_dir if args.output_dir.is_absolute() else (ROOT / args.output_dir)
    output_dir.mkdir(parents=True, exist_ok=True)

    base_version = (args.version.strip().lstrip('vV') if args.version else read_repo_version(ROOT))
    if args.local_seq is not None and not (1 <= args.local_seq <= 998):
        raise SystemExit('--local-seq must be in 1..998')

    seq: int | None = None
    if not args.release_version:
        seq = args.local_seq if args.local_seq is not None else next_local_build_seq(output_dir / '.local_build_seq.json', base_version)

    resolved_ver = f'{base_version}-local.{seq}' if seq is not None else base_version
    rpm_rel = f'0.local.{seq}' if seq is not None else '1'
    arch_label = normalize_arch_label()

    targets = _resolve_targets(args.targets, root=ROOT, no_android=args.no_android)
    print(f'==> Local release targets ({resolved_ver}): {", ".join(targets)}', flush=True)

    desktop_targets = {'arch', 'linux-tarball', 'linux-rpm', 'linux-deb', 'linux-appimage'}
    build_desktop = bool(desktop_targets.intersection(targets))
    if build_desktop:
        _ensure_linux_binaries(ROOT, skip_build=args.skip_build, skip_launcher=args.skip_launcher)

    exported: list[Path] = []
    if 'arch' in targets:
        # Local builds sort below the official revision from the PKGBUILDs.
        pkgver = release_versions.normalize_pkgver(base_version)
        exported.extend(build_arch_packages(
            ROOT, output_dir,
            pkgver=pkgver,
            pkgrel=f'0.{seq}' if seq is not None else release_versions.arch_pkgrel(ROOT, pkgver),
            skip_launcher=args.skip_launcher,
        ))
    if 'linux-tarball' in targets:
        exported.append(build_linux_tarball(ROOT, output_dir, resolved_ver=resolved_ver, arch_label=arch_label, skip_launcher=args.skip_launcher))
    if 'linux-rpm' in targets:
        rpm_ver = release_versions.rpm_version(base_version)
        rpm_dest = output_dir / f'prismlink-{rpm_ver}-{rpm_rel}.{py_platform.machine()}.rpm'
        env = {
            **os.environ,
            'PRISMLINK_VERSION': base_version,
            'PRISMLINK_RPM_RELEASE': rpm_rel,
            'PRISMLINK_OUT_DIR': str(output_dir),
            'PRISMLINK_RPM_OUT': str(rpm_dest),
            'PRISMLINK_SKIP_BUILD': '1',
            'PRISMLINK_SKIP_LAUNCHER': '1' if args.skip_launcher else '0',
        }
        run([str(ROOT / 'packaging' / 'linux' / 'build-rpm.sh')], cwd=root_or_root(), env=env)
        exported.append(rpm_dest)
    if 'linux-deb' in targets:
        deb_arch = subprocess.check_output(['dpkg', '--print-architecture'], text=True).strip()
        deb_dest = output_dir / f'prismlink_{resolved_ver.replace("-", "~")}_{deb_arch}.deb'
        env = {
            **os.environ,
            'PRISMLINK_VERSION': resolved_ver.replace('-', '~'),
            'PRISMLINK_OUT_DIR': str(output_dir),
            'PRISMLINK_DEB_OUT': str(deb_dest),
            'PRISMLINK_SKIP_BUILD': '1',
            'PRISMLINK_SKIP_LAUNCHER': '1' if args.skip_launcher else '0',
        }
        run([str(ROOT / 'packaging' / 'linux' / 'build-deb.sh')], cwd=ROOT, env=env)
        exported.append(deb_dest)
    if 'linux-appimage' in targets:
        app_dest = output_dir / format_versioned_artifact_name(resolved_ver, f'linux-{arch_label}.AppImage')
        env = {
            **os.environ,
            'APPIMAGE_EXTRACT_AND_RUN': '1',
            'PRISMLINK_VERSION': resolved_ver,
            'PRISMLINK_OUT_DIR': str(output_dir),
            'PRISMLINK_APPIMAGE_OUT': str(app_dest),
            'PRISMLINK_SKIP_BUILD': '1',
            'PRISMLINK_SKIP_LAUNCHER': '1' if args.skip_launcher else '0',
        }
        runtime_file = find_appimage_runtime()
        if runtime_file is not None:
            env['LDAI_RUNTIME_FILE'] = str(runtime_file)
        run([str(ROOT / 'packaging' / 'linux' / 'build-appimage.sh')], cwd=ROOT, env=env)
        exported.append(app_dest)
    if 'relay' in targets:
        if not build_desktop and py_platform.system() == 'Linux':
            native = ROOT / 'target' / 'release' / 'prismlink-relay'
            if not args.skip_build or not native.is_file():
                _build_linux_binary(ROOT, 'prismlink-relay', ROOT / 'Cargo.toml')
        exported.append(build_relay_archive(
            ROOT, output_dir, resolved_ver=resolved_ver, arch_label=arch_label,
            skip_build=build_desktop or py_platform.system() == 'Linux',
        ))
    if 'macos' in targets:
        dmg_dest = output_dir / format_versioned_artifact_name(resolved_ver, f'macos-{arch_label}.dmg')
        env = {
            **os.environ,
            'PRISMLINK_VERSION': resolved_ver,
            'PRISMLINK_OUT_DIR': str(output_dir),
            'PRISMLINK_DMG_OUT': str(dmg_dest),
            'PRISMLINK_SKIP_BUILD': '1' if args.skip_build else '0',
            'PRISMLINK_SKIP_LAUNCHER': '1' if args.skip_launcher else '0',
        }
        run([str(ROOT / 'packaging' / 'macos' / 'build-dmg.sh')], cwd=ROOT, env=env)
        exported.append(dmg_dest)
    if 'android' in targets:
        exported.append(
            build_android_apk(
                ROOT,
                output_dir,
                base_version=base_version,
                local_seq=seq,
                abis=args.android_abis,
                skip_build=args.skip_build,
                force_release=args.android_release,
                offline=args.offline,
            )
        )

    checksum_file = write_checksums(output_dir)
    print('\nLocal release artifacts ready in', output_dir)
    for item in [*exported, checksum_file]:
        size_mb = item.stat().st_size / (1024 * 1024)
        print(f'  - {item.name} ({size_mb:.2f} MiB)')
    return 0


def root_or_root() -> Path:
    return ROOT


if __name__ == '__main__':
    raise SystemExit(main())
