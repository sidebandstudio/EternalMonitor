import json
import os
from pathlib import Path
import plistlib
import subprocess
import sys
import tempfile
import unittest

from ios_test_run import make_run


class SimulatorRunTests(unittest.TestCase):
    def test_wifi_pairing_for_cable_needs_an_explicit_external_host(self):
        # Stop at argument validation. No simulator or host is needed.
        with tempfile.TemporaryDirectory() as tmp:
            script = Path(tmp) / "e2e_every_role.sh"
            script.write_bytes(Path(__file__).with_name(script.name).read_bytes())
            for args, host in [
                (["wifi", "--pair-over-wifi"], "192.0.2.1:9876"),
                (["cable", "--pair-over-wifi"], ""),
                (["cable", "--pair-over-wifi", "extra"], "192.0.2.1:9876"),
                (["cable", "--unknown"], "192.0.2.1:9876"),
            ]:
                with self.subTest(args=args, host=host):
                    result = subprocess.run(["bash", str(script), *args],
                                            env={"PATH": os.defpath, "HOME": tmp, "EM_ROLE_HOST": host},
                                            capture_output=True, text=True)
                    self.assertEqual(result.returncode, 2)
                    self.assertIn("external test host", result.stderr)

    def test_cable_consent_uses_only_the_release_target_and_a_private_port(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            app = root / "Release app" / "EternalMonitor.app"
            app.mkdir(parents=True)
            old = "__TESTROOT__/Debug/EternalMonitor.app"
            template = root / "Example.xctestrun"
            template.write_bytes(plistlib.dumps({"EternalMonitorUITests": {
                "UITargetAppPath": old,
                "DependentProductPaths": [old, old + "/PlugIns/Unit.xctest", "runner"],
                "EnvironmentVariables": {"EM_USB_CONSENT_PORT": "9877"},
            }}))
            env = {"EM_USB_CONSENT_PORT": "29871"}
            cable = plistlib.loads(Path(make_run(root, env, ui_app=app)).read_bytes())["EternalMonitorUITests"]
            self.assertEqual(cable["EnvironmentVariables"], env)
            self.assertEqual(cable["UITargetAppPath"], str(app.resolve()))
            self.assertEqual(cable["DependentProductPaths"], [str(app.resolve()), "runner"])
            plain = plistlib.loads(Path(make_run(root, {})).read_bytes())["EternalMonitorUITests"]
            self.assertEqual(plain["UITargetAppPath"], old)
            self.assertNotIn("EM_USB_CONSENT_PORT", plain["EnvironmentVariables"])

    def test_parallel_runs_keep_the_shared_products_and_each_others_hosts_private(self):
        with tempfile.TemporaryDirectory() as tmp:
            products = Path(tmp) / "Build Products"
            products.mkdir()
            template = products / "Example.xctestrun"
            original = plistlib.dumps({
                "EternalMonitorTests": {},
                "EternalMonitorUITests": {"EnvironmentVariables": {
                    "EM_PAIRING_CODE": "stale", "EM_LIFECYCLE_DIR": "/old",
                    "EM_PAIRING_HOST_LOG": "/another/test/host.log",
                    "EM_ROLE_HOST": "old", "EM_ROLE_USB_PORT": "19871",
                    "EM_ROLE_PAIR_OVER_WIFI": "1", "OTHER": "kept",
                }},
            })
            template.write_bytes(original)
            deck = Path(make_run(products, {"EM_DECK_HOST": "desktop", "EM_PAIRING_CODE": "private"}))
            # A run being written by another process must not become our template.
            (products / ".em-incomplete.xctestrun").touch()
            roles = Path(make_run(products, {"EM_ROLE_HOST": "other"}, screenshots=True))
            self.assertNotEqual(deck, roles)
            self.assertEqual(deck.parent.resolve(), products.resolve())
            self.assertEqual(deck.stat().st_mode & 0o077, 0)
            self.assertEqual(template.read_bytes(), original)
            first = plistlib.loads(deck.read_bytes())["EternalMonitorUITests"]
            self.assertEqual(first["EnvironmentVariables"], {
                "OTHER": "kept", "EM_DECK_HOST": "desktop", "EM_PAIRING_CODE": "private",
            })
            second = plistlib.loads(roles.read_bytes())
            self.assertEqual(second["EternalMonitorUITests"]["EnvironmentVariables"],
                             {"OTHER": "kept", "EM_ROLE_HOST": "other"})
            for target in second.values():
                self.assertEqual(target["PreferredScreenCaptureFormat"], "screenshots")


class SimulatorSelectionTests(unittest.TestCase):
    def select(self, **settings):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            scripts = root / "scripts"
            scripts.mkdir()
            script = scripts / "test_ios.sh"
            for name in ("test_ios.sh", "ios_simulator.py", "ios_test_run.py"):
                (scripts / name).write_bytes(Path(__file__).with_name(name).read_bytes())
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
                (root / "xcodebuild", 'echo "xcodebuild $*" >> "$CALLS"'),
                (root / "xcrun", 'echo "xcrun $*" >> "$CALLS"\n'
                 'if [ "$2" = list ]; then echo "$DEVICES"; exit "${LIST_STATUS:-0}"; else echo "$@"; exit 42; fi'),
            ]:
                file.write_text("#!/bin/sh\n" + body + "\n")
                file.chmod(0o755)
            calls = root / "calls"
            calls.touch()
            (root / "build").mkdir()
            (root / "build/px").touch()
            (root / "derived/Build/Products").mkdir(parents=True)
            result = subprocess.run(
                ["bash", str(script), "-only-testing:EternalMonitorTests/ClockEstimatorTests"],
                env={"PATH": tmp + os.pathsep + os.defpath, "DEVICES": json.dumps(devices), "CALLS": str(calls),
                     "EM_DERIVED_DATA": str(root / "derived"), **settings},
                capture_output=True, text=True,
            )
            self.calls = calls.read_text().splitlines()
            return result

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

    def test_explicit_udid_needs_no_list(self):
        result = self.select(EM_SIM_NAME="missing", EM_SIM_UDID="explicit", LIST_STATUS="1")
        self.assertEqual(result.returncode, 42, result.stderr)
        self.assertEqual(self.calls, ["xcrun simctl bootstatus explicit -b"])

    def test_build_only_needs_no_simulator(self):
        for settings in ({}, {"EM_SIM_NAME": "missing"}, {"EM_SIM_UDID": "explicit"}):
            with self.subTest(settings=settings):
                result = self.select(EM_BUILD_ONLY="1", LIST_STATUS="1", **settings)
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertEqual(len(self.calls), 1, self.calls)
                self.assertIn("xcodebuild build-for-testing", self.calls[0])
                self.assertIn("-destination generic/platform=iOS Simulator ARCHS=arm64", self.calls[0])

    def test_failed_or_malformed_list(self):
        for settings, message in [
            ({"LIST_STATUS": "1"}, "Could not list simulators"),
            ({"DEVICES": "not json"}, "could not be read"),
            ({"DEVICES": "[]"}, "could not be read"),
            ({"DEVICES": "{}"}, "could not be read"),
            ({"DEVICES": '{"devices": {"com.apple.CoreSimulator.SimRuntime.iOS-18-0": [{}]}}'}, "could not be read"),
        ]:
            with self.subTest(settings=settings):
                result = self.select(**settings)
                self.assertEqual(result.returncode, 1)
                self.assertIn(message, result.stderr)
                self.assertNotIn("Traceback", result.stderr)
                self.assertEqual(self.calls, ["xcrun simctl list -j devices available"])


