"""Exercise the debug Compose APK on a dedicated x86_64 emulator without pairing."""
import os
from pathlib import Path
import re
import subprocess
import time
from uuid import uuid4
import xml.etree.ElementTree as ET

PACKAGE = "com.crackrammer.prismlink"
SERIAL = os.environ["ANDROID_SERIAL"]
DUMP = f"/data/local/tmp/link-{uuid4().hex}.xml"
APK = Path(__file__).resolve().parents[1] / "app/build/outputs/apk/debug/app-debug.apk"


def adb(*args):
    return subprocess.check_output(["adb", "-s", SERIAL, *args], text=True, timeout=45).strip()


def wait_for(*labels):
    deadline = time.monotonic() + 35
    while time.monotonic() < deadline:
        # Do not log screen contents or device identity.
        if DUMP not in adb("shell", "uiautomator", "dump", DUMP):
            time.sleep(0.5)
            continue
        tree = ET.fromstring(adb("exec-out", "cat", DUMP))
        for node in tree.iter("node"):
            if node.get("package") != PACKAGE:
                continue
            if node.get("text") in labels or node.get("content-desc") in labels:
                return list(map(int, re.findall(r"\d+", node.get("bounds"))))
    raise RuntimeError(f"Failed to find {labels} in {PACKAGE}")


def tap(*labels):
    left, top, right, bottom = wait_for(*labels)
    adb("shell", "input", "tap", str((left + right) // 2), str((top + bottom) // 2))


if __name__ == "__main__":
    if not re.fullmatch(r"emulator-\d+", SERIAL) or adb("shell", "getprop", "ro.kernel.qemu") != "1":
        raise SystemExit("Use a dedicated Android emulator")
    if adb("shell", "getprop", "ro.product.cpu.abi") != "x86_64":
        raise SystemExit("Expected an x86_64 image")
    if f"package:{PACKAGE}" in adb("shell", "pm", "list", "packages", PACKAGE).splitlines():
        raise SystemExit("Use a fresh emulator without PrismLink installed")
    adb("install", "--no-incremental", str(APK))
    try:
        adb("shell", "am", "start", "-W", "-n", f"{PACKAGE}/.MainActivity")
        tap("Pair", "配对", "Add Host", "添加主机")
        wait_for("Add or Pair Host", "添加或配对主机")
        print("Compose launch and pairing sheet passed")
        adb("shell", "input", "keyevent", "KEYCODE_BACK")
        tap("Settings", "设置")
        wait_for("Theme", "界面主题")
        tap("Devices", "设备")
        wait_for("Scan LAN", "扫描局域网")
        print("Android Back, settings and device tab passed")
    finally:
        adb("shell", "rm", "-f", DUMP)
        adb("uninstall", PACKAGE)
