# SPDX-License-Identifier: MPL-2.0
"""Exercise Linux packaging in a disposable tree, with no installed services."""
from pathlib import Path
import os
import shutil
import subprocess
import sys
import tempfile
import unittest


ROOT = Path(__file__).resolve().parents[1]


def executable(path: Path, body: str) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text('#!/bin/sh\nset -eu\n' + body + '\n', encoding='utf-8')
    path.chmod(0o755)


@unittest.skipUnless(sys.platform.startswith('linux'), 'Linux packaging scripts')
class LinuxInstallerTests(unittest.TestCase):
    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory(prefix='prismlink packaging ')
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        for name in ('linux', 'relay'):
            shutil.copytree(ROOT / 'packaging' / name, self.root / 'packaging' / name)
        for name in ('prismlink', 'prismlink-relay'):
            executable(self.root / 'target/release' / name, 'exit 0')
        self.tools = self.root / 'tools'
        self.tmp = self.root / 'tmp'
        self.tmp.mkdir()
        self.env = {
            'PATH': str(self.tools) + os.pathsep + os.environ['PATH'],
            'HOME': str(self.root), 'TMPDIR': str(self.tmp),
            'PRISMLINK_SKIP_BUILD': '1', 'PRISMLINK_VERSION': '0.1.7',
            'DPKG_ADMINDIR': str(self.root / 'dpkg'),
        }

    def build(self, target: str, *, success: bool = True) -> None:
        run = subprocess.run(
            ['bash', f'packaging/linux/build-{target}.sh'], cwd=self.root, env=self.env,
            text=True, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
        )
        self.assertEqual(run.returncode == 0, success, run.stdout)
        self.assertEqual(list(self.tmp.iterdir()), [])

    def test_deb_resolves_both_executables_and_keeps_dynamic_vulkan(self) -> None:
        executable(self.tools / 'dpkg', 'echo amd64')
        executable(self.tools / 'dpkg-deb', 'cp "$3/DEBIAN/control" "$4"')
        db = self.root / 'dpkg'
        db.mkdir()
        (db / 'status').write_text('Package: sample\n', encoding='utf-8')
        executable(self.tools / 'dpkg-shlibdeps', """
test -f debian/control
test "$1" = -O
test -x "$2" && test -x "$3"
test "${2##*/}" = prismlink
test "${3##*/}" = prismlink-relay
echo 'shlibs:Depends=libavcodec62 (>= 7), libwebkit2gtk-4.1-0, libsdl3-0'
""")
        self.build('deb')
        control = next((self.root / 'releases').glob('*.deb')).read_text(encoding='utf-8')
        self.assertIn('Depends: libavcodec62 (>= 7), libwebkit2gtk-4.1-0, libsdl3-0, libvulkan1\n', control)
        self.assertIn('Recommends: libayatana-appindicator3-1 | libappindicator3-1\n', control)
        executable(self.tools / 'dpkg-shlibdeps', "echo 'shlibs:Depends=partial'\nexit 2")
        self.build('deb', success=False)

    def test_local_deb_infers_the_actual_ffmpeg_abi_without_a_dpkg_database(self) -> None:
        executable(self.tools / 'dpkg', 'echo amd64')
        executable(self.tools / 'dpkg-deb', 'cp "$3/DEBIAN/control" "$4"')
        executable(self.tools / 'readelf', """
for lib in libavformat.so.63 libavcodec.so.63 libavcodec.so.63 libSDL3.so.0 libwebrtc-audio-processing-1.so.3; do
    echo " 0x0001 (NEEDED) Shared library: [$lib]"
done
""")
        self.build('deb')
        control = next((self.root / 'releases').glob('*.deb')).read_text(encoding='utf-8')
        for dependency in ('libavcodec63', 'libavformat63', 'libsdl3-0', 'libwebrtc-audio-processing-1-3'):
            self.assertEqual(control.count(dependency), 1)
        self.assertNotIn('libavcodec61', control)

    def test_bad_appimage_does_not_replace_previous_output_or_leave_tool_cache(self) -> None:
        # Isolate PATH so an installed appimagetool cannot mask the plugin fallback.
        for name in ('dirname', 'pwd', 'uname', 'rm', 'mkdir', 'cat', 'install', 'chmod',
                     'mktemp', 'realpath', 'mv', 'cp'):
            tool = shutil.which(name)
            if tool:
                self.tools.mkdir(exist_ok=True)
                (self.tools / name).symlink_to(tool)
        (self.tools / 'bash').symlink_to(shutil.which('bash'))
        self.env['PATH'] = str(self.tools)
        plugin = self.root / '.cache/tauri/linuxdeploy-plugin-appimage.AppImage'
        executable(plugin, """test "$1" = --appimage-extract
mkdir -p squashfs-root/usr/bin
cp "$HOME/tool" squashfs-root/usr/bin/appimagetool""")
        dest = self.root / 'releases/prismlink.AppImage'
        self.env['PRISMLINK_APPIMAGE_OUT'] = str(dest)
        dest.parent.mkdir()
        dest.write_bytes(b'previous')
        executable(self.root / 'tool', """cat > "$2" <<'EOF'
#!/bin/sh
mkdir -p squashfs-root/usr/bin
cp "$HOME/target/release/prismlink" squashfs-root/usr/bin/
EOF""")
        self.build('appimage', success=False)
        self.assertEqual(dest.read_bytes(), b'previous')
        self.assertEqual(list(dest.parent.iterdir()), [dest])

    def test_polkit_auto_unlock_rule_is_never_auto_installed_active(self) -> None:
        # Phase 1 security hardening: 50-prismlink-unlock.rules must only be shipped as an
        # opt-in template under /usr/share/prismlink/, never auto-installed into
        # /usr/share/polkit-1/rules.d/ by packages.
        for rel in (
            'packaging/linux/build-deb.sh',
            'packaging/linux/build-rpm.sh',
            'packaging/linux/prismlink.spec',
            'packaging/arch/prismlink/PKGBUILD',
            'packaging/aur/prismlink-git/PKGBUILD',
        ):
            text = (ROOT / rel).read_text(encoding='utf-8')
            self.assertNotIn(
                'polkit-1/rules.d/50-prismlink-unlock.rules',
                text,
                f'{rel} must not auto-install active Polkit auto-unlock rule',
            )
            self.assertIn(
                '50-prismlink-unlock.rules',
                text,
                f'{rel} should still ship opt-in Polkit template',
            )

    def test_all_linux_manifests_ship_daemon_user_unit(self):
        host_unit = (ROOT / 'packaging/linux/prismlink.service').read_text(encoding='utf-8')
        self.assertIn('Wants=prismlink-daemon.service', host_unit)
        self.assertTrue((ROOT / 'packaging/linux/prismlink-daemon.service').is_file())
        for rel in (
            'scripts/build_local_release.py',
            'packaging/linux/build-deb.sh',
            'packaging/linux/build-rpm.sh',
            'packaging/linux/prismlink.spec',
            'packaging/arch/prismlink/PKGBUILD',
            'packaging/aur/prismlink-git/PKGBUILD',
        ):
            text = (ROOT / rel).read_text(encoding='utf-8')
            self.assertIn(
                'prismlink-daemon.service',
                text,
                f'{rel} must distribute prismlink-daemon.service alongside prismlink.service',
            )
