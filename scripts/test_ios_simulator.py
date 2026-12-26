import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest


class SimulatorSelectionTests(unittest.TestCase):
    def select(self, **settings):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            scripts = root / "scripts"
            scripts.mkdir()
            script = scripts / "test_ios.sh"
            script.write_bytes(Path(__file__).with_name("test_ios.sh").read_bytes())
            (root / "ios").mkdir()
            (root / "python3").symlink_to(sys.executable)
            devices = {"devices": {
                "com.apple.CoreSimulator.SimRuntime.tvOS-18-0": [
                    {"name": "Custom", "udid": "tv"},
                ],
                "com.apple.CoreSimulator.SimRuntime.iOS-16-4": [
                    {"name": "Custom", "udid": "old"},
                    {"name": "Legacy", "udid": "legacy"},
                ],
                "com.apple.CoreSimulator.SimRuntime.iOS-17-0": [
                    {"name": "Custom", "udid": "compatible"},
                ],
                "com.apple.CoreSimulator.SimRuntime.iOS-18-0": [
                    {"name": "iPhone 16 Pro", "udid": "pro"},
                    {"name": "iPad Pro 11-inch (M4)", "udid": "default"},
                    {"name": "iPhone 16", "udid": "phone"},
                ],
            }}
            for file, body in [
                (scripts / "pixels.sh", "exit 0"),
                (root / "xcodegen", "exit 0"),
                (root / "xcrun", 'if [ "$2" = list ]; then echo "$DEVICES"; else echo "$@"; exit 42; fi'),
            ]:
                file.write_text("#!/bin/sh\n" + body + "\n")
                file.chmod(0o755)
            return subprocess.run(
                ["bash", str(script), "-only-testing:EternalMonitorTests/ClockEstimatorTests"],
                env={"PATH": tmp + os.pathsep + os.defpath, "DEVICES": json.dumps(devices), **settings},
                capture_output=True, text=True,
            )

    def test_default_and_overrides(self):
        for settings, expected in [
            ({}, "default"),
            ({"EM_SIM_NAME": "iPhone 16"}, "phone"),
            ({"EM_SIM_NAME": "missing", "EM_SIM_UDID": "explicit"}, "explicit"),
        ]:
            with self.subTest(settings=settings):
                result = self.select(**settings)
                self.assertEqual(result.returncode, 42, result.stderr)
                self.assertIn(f"simctl bootstatus {expected} -b", result.stdout)

    def test_custom_name_skips_incompatible_runtimes(self):
        result = self.select(EM_SIM_NAME="Custom")
        self.assertEqual(result.returncode, 42, result.stderr)
        self.assertIn("simctl bootstatus compatible -b", result.stdout)

    def test_only_older_runtime_available(self):
        result = self.select(EM_SIM_NAME="Legacy")
        self.assertEqual(result.returncode, 1)
        self.assertIn("Legacy", result.stderr)

    def test_missing_simulator(self):
        result = self.select(EM_SIM_NAME="missing")
        self.assertEqual(result.returncode, 1)
        for word in ("missing", "EM_SIM_NAME", "EM_SIM_UDID"):
            self.assertIn(word, result.stderr)