class SimulatorStartupTests(unittest.TestCase):
    stall = ("EternalMonitorUITests-Runner (4190) encountered an error (Early unexpected exit, "
             "operation never finished bootstrapping - no restart will be attempted. "
             "(Underlying Error: The test runner crashed while preparing to run tests: "
             "EternalMonitorUITests-Runner at -[XCTWaiter(StallHandling) handleStalledWait:]))")
    passed = "Executed 1 test, with 0 failures"

    def launch(self, first, second=passed, ci=True, first_status=65, second_status=0):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            scripts = root / "scripts"
            scripts.mkdir()
            for name in ("test_ios.sh", "ios_second_tries.py", "ios_test_run.py"):
                (scripts / name).write_bytes(Path(__file__).with_name(name).read_bytes())
            (scripts / "ios_simulator.py").write_text('print("duo")')
            (root / "python3").symlink_to(sys.executable)
            for name, body in [
                ("scripts/pixels.sh", "exit 0"),
                ("xcrun", "exit 0"),
                ("xcodebuild", """
set -eu
echo "$*" >> calls
while [ "$1" != -resultBundlePath ]; do shift; done
mkdir "$2"
if [ ! -e started ]; then
    touch started
    echo first > "$2/attempt"
    echo "$FIRST"
    exit "$FIRST_STATUS"
fi
echo second > "$2/attempt"
echo "$SECOND"
exit "$SECOND_STATUS"
"""),
            ]:
                file = root / name
                file.write_text("#!/bin/sh\n" + body + "\n")
                file.chmod(0o755)
            products = root / "derived/Build/Products"
            products.mkdir(parents=True)
            (products / "px").touch()
            (products / "test.xctestrun").write_bytes(plistlib.dumps({"EternalMonitorTests": {}, "EternalMonitorUITests": {}}))
            result = subprocess.run(
                ["bash", str(scripts / "test_ios.sh"), "-only-testing:EternalMonitorUITests/TourTests"],
                cwd=root, capture_output=True, text=True,
                env={"PATH": tmp + os.pathsep + os.defpath, "EM_PREBUILT": "1", "EM_SETTLE": "0", "EM_TEST_STAMP": "session",
                     "GITHUB_ACTIONS": str(ci).lower(), "EM_DERIVED_DATA": str(root / "derived"),
                     "FIRST": first, "SECOND": second, "FIRST_STATUS": str(first_status), "SECOND_STATUS": str(second_status)},
            )
            self.assertTrue((root / "calls").exists(), result.stderr)
            self.assertEqual(list(products.glob(".em-*.xctestrun")), [], "private run file left behind")
            self.calls = (root / "calls").read_text().splitlines()
            self.saved = {p.name.replace("ios-tests-session", ""): (p / "attempt").read_text().strip()
                          for p in (root / "build").glob("*.xcresult")}
            self.boot = [p.read_text().strip() for p in (root / "build").glob("*-bootstrap.log")]
            return result

    def test_ci_retains_the_stalled_runner_and_repeats_the_same_selection(self):
        result = self.launch(self.stall)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.calls, [self.calls[0]] * 2)
        self.assertIn("-only-testing:EternalMonitorUITests/TourTests", self.calls[0])
        self.assertIn("::warning::", result.stdout)
        self.assertEqual(self.boot, [self.stall])
        self.assertEqual(self.saved["-bootstrap.xcresult"], "first")
        self.assertCountEqual(self.saved.values(), ["first", "second"])

    def test_no_replay_of_started_tests_or_other_crashes(self):
        for log, settings in [
            ("Test Suite 'DeckTests' started.\n" + self.stall, {}),
            ("Test Case '-[DeckTests testEdit]' failed.\n" + self.stall, {}),
            (self.passed + "\n" + self.stall, {}),
            (self.stall.replace("handleStalledWait:", "anotherCrash:"), {}),
            (self.stall, {"first_status": 130}),
            (self.stall, {"ci": False}),
        ]:
            with self.subTest(log=log, settings=settings):
                self.assertNotEqual(self.launch(log, **settings).returncode, 0)
                self.assertEqual(len(self.calls), 1)
                self.assertEqual(self.boot, [])

    def test_second_stall_failure_or_empty_selection_still_fails(self):
        for log, status in [(self.stall, 65), ("Executed 1 test, with 1 failure", 65), ("Executed 0 tests", 0)]:
            with self.subTest(log=log):
                self.assertNotEqual(self.launch(self.stall, log, second_status=status).returncode, 0)
                self.assertEqual(len(self.calls), 2)

    def test_ci_names_final_failures_separately_from_successful_retries(self):
        log = "\n".join([
            "Test Case '-[EternalMonitorTests.AudioTests testSwitch]' failed (2.0 seconds).",
            "Test Case '-[EternalMonitorTests.AudioTests testSwitch]' passed (0.3 seconds).",
            "Test Case '-[EternalMonitorTests.DeckTests testEdit]' failed (1.1 seconds).",
            "Test Case '-[EternalMonitorTests.DeckTests testEdit]' failed (1.2 seconds).",
            "Executed 2 tests, with 1 failure",
        ])
        result = self.launch(log)
        self.assertEqual(result.returncode, 65)
        self.assertEqual(result.stdout.count("::error title=Failed test::"), 1)
        self.assertIn("::error title=Failed test::DeckTests.testEdit", result.stdout)
        self.assertIn("::warning title=Passed only on the second try::AudioTests.testSwitch", result.stdout)
        self.assertEqual(len(self.calls), 1)


