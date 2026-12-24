# SPDX-License-Identifier: MPL-2.0
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

import e2e
from e2e_android import Device


class E2eContract(unittest.TestCase):
    def test_disallows_physical_device(self):
        for serial in ("R123", "10.0.0.1:5555", "", "emulator-foo"):
            with self.assertRaises(ValueError):
                Device(serial)

    def test_does_not_replace_an_installed_package(self):
        device = Device("emulator-5554")
        with patch.object(device, "adb", return_value="package:com.crackrammer.prismlink") as adb:
            with self.assertRaisesRegex(RuntimeError, "fresh emulator"):
                device.install(Path("example.apk"))
            self.assertEqual(adb.call_count, 1)

    def test_adb_error_does_not_expose_code(self):
        device = Device("emulator-5554")
        error = subprocess.CalledProcessError(1, ["input", "text", "123456"])
        with patch.object(subprocess, "check_output", side_effect=error):
            with self.assertRaises(RuntimeError) as failure:
                device.act("text", "123456")
            self.assertNotIn("123456", str(failure.exception))

    def test_rejects_stale_ui_dump(self):
        device = Device("emulator-5554")
        with patch.object(device, "adb", return_value="ERROR: could not get idle state") as adb, \
             patch("time.sleep"):
            with self.assertRaisesRegex(RuntimeError, "fresh UI snapshot"):
                device.snapshot()
            self.assertFalse(any(call.args[0] == "exec-out" for call in adb.call_args_list))

    def run_plan(self, result):
        with tempfile.TemporaryDirectory() as directory:
            report = Path(directory) / "report.json"
            with patch.object(sys, "argv", ["e2e.py", "--suite", "all", "--soak", "--serial",
                                            "emulator-5554", "--report", str(report)]), \
                 patch.object(subprocess, "run", return_value=subprocess.CompletedProcess([], result)):
                code = e2e.main()
            return code, json.loads(report.read_text())

    def test_failed_gate_stops_dependent_tests(self):
        code, report = self.run_plan(1)
        self.assertNotEqual(code, 0)
        self.assertEqual(report["remote"]["status"], "failed")
        self.assertEqual(report["android"]["status"], "pending")

    def test_full_matrix(self):
        code, report = self.run_plan(0)
        self.assertEqual(code, 0)
        self.assertEqual(list(report), ["remote", "peers", "launcher", "ui", "android", "soak"])
        self.assertTrue(all(step["status"] == "passed" for step in report.values()))
