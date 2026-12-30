import importlib.util
import tempfile
import os
from pathlib import Path
import unittest
from unittest.mock import patch

spec = importlib.util.spec_from_file_location('windows_remote', Path(__file__).parent / 'win/remote.py')
remote = importlib.util.module_from_spec(spec)
spec.loader.exec_module(remote)


class TargetTests(unittest.TestCase):
    def test_one_alias_for_commands_uploads_and_downloads(self):
        target = {'EM_WIN_SSH': 'test-pc', 'EM_WIN_ADDRESS': '192.0.2.8', 'EM_WIN_GPU': 'amf'}
        with tempfile.TemporaryDirectory() as tmp, patch.dict(os.environ, target, clear=True), \
                patch.object(remote.subprocess, 'run') as run:
            self.assertEqual(remote.stream_target(), ('192.0.2.8', 'amf'))
            remote.main(['sync', 'test-branch'])
            remote.pull(r'C:\result.log', Path(tmp) / 'result.log')
            commands = [call.args[0] for call in run.call_args_list]
            self.assertEqual([c[0] for c in commands], ['ssh', 'scp', 'ssh', 'scp'])
            self.assertEqual(commands[0][-2], 'test-pc')
            self.assertTrue(commands[1][-1].startswith('test-pc:'))
            self.assertEqual(commands[2][-2], 'test-pc')
            self.assertEqual(commands[3][-2], 'test-pc:C:/result.log')

    def test_no_ssh_with_a_partial_or_malformed_target(self):
        for env in ({'EM_WIN_ADDRESS': '192.0.2.8'}, {'EM_WIN_SSH': 'test-pc'},
                    {'EM_WIN_SSH': '-bad', 'EM_WIN_ADDRESS': '192.0.2.8'}):
            with self.subTest(env=env), patch.dict(os.environ, env, clear=True), \
                    patch.object(remote.subprocess, 'run') as run:
                with self.assertRaises(ValueError):
                    remote.ps('Get-Date')
                run.assert_not_called()


class AvailabilityTests(unittest.TestCase):
    def test_idle_guard_is_default(self):
        with patch.dict(os.environ, {}, clear=True), patch.object(remote, 'ps') as call:
            remote.session('test', idle=True)
        self.assertIn('-RequireIdle', call.call_args.args[0])

    def test_explicit_availability_only_skips_idle_guard(self):
        with patch.dict(os.environ, {'EM_PC_AVAILABLE': '1'}, clear=True), patch.object(remote, 'ps') as call:
            remote.session('test', idle=True, run_level='Limited', timeout=30)
        command = call.call_args.args[0]
        self.assertNotIn('-RequireIdle', command)
        self.assertIn('-RunLevel Limited', command)
        self.assertIn('-TimeoutSec 30', command)

    def test_other_values_do_not_skip_idle_guard(self):
        with patch.dict(os.environ, {'EM_PC_AVAILABLE': 'yes'}, clear=True), patch.object(remote, 'ps') as call:
            remote.session('test', idle=True)
        self.assertIn('-RequireIdle', call.call_args.args[0])

class InstalledHostTests(unittest.TestCase):
    def test_selected_installed_path_is_used(self):
        path = r'C:\Program Files\EternalMonitor\EternalMonitor-host.exe'
        with patch.dict(os.environ, {'EM_INSTALLED_HOST': '1', 'EM_INSTALLED_HOST_PATH': path}, clear=True), \
                patch.object(remote, 'ps'), patch.object(remote, 'session') as launch:
            remote.main(['run-host'])
        self.assertIn("-FilePath '" + path + "'", launch.call_args.args[0])

    def test_installed_path_override_does_not_change_source_build_runs(self):
        with patch.dict(os.environ, {'EM_INSTALLED_HOST_PATH': r'C:\wrong.exe'}, clear=True), \
                patch.object(remote, 'ps'), patch.object(remote, 'session') as launch:
            remote.main(['run-host'])
        self.assertIn(remote.REPO + r'\target\release\eternal-host.exe', launch.call_args.args[0])
        self.assertNotIn('wrong.exe', launch.call_args.args[0])

