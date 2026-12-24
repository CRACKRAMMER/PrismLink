# SPDX-License-Identifier: MPL-2.0
"""Drive the installed APK through a fresh English Android emulator and a real peer."""
import argparse
import json
import select
from pathlib import Path
import re
import subprocess
import tempfile
import time
import xml.etree.ElementTree as ET

ROOT = Path(__file__).resolve().parents[1]
PACKAGE = "com.crackrammer.prismlink"


class Device:
    def __init__(self, serial):
        if not re.fullmatch(r"emulator-\d+", serial):
            raise ValueError("Supply a disposable AVD serial")
        self.serial = serial

    def adb(self, *args, timeout=20):
        try:
            return subprocess.check_output(["adb", "-s", self.serial, *map(str, args)],
                                           timeout=timeout, text=True, stderr=subprocess.PIPE).strip()
        except (subprocess.CalledProcessError, subprocess.TimeoutExpired):
            # The command can include an active pairing code.
            raise RuntimeError(f"adb {args[0]} failed or timed out") from None

    def snapshot(self):
        path = "/data/local/tmp/prismlink-e2e.xml"
        for _ in range(3):
            self.adb("shell", "rm", "-f", path)
            result = self.adb("shell", "uiautomator", "dump", path)
            if path in result and "ERROR" not in result:
                return ET.fromstring(self.adb("exec-out", "cat", path))
            time.sleep(.5)
        raise RuntimeError("Could not obtain a fresh UI snapshot")

    def wait(self, label, timeout=18):
        deadline = time.monotonic() + timeout
        while True:
            tree = self.snapshot()
            for node in tree.iter("node"):
                if label in (node.get("text"), node.get("content-desc")):
                    return node
            if time.monotonic() >= deadline:
                raise RuntimeError(f"Expected UI element {label!r}")
            time.sleep(.35)

    def act(self, *args):
        self.adb("shell", "input", *args)
        time.sleep(.35)

    def tap(self, node):
        x1, y1, x2, y2 = map(int, re.findall(r"\d+", node.attrib["bounds"]))
        self.act("tap", (x1+x2)//2, (y1+y2)//2)

    def click(self, label):
        self.tap(self.wait(label))

    def enter(self, field, value):
        self.tap(field)
        self.act("keyevent", "KEYCODE_MOVE_END")
        # Only the disposable test endpoint and code fields are edited.
        self.act("keyevent", *["KEYCODE_DEL"] * 24)
        self.act("text", value)
        if "mInputShown=true" in self.adb("shell", "dumpsys", "input_method"):
            self.act("keyevent", "BACK")

    def install(self, apk):
        if self.adb("shell", "pm", "list", "packages", PACKAGE):
            raise RuntimeError("Use a fresh emulator without PrismLink installed")
        self.adb("install", "-g", apk, timeout=90)
        self.adb("shell", "am", "start", "-W", "-n", f"{PACKAGE}/.MainActivity", timeout=45)
        self.wait("Sync")
        print("PASS cold launch", flush=True)


def run(d, fixture):
    def request(cmd):
        if cmd != "start":
            print(cmd, file=fixture.stdin, flush=True)
        if not select.select([fixture.stdout], [], [], 20)[0]:
            raise TimeoutError(f"Peer timeout at {cmd}")
        answer = fixture.stdout.readline().strip()
        if not answer or answer == "unexpected state":
            raise RuntimeError(f"Peer failed at {cmd}")
        if cmd == "code" and not re.fullmatch(r"[0-9]{6}", answer):
            raise RuntimeError("Invalid invitation from peer")
        return answer

    def fields():
        rows = [n for n in d.snapshot().iter("node") if n.get("class") == "android.widget.EditText"]
        if len(rows) < 2:
            raise RuntimeError("Expected address and code fields")
        return rows[:2]

    def connect():
        d.click("Pair and connect")
        d.wait("1 online")
        if request("count") != "1":
            raise RuntimeError("UI and peer disagree on connection count")

    port = int(request("start"))
    d.click("Settings")
    d.wait("1920×1080 · 60 FPS")
    d.wait("Touch & mapping")
    d.click("Quality")
    d.wait("Stream orientation")
    d.wait("Landscape")
    print("PASS default quality, orientation and input entry points", flush=True)
    d.click("Sync")
    d.wait("Background sync")
    switch = next(n for n in d.snapshot().iter("node") if n.get("checkable") == "true")
    if switch.get("checked") != "true":
        d.tap(switch)
    d.wait("Pair for collaboration")
    d.enter(fields()[0], f"10.0.2.2:{port}")
    pin = request("code")
    wrong = "111111" if pin == "000000" else "000000"
    d.enter(fields()[1], wrong)
    d.click("Pair and connect")
    d.wait("Wrong or expired code. Generate a new Sync code and enter it within 60 seconds.")
    if request("count") != "0":
        raise RuntimeError("Invalid PIN connected")
    print("PASS bad code denied with specific recovery guidance", flush=True)
    d.enter(fields()[1], request("code"))
    connect()
    print("PASS Android to desktop PIN pairing", flush=True)
    request("text")
    time.sleep(2)
    d.act("swipe", 540, 1860, 540, 330, 400)
    d.wait("PrismLink E2E payload")
    print("PASS desktop to Android text delivery", flush=True)
    d.act("swipe", 540, 350, 540, 1920, 350)
    request("pause")
    d.wait("0 online")
    d.click("Device details")
    d.wait("Reconnect sync")
    request("resume")
    tree = d.snapshot()
    for n in tree.iter("node"):
        if n.get("text") == "Reconnect sync":
            d.tap(n)
            break
    d.wait("Online")
    if request("count") != "1":
        raise RuntimeError("Trusted reconnect failed")
    print("PASS trusted reconnect without another code", flush=True)
    request("revoke")
    d.click("Pair again with a new code")
    d.wait("Pair again · PrismLink E2E")
    d.enter(fields()[1], request("code"))
    connect()
    print("PASS remote revocation and explicit re-pair", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--serial", required=True)
    parser.add_argument("--apk", type=Path, default=ROOT / "apps/android/app/build/outputs/apk/debug/app-debug.apk")
    args = parser.parse_args()
    d = Device(args.serial)
    build = subprocess.check_output(
        ["cargo", "build", "--locked", "-p", "prismlink-peer-daemon", "--example", "sync_e2e",
         "--message-format=json-render-diagnostics"], cwd=ROOT, text=True)
    executable, = [row["executable"] for row in map(json.loads, build.splitlines())
                   if row.get("executable") and row["target"]["name"] == "sync_e2e"]
    d.install(args.apk.resolve(strict=True))
    with tempfile.TemporaryDirectory(prefix="pl-e2e-") as tmp:
        with subprocess.Popen([executable, Path(tmp) / "peer"],
                              stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True) as fixture:
            try:
                run(d, fixture)
            finally:
                fixture.terminate()
                d.adb("shell", "rm", "-f", "/data/local/tmp/prismlink-e2e.xml")


if __name__ == "__main__":
    main()
