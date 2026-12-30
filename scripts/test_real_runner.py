import contextlib
import io
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch

import e2e_real


class RealRunnerCleanupTests(unittest.TestCase):
    def setUp(self):
        # These tests need no simulator, so none is looked up.
        environment = patch.dict(os.environ, {'EM_SIM_UDID': 'SIM-TEST'})
        environment.start()
        self.addCleanup(environment.stop)

    def test_invalid_destination_fails_before_running_any_console_command(self):
        for env in ({'EM_WIN_SSH': 'test-pc'}, {'EM_WIN_ADDRESS': '192.0.2.8'},
                    {'EM_WIN_ADDRESS': '192.0.2.8:8', 'EM_WIN_SSH': 'test-pc'},
                    {'EM_WIN_GPU': 'no-such-gpu'}):
            with self.subTest(env=env), patch.dict(os.environ, env, clear=True), \
                    patch.object(e2e_real, 'remote') as remote, \
                    patch('sys.argv', ['e2e_real.py', '--rows', 'R-baseline']), \
                    contextlib.redirect_stderr(io.StringIO()), self.assertRaises(SystemExit) as caught:
                e2e_real.main()
            self.assertEqual(caught.exception.code, 2)
            remote.assert_not_called()

    def test_amd_reference_target_selects_its_encoder_and_receiver_address(self):
        rows = ['R-baseline', 'R-amf-h264-loss3', 'R-amf-burst', 'R-nvenc-h264']
        with tempfile.TemporaryDirectory() as tmp:
            runs = []

            def remote(*args, **kwargs):
                if args[0] == 'run-host':
                    runs.append((args, kwargs['env']))
                    raise subprocess.CalledProcessError(1, ['run-host'])
                if args[0] == 'host-info':
                    return 'null'
                return ''

            env = {'EM_WIN_SSH': 'test-pc', 'EM_WIN_ADDRESS': '192.0.2.8', 'EM_WIN_GPU': 'amf',
                   'EM_EVIDENCE_DIR': tmp, 'EM_SIM_UDID': 'SIM-TEST'}
            with patch.dict(os.environ, env, clear=True), \
                    patch.object(e2e_real, 'remote', side_effect=remote), \
                    patch.object(e2e_real, 'run'), \
                    patch.object(e2e_real.subprocess, 'run', return_value=subprocess.CompletedProcess([], 1)), \
                    contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(io.StringIO()):
                # Each simulated startup failure must stop that run immediately.
                for row in rows:
                    with patch('sys.argv', ['e2e_real.py', '--rows', row]):
                        self.assertEqual(e2e_real.main(), 1)
            self.assertEqual(len(runs), len(rows))
            for args, env in runs[:3]:
                self.assertEqual(env['EM_REMOTE_HOST'], '192.0.2.8')
                self.assertIn('ETERNAL_ENCODER=h264_amf', args)
            self.assertIn('ETERNAL_DROP=0.03', runs[1][0])
            self.assertEqual(runs[1][1]['EM_REQUIRE_REPAIRS'], '1')
            self.assertEqual(runs[2][1]['EM_BITRATE_MBPS'], '40')
            self.assertIn('ETERNAL_ENCODER=h264_nvenc', runs[3][0])

    def test_early_gui_failure_survives_missing_or_partial_stream_results(self):
        for partial in (None, '{'):
            with self.subTest(partial=partial), tempfile.TemporaryDirectory() as directory:
                path = Path(directory) / 'R-gui' / 'result.json'
                path.parent.mkdir()
                if partial is not None:
                    path.write_text(partial)
                e2e_real.fail(path, 'No Home controls')
                e2e_real.fail(path, 'Cleanup also failed')
                self.assertEqual(json.loads(path.read_text()), {
                    'scenario': 'R-gui', 'status': 'FAIL',
                    'errors': ['No Home controls', 'Cleanup also failed'],
                })

    def test_vdd_checks_measured_stream_before_separate_host_exit_session(self):
        after_measurement = False
        states = iter((True, False, True))
        pixel_paths = []
        with tempfile.TemporaryDirectory() as directory:
            def remote(*args, **kwargs):
                if args == ('host-info',): return 'null'
                if args == ('vdd-state',):
                    return json.dumps(dict(disabled=next(states, True), settings_xml=
                        '<vdd_settings><resolutions><resolution><width>2420</width><height>1668</height>'
                        '<refresh_rate>60</refresh_rate></resolution></resolutions></vdd_settings>'))
                if args == ('log',):
                    return ('Desktop duplication active\nEncoder opened encoder="h264_nvenc"\n' +
                            'Keyframe request received\n' * (3 if after_measurement else 2))
                return ''

            def run(command, **kwargs):
                if Path(command[0]).name == 'pixels.sh': pixel_paths.append(Path(command[1]).name)
                return ''

            def host_exit(*args):
                nonlocal after_measurement
                after_measurement = True

            class Stream:
                returncode = 0
                def __init__(self, command, *, env, **kwargs):
                    self.polls = 0
                    row = Path(env['EM_OUTPUT_DIR'])
                    (row / 'app.log').write_text('E2E_HELLO w=1668 h=2420 refresh_hz=60\nw=2420 h=1668')
                    (row / 'result.json').write_text(json.dumps(dict(status='PASS', measured_seconds=20)))
                def poll(self):
                    self.polls += 1
                    return None if self.polls == 1 else 0

            with patch.dict(os.environ, {'EM_EVIDENCE_DIR': directory}), \
                    patch('sys.argv', ['e2e_real.py', '--rows', 'R-vdd']), \
                    patch.object(e2e_real, 'remote', side_effect=remote), \
                    patch.object(e2e_real, 'run', side_effect=run), \
                    patch.object(e2e_real, 'verify_vdd_host_exit', side_effect=host_exit), \
                    patch.object(e2e_real.time, 'sleep'), \
                    patch.object(e2e_real.subprocess, 'run', return_value=subprocess.CompletedProcess([], 1)), \
                    patch.object(e2e_real.subprocess, 'Popen', Stream), \
                    contextlib.redirect_stdout(io.StringIO()):
                self.assertEqual(e2e_real.main(), 0)
            row = Path(directory) / 'real/R-vdd'
            self.assertEqual(json.loads((row / 'result.json').read_text())['keyframe_requests'], 2)
            self.assertEqual((row / 'host.log').read_text().count('Keyframe request received'), 3)
            self.assertEqual((row / 'host-measurement.log').read_text().count('Keyframe request received'), 2)
        self.assertEqual(pixel_paths, ['R-vdd-connected.png'])

    def test_pairing_build_does_not_skip_first_release_stream_build(self):
        builds = []
        with tempfile.TemporaryDirectory() as directory:
            container = Path(directory) / 'container'
            (container / 'tmp').mkdir(parents=True)
            (container / 'tmp/eternal-e2e.log').write_text('pairing evidence')

            def complete(env):
                (Path(env['EM_OUTPUT_DIR']) / 'result.json').write_text(
                    json.dumps(dict(scenario=env['EM_SCENARIO'], status='PASS', errors=[])))

            def run(command, *, env=None, **kwargs):
                if Path(command[0]).name == 'e2e_pairing.sh':
                    complete(env)
                return str(container)

            def remote(*args, **kwargs):
                if args == ('host-info',): return 'null'
                if args == ('log',): return 'pairing_code=123456'
                return ''

            class Stream:
                returncode = 0
                def __init__(self, command, *, env, **kwargs):
                    builds.append(env['EM_SKIP_BUILD'])
                    complete(env)
                def poll(self): return 0

            with patch.dict(os.environ, {'EM_EVIDENCE_DIR': directory}), \
                    patch('sys.argv', ['e2e_real.py', '--rows', 'R-pairing', 'R-baseline', 'R-nvenc-h264']), \
                    patch.object(e2e_real, 'remote', side_effect=remote), \
                    patch.object(e2e_real, 'run', side_effect=run), \
                    patch.object(e2e_real, 'check_stream'), \
                    patch.object(e2e_real.subprocess, 'run', return_value=subprocess.CompletedProcess([], 1)), \
                    patch.object(e2e_real.subprocess, 'Popen', Stream), \
                    contextlib.redirect_stdout(io.StringIO()):
                self.assertEqual(e2e_real.main(), 0)
        self.assertEqual(builds, ['0', '1'])

    def run_failure(self, remote):
        with tempfile.TemporaryDirectory() as directory:
            with patch.dict(os.environ, {'EM_EVIDENCE_DIR':directory}), \
                    patch('sys.argv',['e2e_real.py']), patch.object(e2e_real,'remote',side_effect=remote), \
                    contextlib.redirect_stdout(io.StringIO()):
                self.assertEqual(e2e_real.main(),1)
            results = [json.loads((Path(directory)/'real'/row/'result.json').read_text())
                       for row in e2e_real.SCENARIOS]
            self.assertEqual(results[0]['status'],'FAIL')
            self.assertTrue(all(r['status']=='NOT RUN' for r in results[1:]))
            return results[0]

    def test_preexisting_host_is_never_stopped(self):
        calls = []
        def remote(*args, **kwargs):
            calls.append(args)
            return '{"id":123}'
        result = self.run_failure(remote)
        self.assertEqual(calls,[('host-info',)])
        self.assertIn('already tracked',result['errors'][-1])

    def test_partial_pattern_launch_is_closed_before_stopping_matrix(self):
        calls = []
        def remote(*args, **kwargs):
            calls.append(args)
            if args==('host-info',): return 'null'
            if args==('pattern','start'): raise subprocess.CalledProcessError(1,args)
            return ''
        self.run_failure(remote)
        self.assertEqual(calls,[('host-info',),('pattern','start'),('pattern','stop')])

    def test_partial_host_launch_uses_force_cleanup_after_graceful_failure(self):
        calls = []
        def remote(*args, **kwargs):
            calls.append(args)
            if args==('host-info',): return 'null'
            if args[0]=='run-host' or args==('stop-host',):
                raise subprocess.CalledProcessError(1,args)
            return ''
        result = self.run_failure(remote)
        launched = next(call for call in calls if call[0] == 'run-host')
        self.assertIn('ETERNAL_USB_DIRECT=127.0.0.1:0', launched)
        self.assertIn(('stop-host','--kill'),calls)
        self.assertEqual(calls[-1],('pattern','stop'))
        self.assertTrue(any('Host cleanup' in error for error in result['errors']))

    def test_invalid_log_encoding_does_not_skip_cleanup(self):
        calls = []
        def remote(*args, **kwargs):
            calls.append(args)
            if args == ('host-info',): return 'null'
            if args[0] == 'run-host': raise OSError('test host launch failed')
            if args == ('log',):
                raise UnicodeDecodeError('utf-8', b'\x83', 0, 1, 'invalid byte')
            return ''
        self.run_failure(remote)
        self.assertIn(('stop-host',), calls)
        self.assertEqual(calls[-1], ('pattern', 'stop'))

    def run_input_geometry(self, size, probe_size):
        calls = []
        def remote(*args, **kwargs):
            calls.append((args, kwargs))
            if args == ('host-info',): return 'null'
            if args == ('probe-info',):
                return json.dumps(dict(x=0, y=0, width=probe_size[0], height=probe_size[1], pid=123))
            if args[0] == 'run-host': raise subprocess.CalledProcessError(1, args)
            return ''
        with tempfile.TemporaryDirectory() as directory:
            with patch.dict(os.environ, {'EM_EVIDENCE_DIR':directory, 'EM_SIZE':size}), \
                    patch('sys.argv', ['e2e_real.py', '--rows', 'R-input']), \
                    patch.object(e2e_real, 'remote', side_effect=remote), \
                    patch.object(e2e_real, 'run', return_value=directory), \
                    contextlib.redirect_stdout(io.StringIO()):
                self.assertEqual(e2e_real.main(), 1)
            result = json.loads((Path(directory)/'real/R-input/result.json').read_text())
        return calls, result

    def test_input_uses_current_primary_display_geometry(self):
        calls, _ = self.run_input_geometry('3440x1440', (3440, 1440))
        args, kwargs = next(call for call in calls if call[0][0] == 'run-host')
        self.assertIn('ETERNAL_INPUT_WINDOW_PID=123', args)
        self.assertEqual(kwargs['env']['EM_SIZE'], '3440x1440')
        self.assertEqual(kwargs['env']['EM_INPUT_WIDTH'], '3440')
        self.assertEqual(kwargs['env']['EM_INPUT_HEIGHT'], '1440')
        self.assertIn(('probe', 'stop'), [call[0] for call in calls])

    def test_wrong_probe_geometry_prevents_input_host_start(self):
        calls, result = self.run_input_geometry('3440x1440', (1920, 1080))
        self.assertFalse(any(call[0][0] == 'run-host' for call in calls))
        self.assertIn('3440x1440 primary screen', result['errors'][-1])
        self.assertEqual(calls[-1][0], ('probe', 'stop'))