class HostReadinessTests(unittest.TestCase):
    def test_pairings_and_settings_are_isolated_before_every_launch(self):
        for installed in ("0", "1"):
            with self.subTest(installed=installed), patch.dict(os.environ, {"EM_INSTALLED_HOST": installed}, clear=True), \
                    patch.object(remote, 'ps'), patch.object(remote, 'session') as launch:
                remote.main(['run-host', 'ETERNAL_KEYRING_IN_MEMORY=1'])
                command = launch.call_args.args[0].split('Start-Process')[0]
                for key, folder in (("APPDATA", r"\state"), ("LOCALAPPDATA", r"\local-state")):
                    path = remote.quote(remote.ROOT + folder)
                    self.assertIn(f"$env:{key}={path}", command)
                    self.assertIn(f"if ($env:{key} -cne {path})", command)


    def test_run_host_returns_only_once_the_host_listens(self):
        with patch.dict(os.environ, {}, clear=True), patch.object(remote, 'ps') as check, \
                patch.object(remote, 'session'):
            remote.main(['run-host'])
        readiness = check.call_args_list[-1].args[0]
        self.assertIn('UDP transport ready', readiness)
        self.assertIn('HasExited', readiness)

    def test_host_gets_the_temp_and_working_directory_of_an_installed_launch(self):
        path = r'C:\Users\aliyo\AppData\Local\em-runtime\eternal-host.exe'
        with patch.dict(os.environ, {'EM_INSTALLED_HOST': '1', 'EM_INSTALLED_HOST_PATH': path}, clear=True), \
                patch.object(remote, 'ps'), patch.object(remote, 'session') as launch:
            remote.main(['run-host'])
        command = launch.call_args.args[0]
        self.assertIn("GetEnvironmentVariable('TEMP','User')", command)
        self.assertIn(r"-WorkingDirectory 'C:\Users\aliyo\AppData\Local\em-runtime'", command)

class ProbeTokenTests(unittest.TestCase):
    def test_input_probe_confirms_foreground_before_the_viewer_connects(self):
        with patch.object(remote, 'ps') as call:
            remote.main(['probe-arm'])
        command = call.call_args.args[0]
        self.assertIn('UDP transport ready', command)
        self.assertNotIn('Desktop duplication active', command)
        self.assertLess(command.index('UDP transport ready'), command.index('probe.arm'))
        self.assertLess(command.index('probe.arm'), command.index('Armed'))
        self.assertIn('Input probe could not acquire foreground focus', command)

    def test_probe_uses_the_same_limited_token_as_the_host(self):
        with patch.dict(os.environ, {'EM_RUN_LEVEL': 'Limited'}, clear=True), \
                patch.object(remote, 'ps'), patch.object(remote, 'session') as launch:
            remote.main(['probe', 'start', 'fullscreen'])
        self.assertEqual(launch.call_args.kwargs['run_level'], 'Limited')

class PatternDisplayTests(unittest.TestCase):
    def test_pattern_follows_the_selected_capture_output(self):
        name = r'\\.\DISPLAY2'
        with patch.dict(os.environ, {'EM_CAPTURE_DISPLAY': name}, clear=True), \
                patch.object(remote, 'ps'), patch.object(remote, 'session') as launch:
            remote.main(['pattern', 'start'])
        self.assertIn('-DisplayName ' + remote.quote(name), launch.call_args.args[0])

    def test_virtual_capture_uses_the_dynamic_virtual_pattern_target(self):
        with patch.dict(os.environ, {'EM_CAPTURE_DISPLAY': 'virtual'}, clear=True), \
                patch.object(remote, 'ps'), patch.object(remote, 'session') as launch:
            remote.main(['pattern', 'start'])
        self.assertIn('-VirtualDisplay', launch.call_args.args[0])
        self.assertNotIn('-DisplayName', launch.call_args.args[0])

