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
                patch.object(remote, 'session') as launch:
            remote.main(['pattern', 'start'])
        self.assertIn('-DisplayName ' + remote.quote(name), launch.call_args.args[0])

    def test_virtual_capture_uses_the_dynamic_virtual_pattern_target(self):
        with patch.dict(os.environ, {'EM_CAPTURE_DISPLAY': 'virtual'}, clear=True), \
                patch.object(remote, 'session') as launch:
            remote.main(['pattern', 'start'])
        self.assertIn('-VirtualDisplay', launch.call_args.args[0])
        self.assertNotIn('-DisplayName', launch.call_args.args[0])

if __name__ == '__main__':
    unittest.main()