class RealRunnerSimulatorTests(unittest.TestCase):
    DEVICES = json.dumps({'devices': {'com.apple.CoreSimulator.SimRuntime.iOS-18-0': [
        {'name': 'iPhone 16', 'udid': 'phone'}, {'name': 'iPad Pro 11-inch (M4)', 'udid': 'default'}]}})

    def run_rows(self, rows, settings, listing=DEVICES):
        """Run rows with everything mocked. Returns the exit code, results and the simulator each step used."""
        used = []
        remotes = []
        lists = []
        with tempfile.TemporaryDirectory() as directory:
            container = Path(directory) / 'container'
            (container / 'tmp').mkdir(parents=True)
            milestones = container / 'tmp/eternal-e2e.log'
            milestones.write_text('milestones')

            def complete(env):
                used.append(('test', env['EM_SIM_UDID']))
                row = Path(env['EM_OUTPUT_DIR'])
                (row / 'app.log').write_text('w=2420 h=1668')
                (row / 'result.json').write_text(json.dumps(dict(status='PASS', errors=[])))

            def run(command, *, env=None, **kwargs):
                if command[0] == 'xcrun':
                    used.append((command[2], command[3]))
                    if command[2] == 'launch':
                        milestones.write_text('E2E_FIRST_FRAME w=2420 h=1668')
                elif Path(command[0]).name == 'screenshot.sh':
                    self.assertEqual(Path(command[2]).name, 'vdd-host-exit.png')
                    used.append(('screenshot', command[1]))
                elif Path(command[-1]).name in ('e2e_pairing.sh', 'e2e_lifecycle.sh', 'e2e_input.py'):
                    complete(env)
                return str(container)

            # Before the row, connected, disconnected, before the host's exit, after it.
            states = iter((True, False, True, False, True))

            def remote(*args, **kwargs):
                remotes.append(args)
                if args == ('host-info',): return 'null'
                if args == ('log',): return 'pairing_code=123456'
                if args == ('vdd-state',): return json.dumps(dict(disabled=next(states, True)))
                if args == ('probe-info',): return json.dumps(dict(x=0, y=0, width=1920, height=1080, pid=1))
                return ''

            class Process:
                returncode = 0
                def __init__(self, command, *, env, **kwargs):
                    self.controller = 'remote_lifecycle.py' in str(command)
                    self.polls = 0
                    if not self.controller: complete(env)
                def poll(self):
                    self.polls += 1
                    return None if self.controller or self.polls == 1 else 0
                def terminate(self): pass
                def wait(self, timeout=None): return 0

            def process(command, **kwargs):
                if command[:3] == ['xcrun', 'simctl', 'list']:
                    lists.append(command)
                    if listing is None: raise subprocess.CalledProcessError(1, command, stderr='CoreSimulator is broken')
                    return subprocess.CompletedProcess(command, 0, listing, '')
                return subprocess.CompletedProcess(command, 1)

            environment = {key: value for key, value in os.environ.items() if not key.startswith('EM_')}
            output = io.StringIO()
            with patch.dict(os.environ, dict(environment, EM_EVIDENCE_DIR=directory, **settings), clear=True), \
                    patch('sys.argv', ['e2e_real.py', '--rows', *rows]), \
                    patch.object(e2e_real, 'remote', side_effect=remote), \
                    patch.object(e2e_real, 'run', side_effect=run), \
                    patch.object(e2e_real, 'check_stream'), \
                    patch.object(e2e_real, 'check_vdd_mode'), \
                    patch.object(e2e_real.time, 'sleep'), \
                    patch.object(e2e_real.subprocess, 'run', side_effect=process), \
                    patch.object(e2e_real.subprocess, 'Popen', Process), \
                    contextlib.redirect_stdout(output):
                code = e2e_real.main()
            results = {row: json.loads((Path(directory) / 'real' / row / 'result.json').read_text()) for row in rows}
        self.output = output.getvalue()
        return code, results, used, remotes, lists

    def test_every_step_of_every_row_uses_one_simulator(self):
        rows = ['R-baseline', 'R-pairing', 'R-reconnect', 'R-vdd', 'R-input']
        for settings, expected, listed in [
            ({}, 'default', 1),
            ({'EM_SIM_NAME': 'iPhone 16'}, 'phone', 1),
            ({'EM_SIM_NAME': 'missing', 'EM_SIM_UDID': 'explicit'}, 'explicit', 0),
        ]:
            with self.subTest(settings=settings):
                code, results, used, _, lists = self.run_rows(rows, settings)
                self.assertEqual(code, 0, self.output)
                self.assertEqual(len(lists), listed)
                self.assertEqual({udid for _, udid in used}, {expected})
                # Five rows, the logs of three and the virtual display's host exit.
                self.assertEqual([step for step, _ in used], [
                    'test', 'test', 'get_app_container', 'test', 'get_app_container',
                    'test', 'get_app_container', 'launch', 'screenshot', 'terminate', 'test', 'get_app_container'])

    def test_no_simulator_leaves_the_pc_alone(self):
        def with_id(udid):
            return json.dumps({'devices': {'com.apple.CoreSimulator.SimRuntime.iOS-18-0': [
                {'name': 'iPad Pro 11-inch (M4)', 'udid': udid}]}})

        for settings, listing, message in [
            ({'EM_SIM_NAME': 'missing'}, self.DEVICES, "'missing'"),
            ({}, None, 'CoreSimulator is broken'),
            ({}, 'not json', 'could not be read'),
            ({}, with_id(''), 'invalid simulator UDID'),
            ({}, with_id('  '), 'invalid simulator UDID'),
            ({}, with_id(None), 'invalid simulator UDID'),
            ({}, with_id(123), 'invalid simulator UDID'),
        ]:
            with self.subTest(message=message, listing=listing):
                code, results, used, remotes, _ = self.run_rows(['R-pairing', 'R-baseline'], settings, listing)
                self.assertEqual(code, 1)
                self.assertEqual((used, remotes), ([], []))
                self.assertEqual(results['R-pairing']['status'], 'FAIL')
                self.assertIn(message, results['R-pairing']['errors'][-1])
                self.assertEqual(results['R-baseline']['status'], 'NOT RUN')

    def test_listing_the_rows_needs_no_tools(self):
        with patch('sys.argv', ['e2e_real.py', '--list']), \
                patch.object(e2e_real.subprocess, 'run', side_effect=AssertionError('no tool may run')), \
                contextlib.redirect_stdout(io.StringIO()) as output:
            self.assertEqual(e2e_real.main(), 0)
        self.assertEqual(output.getvalue().split(), list(e2e_real.SCENARIOS))


if __name__ == '__main__':
    unittest.main()