class VddIsolationTests(unittest.TestCase):
    def test_live_stop_runs_in_the_session_and_requires_a_running_host(self):
        with patch.object(remote, 'session') as launch, patch.object(remote, 'ps') as direct:
            remote.main(['stop-host', '--live'])
        self.assertIn('-RequireLive', launch.call_args.args[0])
        self.assertNotIn('-Force', launch.call_args.args[0])
        direct.assert_not_called()
        stop = (Path(__file__).parent / 'win/Stop-Host.ps1').read_text()
        self.assertIn("throw 'No tracked host is running to shut down'", stop)
        self.assertIn("throw 'The tracked host had already exited before its shutdown'", stop)

    def test_installed_host_is_refused_for_a_virtual_only_run(self):
        with patch.dict(os.environ, {'EM_INSTALLED_HOST': '1'}, clear=True), \
                patch.object(remote, 'ps') as direct, patch.object(remote, 'session') as launch:
            with self.assertRaises(ValueError):
                remote.main(['run-host', 'ETERNAL_E2E_VIRTUAL_ONLY=1'])
        direct.assert_not_called()
        launch.assert_not_called()

    def test_vdd_cleanup_rechecks_the_live_primary_in_the_console(self):
        with patch.object(remote, 'session') as launch, patch.object(remote, 'ps') as direct:
            remote.main(['vdd-disable'])
        direct.assert_not_called()
        self.assertIn('Vdd-State.ps1', launch.call_args.args[0])
        self.assertIn('-Disable', launch.call_args.args[0])
        action = (Path(__file__).parent / 'win/Vdd-State.ps1').read_text()
        self.assertLess(action.index('Display-State.ps1'), action.index('schtasks /Run'))
        self.assertLess(action.index('$primary[0].virtual'), action.index('schtasks /Run'))

    def test_display_state_is_read_from_the_session_through_a_file(self):
        with patch.object(remote, 'session') as launch, patch.object(remote, 'ps') as direct:
            remote.main(['display-state'])
        self.assertIn('Display-State.ps1', launch.call_args.args[0])
        self.assertTrue(launch.call_args.kwargs['quiet'])
        self.assertIn('display-state.json', direct.call_args_list[-1].args[0])
        self.assertIn('Remove-Item', direct.call_args_list[0].args[0])

    def test_pattern_start_clears_the_stop_request_and_waits_for_the_pattern(self):
        order = []
        with patch.object(remote, 'ps', side_effect=lambda c: order.append(('ps', c))), \
                patch.object(remote, 'session', side_effect=lambda c, **k: order.append(('session', c))):
            remote.main(['pattern', 'start', 'virtual'])
        self.assertEqual([kind for kind, _ in order], ['ps', 'session', 'ps'])
        self.assertIn('pattern.stop', order[0][1])
        self.assertIn('already running', order[0][1])
        self.assertIn('-VirtualDisplay', order[1][1])
        self.assertIn('pattern.pid.json', order[2][1])
        pattern = (Path(__file__).parent / 'win/Pattern-Window.ps1').read_text()
        self.assertNotIn("Remove-Item (Join-Path $root 'pattern.stop')", pattern)

    def test_stop_flag_and_process_belong_to_our_pattern(self):
        owner = 'ce' * 16
        with patch.dict(remote.os.environ, EM_PATTERN_OWNER=owner), patch.object(remote, 'ps') as direct, \
                patch.object(remote, 'session') as session:
            remote.main(['pattern', 'start', 'virtual'])
            self.assertIn('-Owner ' + remote.quote(owner), session.call_args.args[0])
            self.assertIn('Pattern belongs to a different run', direct.call_args.args[0])
            remote.main(['pattern', 'stop'])
            command = direct.call_args.args[0]
            self.assertLess(command.index('$r.owner'), command.index('pattern.' + owner + '.stop'))
            self.assertNotIn('Remove-Item', command)
        with patch.dict(remote.os.environ, EM_PATTERN_OWNER="../another"), patch.object(remote, 'ps') as direct:
            with self.assertRaises(ValueError):
                remote.main(['pattern', 'stop'])
            direct.assert_not_called()

    def test_pattern_stop_confirms_the_pattern_process_exited(self):
        with patch.object(remote, 'ps') as direct:
            remote.main(['pattern', 'stop'])
        command = direct.call_args.args[0]
        self.assertLess(command.index('pattern.pid.json'), command.index('pattern.stop'))
        self.assertLess(command.index('$pattern.Handle'), command.index('pattern.stop'))
        self.assertIn('$pattern.WaitForExit(20000)', command)
        self.assertIn('StartTime', command)
        self.assertIn('The test pattern window did not exit', command)

    def test_virtual_host_checks_the_exact_artifact_before_launch(self):
        args = ['run-host', 'ETERNAL_E2E_VIRTUAL_ONLY=1', 'ETERNAL_USB_DIRECT=127.0.0.1:0']
        with patch.dict(os.environ, {'EM_CAPTURE_DISPLAY': 'virtual'}, clear=True), \
                patch.object(remote, 'ps') as direct, patch.object(remote, 'session') as launch:
            remote.main(args)
            command = launch.call_args.args[0]
            self.assertIn("$env:ETERNAL_KEYRING_IN_MEMORY='1'", command.split("Start-Process")[0])
            self.assertIn('Open-VirtualTestHost.ps1', direct.call_args_list[1].args[0])
            self.assertLess(command.index('Open-VirtualTestHost.ps1'), command.index('Start-Process'))
            self.assertLess(command.index('Start-Process'), command.index('$verified.Dispose()'))
            self.assertIn(r'\fixture\eternal-host.exe', command)
            self.assertNotIn(r'\target\release', command)
        with patch.dict(os.environ, {'EM_CAPTURE_DISPLAY': 'virtual'}, clear=True), \
                patch.object(remote, 'ps', side_effect=[None, ValueError('untrusted binary')]), \
                patch.object(remote, 'session') as launch:
            with self.assertRaisesRegex(ValueError, 'untrusted binary'):
                remote.main(args)
            launch.assert_not_called()
            with self.assertRaisesRegex(ValueError, 'isolated USB'):
                remote.main(args[:-1])

    def test_a_failed_screenshot_leaves_no_earlier_evidence(self):
        with tempfile.TemporaryDirectory() as tmp:
            stale = Path(tmp) / 'windows' / 'R-vdd-connected.png'
            stale.parent.mkdir()
            stale.write_bytes(b'old')
            with patch.object(remote, 'EVIDENCE', Path(tmp)), \
                    patch.dict(os.environ, {'EM_CAPTURE_DISPLAY': 'virtual'}, clear=True), \
                    patch.object(remote, 'session', side_effect=remote.subprocess.CalledProcessError(1, 'shot')) as shot, \
                    patch.object(remote, 'pull') as pull:
                with self.assertRaises(remote.subprocess.CalledProcessError):
                    remote.main(['shot', 'R-vdd-connected'])
            self.assertFalse(stale.exists())
            self.assertIn('-VirtualDisplay', shot.call_args.args[0])
            pull.assert_not_called()

    def test_virtual_screenshot_renders_only_the_verified_pattern_window(self):
        script = (Path(__file__).parent / 'win/Take-Screenshot.ps1').read_text()
        virtual = script[script.index('if (!$VirtualDisplay) {'):]
        virtual = virtual[virtual.index('return\n}'):]
        self.assertNotIn('CopyFromScreen', virtual)
        self.assertIn('PrintWindow', virtual)
        # Identity before and after rendering, and the pattern, before saving.
        self.assertLess(virtual.index('$after = Get-PatternTarget'), virtual.index('Test-Pattern $bitmap'))
        self.assertLess(virtual.index('Test-Pattern $bitmap'), virtual.index('$bitmap.Save'))

    def test_virtual_pattern_identifies_the_display_by_monitor_hardware_id(self):
        pattern = (Path(__file__).parent / 'win/Pattern-Window.ps1').read_text()
        monitor = (Path(__file__).parent / 'win/Virtual-Monitor.ps1').read_text()
        self.assertNotIn('!screen.Primary', pattern)
        self.assertIn('0x007E', pattern)
        self.assertIn('Screen.FromHandle(Handle)', pattern)
        self.assertIn('ids.Length == 1', monitor)
        self.assertIn(r'@"MONITOR\MTT1337\"', monitor)


if __name__ == '__main__':
    unittest.main()
