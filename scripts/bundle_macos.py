# SPDX-License-Identifier: MPL-2.0
"""Stage the private macOS runtime and audit dyld dependencies before signing."""

from __future__ import annotations

import argparse
from pathlib import Path
import re
import shutil
import subprocess


def version(value: str) -> tuple[int, ...]:
    return tuple(map(int, value.split("."))) + (0,) * (2 - value.count("."))


def parse_commands(output: str, target: Path, minimum: str) -> list[str]:
    dependencies = []
    seen_version = False
    for block in re.split(r"(?m)^Load command \d+\s*$", output):
        cmd = re.search(r"(?m)^\s*cmd (LC_\w+)", block)
        if not cmd:
            continue
        kind = cmd[1]
        if kind in ("LC_BUILD_VERSION", "LC_VERSION_MIN_MACOSX"):
            if kind == "LC_BUILD_VERSION" and not re.search(
                r"(?im)^\s*platform\s+(?:1|macos)\s*$", block
            ):
                raise ValueError(f"{target}: expected a macOS binary")
            match = re.search(r"(?m)^\s*(?:minos|version)\s+([\d.]+)", block)
            if not match or version(match[1]) > version(minimum):
                raise ValueError(f"{target}: incompatible with macOS {minimum}")
            seen_version = True
        elif kind.endswith("_DYLIB") and kind != "LC_ID_DYLIB":
            name = re.search(r"(?m)^\s*name (.+) \(offset \d+\)", block)
            if not name:
                raise ValueError(f"{target}: malformed {kind}")
            if not name[1].startswith(("/usr/lib/", "/System/Library/")):
                dependencies.append(name[1])
    if not seen_version:
        raise ValueError(f"{target}: missing macOS deployment target")
    return dependencies


def bundle(app: Path, driver: Path, runtime: Path, arch: str, minimum: str) -> None:
    def inspect(target: Path) -> list[str]:
        actual = subprocess.check_output(["lipo", "-archs", target], text=True).strip()
        if actual != arch:
            raise ValueError(f"{target}: expected {arch}, got {actual}")
        output = subprocess.check_output(["otool", "-l", target], text=True)
        return parse_commands(output, target, minimum)

    if inspect(driver):
        raise ValueError("Standalone HAL driver must link only system libraries")

    frameworks = app / "Contents/Frameworks"
    frameworks.mkdir()
    binaries = app / "Contents/MacOS"
    queue = [binaries / "prismlink", binaries / "prismlink-relay"]
    runtime = runtime.resolve()
    # Every loader uses a direct relative path, independent of the shell or rpaths.
    while queue:
        target = queue.pop()
        library = target.parent == frameworks
        args = ["-id", f"@rpath/{target.name}"] if library else []
        expected = []
        for ref in inspect(target):
            name = Path(ref).name
            src = runtime / name
            if not (name.endswith(".dylib") and src.is_file()
                    and src.resolve().parent == runtime
                    and (ref in (f"@rpath/{name}", f"@loader_path/{name}")
                         or (Path(ref).is_absolute() and Path(ref).resolve() == src.resolve()))):
                raise ValueError(f"{target}: unbundled dependency {ref}")
            dest = frameworks / name
            if not dest.exists():
                shutil.copy2(src, dest)
                dest.chmod(0o755)
                queue.append(dest)
            new = f"@loader_path/{name}" if library else f"@loader_path/../Frameworks/{name}"
            expected.append(new)
            if ref != new:
                args.extend(["-change", ref, new])
        if args:
            subprocess.run(["install_name_tool", *args, target], check=True)
            if inspect(target) != expected:
                raise ValueError(f"{target}: unexpected library paths after relocation")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("app", type=Path)
    parser.add_argument("driver", type=Path)
    parser.add_argument("runtime", type=Path)
    parser.add_argument("arch", choices=["arm64", "x64"])
    parser.add_argument("minimum")
    args = parser.parse_args()
    bundle(args.app, args.driver, args.runtime,
           "x86_64" if args.arch == "x64" else args.arch, args.minimum)
