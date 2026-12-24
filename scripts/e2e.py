#!/usr/bin/env python3
# SPDX-License-Identifier: MPL-2.0
"""Local PrismLink integration gates. See docs/e2e.md for prerequisites."""
import argparse
import json
from pathlib import Path
import subprocess
import sys
import time

ROOT = Path(__file__).resolve().parents[1]


def stages(args):
    if args.suite in ("core", "all"):
        yield "remote", ["cargo", "test", "--locked", "-p", "prismlink-client-core", "--tests"]
        yield "peers", ["cargo", "test", "--locked", "-p", "prismlink-peer-daemon",
                        "-p", "prismlink-client-ffi", "-p", "prismlink-relay", "-p", "prismlink-adb-wireless"]
    if args.suite in ("desktop", "all"):
        yield "launcher", ["cargo", "test", "--locked", "--manifest-path",
                           "apps/desktop-launcher/src-tauri/Cargo.toml"]
        yield "ui", ["pnpm", "-r", "test"]
    if args.suite in ("android", "all"):
        yield "android", [sys.executable, "scripts/e2e_android.py", "--serial", args.serial,
                          *(["--apk", str(args.apk.resolve())] if args.apk else [])]
    if args.soak:
        yield "soak", ["cargo", "test", "--locked", "-p", "prismlink-client-core",
                       "--test", "stress_network_profiles", "media_loss_recovery_soak",
                       "--", "--exact", "--ignored", "--nocapture"]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--suite", choices=["core", "desktop", "android", "all"], default="core")
    parser.add_argument("--soak", action="store_true")
    parser.add_argument("--serial", help="fresh disposable emulator only")
    parser.add_argument("--apk", type=Path)
    parser.add_argument("--report", type=Path, default=ROOT / "artifacts/e2e/report.json")
    args = parser.parse_args()
    if args.suite in ("android", "all"):
        if not args.serial:
            parser.error("Android UI requires --serial emulator-NNNN")
    elif args.serial or args.apk:
        parser.error("Select --suite android or --suite all for Android UI")
    args.report.parent.mkdir(parents=True, exist_ok=True)
    plan = list(stages(args))
    report = {name: {"status": "pending"} for name, _ in plan}
    for name, cmd in plan:
        print(f"Running {name}", flush=True)
        start = time.monotonic()
        report[name]["status"] = "running"
        args.report.write_text(json.dumps(report, indent=2) + "\n")
        try:
            code = subprocess.run(cmd, cwd=ROOT).returncode
        except OSError as error:
            print(error, file=sys.stderr)
            code = 1
        report[name] = {"status": "failed" if code else "passed",
                        "seconds": round(time.monotonic() - start, 2), "exit_code": code}
        args.report.write_text(json.dumps(report, indent=2) + "\n")
        if code:
            return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
