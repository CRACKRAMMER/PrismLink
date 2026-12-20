# SPDX-License-Identifier: MPL-2.0
"""Local Mach-O fixtures require LLVM tools, but no Apple SDK or signing identity."""
from __future__ import annotations

import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))

import bundle_macos  # noqa: E402

ROOT = Path(__file__).resolve().parents[1]
TOOLS = ("clang", "ld64.lld", "llvm-lipo", "llvm-otool", "llvm-install-name-tool")


class LoadCommands(unittest.TestCase):
    def test_macos_load_commands(self):
        text = """Load command 1
          cmd LC_BUILD_VERSION
     platform MACOS
        minos 12.3.0
Load command 2
          cmd LC_ID_DYLIB
         name @rpath/libfoo.dylib (offset 24)
Load command 3
          cmd LC_LOAD_WEAK_DYLIB
         name /System/Library/Frameworks/CoreAudio.framework/CoreAudio (offset 24)
Load command 4
          cmd LC_REEXPORT_DYLIB
         name /build dir/libbar.dylib (offset 24)
"""
        self.assertEqual(bundle_macos.parse_commands(text, Path("app"), "12.3"),
                         ["/build dir/libbar.dylib"])
        for invalid in ("", text.replace("MACOS", "IOS"), text.replace("12.3.0", "12.4")):
            with self.assertRaises(ValueError):
                bundle_macos.parse_commands(invalid, Path("app"), "12.3")