class SimulatorPinningTests(unittest.TestCase):
    """The UI test and the logs collected after it use one simulator."""

    def run_script(self, name, **settings):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            scripts = root / "scripts"
            scripts.mkdir()
            for file in (name, "ios_simulator.py"):
                (scripts / file).write_bytes(Path(__file__).with_name(file).read_bytes())
            (root / "python3").symlink_to(sys.executable)
            container = root / "container"
            (container / "tmp").mkdir(parents=True)
            (container / "tmp/eternal-e2e.log").write_text("milestones")
            calls = root / "calls"
            calls.touch()
            out = root / "out"
            out.mkdir()
            (out / "result.json").write_text('{"status": "PASS"}')
            devices = root / "devices.json"
            # A second list would name another simulator.
            devices.write_text(json.dumps({"devices": {"com.apple.CoreSimulator.SimRuntime.iOS-18-0": [
                {"name": "iPhone 16", "udid": "phone"}, {"name": "iPad Pro 11-inch (M4)", "udid": "default"}]}}))
            for file, body in [
                (scripts / "test_ios.sh", 'echo "test_ios $EM_SIM_UDID" >> "$CALLS"; exit 1'),
                (root / "xcrun", 'echo "$2 $3" >> "$CALLS"\ncase "$2" in\n'
                 f'list) cat "{devices}"; echo "{{}}" > "{devices}" ;;\nget_app_container) echo "{container}" ;;\nesac'),
            ]:
                file.write_text("#!/bin/sh\n" + body + "\n")
                file.chmod(0o755)
            result = subprocess.run(["bash", str(scripts / name)], capture_output=True, text=True,
                                    env={"PATH": tmp + os.pathsep + os.defpath, "CALLS": str(calls),
                                         "EM_OUTPUT_DIR": str(out), **settings})
            self.files = {path.name: path.read_text() for path in out.iterdir() if path.is_file()}
            return calls.read_text().splitlines(), result

    def test_tests_and_collected_logs_use_one_simulator(self):
        for script, log in (("e2e_pairing.sh", "app.log"), ("e2e_lifecycle.sh", "client.log")):
            for settings, listed, expected in [
                ({}, ["list -j"], "default"),
                ({"EM_SIM_NAME": "iPhone 16"}, ["list -j"], "phone"),
                ({"EM_SIM_NAME": "missing", "EM_SIM_UDID": "explicit"}, [], "explicit"),
            ]:
                with self.subTest(script=script, settings=settings):
                    calls, result = self.run_script(script, **settings)
                    self.assertEqual(calls, [*listed, f"test_ios {expected}", f"get_app_container {expected}"],
                                     result.stderr)
                    self.assertEqual(self.files[log], "milestones")
                    self.assertEqual(json.loads(self.files["result.json"])["status"], "FAIL")

    def test_missing_simulator_stops_before_the_tests(self):
        for script in ("e2e_pairing.sh", "e2e_lifecycle.sh"):
            with self.subTest(script=script):
                calls, result = self.run_script(script, EM_SIM_NAME="missing")
                self.assertEqual(result.returncode, 1)
                self.assertIn("missing", result.stderr)
                self.assertEqual(calls, ["list -j"])
                # An earlier run's PASS must not stand for this one.
                self.assertNotIn("result.json", self.files)


if __name__ == "__main__":
    unittest.main()