@unittest.skipUnless(all(shutil.which(tool) for tool in TOOLS), "needs LLVM Mach-O tools")
class MachO(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory(prefix="macOS runtime ")
        self.addCleanup(tmp.cleanup)
        base = Path(tmp.name)
        for tool in TOOLS[2:]:
            (base / tool[5:].replace("-", "_")).symlink_to(shutil.which(tool))
        env = patch.dict(os.environ, PATH=f"{base}:{os.environ['PATH']}")
        env.start()
        self.addCleanup(env.stop)
        self.app = base / "PrismLink.app"
        self.binary = self.app / "Contents/MacOS/prismlink"
        self.binary.parent.mkdir(parents=True)
        self.hal = base / "VirtualMic"
        self.runtime = base / "runtime/lib"
        self.runtime.mkdir(parents=True)
        self.obj = base / "main.o"
        subprocess.run(["clang", "-target", "arm64-apple-macos12.3", "-x", "c", "-c",
                        "-", "-o", self.obj], input=b"int main(void){return 0;}", check=True)
        self.child = self.runtime / "libchild.dylib"
        self.build(self.child, ident=str(self.child))
        parent = self.runtime / "libparent.dylib"
        self.build(parent, ident="@rpath/libparent.dylib", needed=self.child)
        self.build(self.binary, needed=parent)
        self.build(self.binary.with_name("prismlink-relay"))
        self.build(self.hal)

    def build(self, out, ident=None, needed=None, minimum="12.3"):
        args = ["ld64.lld", "-arch", "arm64", "-platform_version", "macos", minimum,
                "26.0", "-headerpad_max_install_names", "-o", out, self.obj]
        if ident:
            args.extend(["-dylib", "-install_name", ident])
        if needed:
            args.extend(["-needed_library", needed])
        subprocess.run(args, check=True)

    def bundle(self, arch="arm64"):
        bundle_macos.bundle(self.app, self.hal, self.runtime, arch, "12.3")

    def test_relocates_recursive_dependencies(self):
        self.bundle()
        frameworks = self.app / "Contents/Frameworks"
        self.assertTrue((frameworks / self.child.name).is_file())
        for target, ref in ((self.binary, "@loader_path/../Frameworks/libparent.dylib"),
                            (frameworks / "libparent.dylib", "@loader_path/libchild.dylib")):
            output = subprocess.check_output(["otool", "-L", target], text=True)
            self.assertIn(ref, output)
            self.assertNotIn(str(self.runtime), output)

    def test_missing_transitive_library(self):
        self.child.unlink()
        with self.assertRaisesRegex(ValueError, "unbundled dependency"):
            self.bundle()

    def test_external_library_with_same_name(self):
        self.build(self.child, ident="/opt/homebrew/lib/libchild.dylib")
        self.build(self.binary, needed=self.child)
        with self.assertRaisesRegex(ValueError, "unbundled dependency"):
            self.bundle()

    def test_reject_incompatible_arch_and_driver(self):
        with self.assertRaisesRegex(ValueError, "expected x86_64"):
            self.bundle("x86_64")
        self.build(self.hal, needed=self.child)
        with self.assertRaisesRegex(ValueError, "Standalone HAL"):
            self.bundle()
        self.build(self.hal, minimum="26.0")
        with self.assertRaisesRegex(ValueError, "incompatible"):
            self.bundle()


@unittest.skipUnless(os.name == "posix", "requires bash")
class HalInstaller(unittest.TestCase):
    def test_installer_selects_desktop_user_before_privileged_changes(self):
        installer = ROOT / "packaging/macos/install-hal-plugin.sh"
        with tempfile.TemporaryDirectory() as folder:
            base = Path(folder)
            binary = base / "Contents/MacOS/PrismLinkVirtualMic"
            binary.parent.mkdir(parents=True)
            binary.touch(mode=0o755)
            # No real sudo or service commands can be resolved in this PATH.
            (base / "dirname").symlink_to(shutil.which("dirname"))
            for name, script in {
                "sudo": 'echo "sudo $*"',
                "id": 'case "$*" in "-u") echo "$UID_TEST";; "-un") echo local;; '
                      '"-u local"|"-u desktop") echo 501;; *) exit 1;; esac',
            }.items():
                command = base / name
                command.write_text(f"#!/bin/sh\n{script}\n")
                command.chmod(0o755)
            for uid, sudo, owner in (("501", "ignored", "local"), ("0", "desktop", "desktop"),
                                     ("0", "", None), ("0", "missing", None)):
                result = subprocess.run([shutil.which("bash"), installer, base],
                                        env=dict(PATH=folder, UID_TEST=uid, SUDO_USER=sudo),
                                        capture_output=True, text=True)
                if owner:
                    self.assertEqual(result.returncode, 0, result.stderr)
                    self.assertIn(f"sudo chown {owner}:wheel /Library/Application Support/PrismLink",
                                  result.stdout)
                    self.assertIn("sudo xattr -dr com.apple.quarantine", result.stdout)
                    self.assertIn("sudo chown -R root:wheel", result.stdout)
                else:
                    self.assertNotEqual(result.returncode, 0)
                    self.assertNotIn("sudo ", result.stdout)


@unittest.skipUnless(os.name == "posix", "requires bash")
class BuildPaths(unittest.TestCase):
    def test_explicit_targets_and_no_stale_launcher_fallback(self):
        with tempfile.TemporaryDirectory(prefix="build paths ") as folder:
            root = Path(folder)
            mac = root / "packaging/macos"
            mac.mkdir(parents=True)
            for name in ("build-dmg.sh", "Info.plist"):
                shutil.copy(ROOT / "packaging/macos" / name, mac)
            (mac / "build-runtime.sh").write_text("exit 0\n")
            runtime = root / "target/macos/runtime"
            (runtime / "ThirdParty/Notices").mkdir(parents=True)
            launcher = root / "apps/desktop-launcher/src-tauri/target"
            # Simulate an old launcher in the workspace and a different global Cargo target.
            stale = root / "target/release/prismlink"
            stale.parent.mkdir()
            stale.touch(mode=0o755)
            for name, script in {
                "cargo": 'echo "$*"',
                "pkg-config": 'echo "$RUNTIME"',
                "pnpm": "exit 0",
            }.items():
                command = root / name
                command.write_text(f"#!/bin/sh\n{script}\n")
                command.chmod(0o755)
            result = subprocess.run(
                ["bash", mac / "build-dmg.sh"], capture_output=True, text=True,
                env=dict(PATH=f"{root}:{os.environ['PATH']}", CARGO_TARGET_DIR=str(root / "other"),
                         RUNTIME=str(runtime)),
            )
            self.assertNotEqual(result.returncode, 0)
            self.assertIn(f"--target-dir {root}/target --bin prismlink-relay", result.stdout)
            self.assertIn(f"--target-dir {launcher} --manifest-path", result.stdout)
            self.assertIn(f"Missing macOS binary: {launcher}/release/prismlink", result.stderr)
