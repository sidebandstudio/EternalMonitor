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

VDD_XML = ('<vdd_settings><resolutions><resolution><width>2420</width><height>1668</height>'
           '<refresh_rate>60</refresh_rate></resolution></resolutions></vdd_settings>')
VDD_APP_LOG = ('E2E_HELLO w=1668 h=2420 refresh_hz=60\n'
               'E2E_DIAGNOSTIC category=decode message=First frame decoded successfully session_id=31 ms_since_start=4\n'
               'E2E_FIRST_FRAME w=2420 h=1668\n')
VDD_RECONNECT = VDD_APP_LOG.replace('session_id=31', 'session_id=32')
PHYSICAL = dict(device=r'\\.\DISPLAY1', primary=True, x=0, y=0, width=3440, height=1440,
                rotation=1, refresh_hz=500, monitors=['MONITOR\\AWS3423\\{4d36e96e}\\0001'], virtual=False)
VIRTUAL = dict(device=r'\\.\DISPLAY2', primary=False, x=3440, y=0, width=2420, height=1668,
               rotation=1, refresh_hz=60, monitors=['MONITOR\\MTT1337\\{4d36e96e}\\0002'], virtual=True)
HOST_LOG = ('E2E USB direct endpoint in use; cabled iPads are ignored\n'
            'E2E virtual-only capture: only the virtual display alone is ever opened\n'
            'E2E virtual-only capture refused a display that is not the virtual display alone device="\\\\\\\\.\\\\DISPLAY1"\n'
            'E2E virtual-only capture: opening the virtual display device="\\\\\\\\.\\\\DISPLAY2"\n'
            'Desktop duplication active\nEncoder opened encoder="h264_nvenc"\n')


class FakePC:
    """The reference PC in the VDD row: the VDD and its screen follow a connected client."""

    def __init__(self, log=HOST_LOG, connected=None, restored=None, fail=()):
        self.host = self._client = self.virtual = False
        self.events = ''
        self.number = 0
        self.calls = []
        self.log = log
        self.connected = connected or [PHYSICAL, VIRTUAL]
        self.restored = restored
        self.fail = fail
        self.host_exits = 0

    @property
    def client(self):
        return self._client

    @client.setter
    def client(self, connected):
        if connected == self._client:
            return
        self._client = connected
        if connected:
            self.number += 1
            self.events += f'E2E_VIRTUAL_CAPTURE_ACTIVE session=1-{self.number} viewer={30+self.number}\n'
        elif self.host:
            self.events += f'E2E_VIRTUAL_CAPTURE_IDLE session=1-{self.number}\nE2E_VIRTUAL_CAPTURE_WAITING pid=1\n'
        else:
            self.events += (f'E2E_VIRTUAL_HOST_QUIT viewer={30+self.number}\n'
                            f'E2E_VIRTUAL_CAPTURE_SHUTDOWN session=1-{self.number}\n'
                            f'session_summary v=1 role=pc session_id={30+self.number} transport=wifi end=shutdown\n')

    def screens(self):
        if self.client:
            return self.connected
        return self.restored if self.restored and self.host_exits else [PHYSICAL]

    def __call__(self, *args, **kwargs):
        self.calls.append(args)
        if args in self.fail:
            raise subprocess.CalledProcessError(1, args)
        if args == ('host-info',):
            return json.dumps({'id': 1}) if self.host else 'null'
        if args[0] == 'run-host':
            self.host = True
            self.virtual = 'ETERNAL_E2E_VIRTUAL_ONLY=1' in args
            self.events = 'E2E_VIRTUAL_CAPTURE_WAITING pid=1\n'
            self.number = 0
        if args[0] == 'stop-host':
            if args == ('stop-host', '--live') and not self.host:
                raise subprocess.CalledProcessError(1, args)
            self.host_exits += self.host
            self.host = self.client = False
        if args == ('rss',):
            if not self.host:
                raise subprocess.CalledProcessError(1, args)
            return json.dumps(dict(pid=1, rss_kib=1))
        if args == ('vdd-state',):
            return json.dumps(dict(disabled=not self.client, settings_xml=VDD_XML))
        if args == ('display-state',):
            return json.dumps(dict(session=1, screens=self.screens()))
        if args == ('log',):
            log = self.log() if callable(self.log) else self.log
            if self.virtual and not self.number:
                log = log.split('E2E virtual-only capture refused')[0]
            return log + '\n' + self.events
        return ''


@unittest.skipIf(os.name == "nt", "The simulator runs on macOS")
class PatternCaptureTests(unittest.TestCase):
    def test_only_a_new_device_of_the_selected_type_can_be_used(self):
        template = 'd9472a43-aab4-4e0b-a099-999998882222'
        fresh = '1ef78165-c242-4cf2-8493-556611223344'
        runtime = 'com.apple.CoreSimulator.SimRuntime.iOS-18-0'
        devices = json.dumps({'devices': {runtime: [{'udid': template, 'deviceTypeIdentifier': 'tablet'}]}})
        for output in [template.upper(), '', 'booted', fresh]:
            with patch.object(subprocess, 'run', side_effect=[
                    subprocess.CompletedProcess([], 0, devices),
                    subprocess.CompletedProcess([], 0, output)]) as simctl:
                if output == fresh:
                    self.assertEqual(e2e_real.ios_simulator.fresh_device(template, {}), fresh)
                else:
                    with self.assertRaises(ValueError):
                        e2e_real.ios_simulator.fresh_device(template, {})
                command = simctl.call_args.args[0]
                self.assertEqual(command[:3], ['xcrun', 'simctl', 'create'])
                self.assertEqual(command[-2:], ['tablet', runtime])

    def test_invalid_simulator_image_is_discarded_before_publication(self):
        with tempfile.TemporaryDirectory() as directory:
            work = Path(directory)
            script = work / "screenshot.sh"
            script.write_bytes(Path(__file__).with_name(script.name).read_bytes())
            # No real simulator or screen. Keep the mock outside the checkout.
            for filename, body in [
                ("xcrun", 'printf "%s" "$SAMPLE" > "$5"'),
                ("pixels.sh", 'test "$2" = --assert-pattern && test "$(cat "$1")" = pattern'),
            ]:
                stub = work / filename
                stub.write_text('#!/bin/sh\n' + body + '\n')
                stub.chmod(0o700)
            out = work / 'accepted.png'
            for image, code in [('wrong', 1), ('pattern', 0)]:
                env = dict(os.environ, TMPDIR=directory, SAMPLE=image, PATH=directory + os.pathsep + os.environ['PATH'])
                result = subprocess.run(['bash', str(script), 'SIM', str(out), '--assert-pattern'], env=env)
                self.assertEqual(result.returncode, code)
                self.assertEqual(out.exists(), code == 0)
                self.assertEqual(list(work.rglob('screen.png')), [])
            self.assertEqual(out.read_bytes(), b'pattern')


class Clock:
    """time for e2e_real: sleeps take no time, and each reading moves on a second."""

    def __init__(self):
        self.now = 0

    def monotonic(self):
        self.now += 1
        return self.now

    def sleep(self, seconds):
        pass

    def time_ns(self):
        return 1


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
        pixel_paths = []
        with tempfile.TemporaryDirectory() as directory:
            remote = FakePC(log=lambda: HOST_LOG + 'Keyframe request received\n' * (3 if after_measurement else 2))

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
                    remote.client = True
                    (row / 'app.log').write_text(VDD_APP_LOG)
                    (row / 'result.json').write_text(json.dumps(dict(status='PASS', measured_seconds=20)))
                def poll(self):
                    self.polls += 1
                    if self.polls == 1:
                        return None
                    remote.client = False
                    return 0

            with patch.dict(os.environ, {'EM_EVIDENCE_DIR': directory}), \
                    patch('sys.argv', ['e2e_real.py', '--rows', 'R-vdd']), \
                    patch.object(e2e_real.ios_simulator, 'fresh_device', return_value='EMPTY-SIM'), \
                    patch.object(e2e_real.ios_simulator, 'delete_device') as delete_device, \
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


class RealRunnerVddTests(unittest.TestCase):
    """R-vdd passes only on real evidence, and never streams or saves the PC's own screens."""

    def run_vdd(self, pc, settings=None, during_cleanup=None):
        self.clients = 0
        self.pixels = []
        self.seen = {}
        with tempfile.TemporaryDirectory() as directory:
            container = Path(directory) / 'container'
            (container / 'tmp').mkdir(parents=True)
            milestones = container / 'tmp/eternal-e2e.log'
            result_path = Path(directory) / 'real/R-vdd/result.json'

            def run(command, *, env=None, **kwargs):
                if command[0] == 'xcrun':
                    if command[2] == 'launch':
                        self.assertEqual(env['SIMCTL_CHILD_EM_USB_PORT'], '0')
                        self.assertEqual(command[command.index('-allowUSB') + 1], 'NO')
                        pc.client = True
                        milestones.write_text(VDD_RECONNECT)
                    if command[2] == 'terminate':
                        pc.client = False
                    return str(container)
                if Path(command[0]).name == 'pixels.sh':
                    self.pixels.append(Path(command[1]).name)
                if Path(command[0]).name == 'screenshot.sh':
                    self.assertTrue(pc.host and pc.client)
                    self.assertIn('--assert-pattern', command)
                    self.assertIn('--assert-vdd-pattern', command)
                    self.assertEqual(command[-2:], ['--video', '2420x1668'])
                    self.assertEqual(command[1], 'EMPTY-SIM')
                    self.pixels.append(Path(command[2]).name)
                return ''

            test = self

            class Stream:
                returncode = 0
                def __init__(self, command, *, env, **kwargs):
                    test.clients += 1
                    self.polls = 0
                    pc.client = True
                    row = Path(env['EM_OUTPUT_DIR'])
                    (row / 'app.log').write_text(VDD_APP_LOG)
                    (row / 'result.json').write_text(json.dumps(dict(status='PASS', errors=[], measured_seconds=20)))
                    test.seen['stream'] = json.loads(result_path.read_text())
                def poll(self):
                    self.polls += 1
                    if self.polls == 1:
                        return None
                    pc.client = False
                    return 0

            def remote(*args, **kwargs):
                # What the result file says while the PC is being cleaned up.
                if args == ('pattern', 'stop'):
                    self.seen['cleanup'] = json.loads(result_path.read_text())
                if args == ('stop-host', '--live'):
                    self.seen['host exit'] = json.loads(result_path.read_text())
                if during_cleanup and args == during_cleanup:
                    raise RuntimeError('runner interrupted')
                return pc(*args, **kwargs)

            environment = {k: v for k, v in os.environ.items() if not k.startswith('EM_')}
            with patch.dict(os.environ, dict(environment, EM_EVIDENCE_DIR=directory, EM_SIM_UDID='SIM-TEST',
                                             **(settings or {})), clear=True), \
                    patch('sys.argv', ['e2e_real.py', '--rows', 'R-vdd']), \
                    patch.object(e2e_real.ios_simulator, 'fresh_device', return_value='EMPTY-SIM'), \
                    patch.object(e2e_real.ios_simulator, 'delete_device') as delete_device, \
                    patch.object(e2e_real, 'remote', side_effect=remote), \
                    patch.object(e2e_real, 'run', side_effect=run), \
                    patch.object(e2e_real, 'time', Clock()), \
                    patch.object(e2e_real.subprocess, 'run', return_value=subprocess.CompletedProcess([], 1)), \
                    patch.object(e2e_real.subprocess, 'Popen', Stream), \
                    contextlib.redirect_stdout(io.StringIO()):
                try:
                    code = e2e_real.main()
                except RuntimeError:
                    code = None
            result = json.loads(result_path.read_text())
        return code, result

    def assert_fails(self, pc, message, **kwargs):
        code, result = self.run_vdd(pc, **kwargs)
        self.assertEqual((code, result['status']), (1, 'FAIL'), result)
        self.assertTrue(any(message in error for error in result['errors']), result['errors'])
        # Whatever failed, the PC is left as it was.
        self.assertFalse(pc.host)
        self.assertIn(('pattern', 'stop'), pc.calls)
        return result

    def test_passes_only_after_live_shutdown_and_restored_baseline(self):
        pc = FakePC()
        code, result = self.run_vdd(pc)
        self.assertEqual((code, result['status'], result['errors']), (0, 'PASS', []))
        self.assertNotIn('pending_status', result)
        launched = next(call for call in pc.calls if call[0] == 'run-host')
        self.assertIn('ETERNAL_USB_DIRECT=127.0.0.1:0', launched)
        self.assertIn('ETERNAL_E2E_VIRTUAL_ONLY=1', launched)
        # The live shutdown followed a check that the host still ran.
        live = pc.calls.index(('stop-host', '--live'))
        self.assertEqual(pc.calls[live - 1], ('rss',))
        self.assertEqual(pc.calls[live + 1], ('host-info',))
        # Only the verified pattern window was saved, never the desktop.
        self.assertEqual([c for c in pc.calls if c[0] == 'shot'], [('shot', 'R-vdd-connected')])
        self.assertEqual(self.pixels, ['vdd-host-exit.png', 'R-vdd-connected.png'])
        self.assertEqual(self.seen['stream']['status'], 'FAIL')
        for step in ('host exit', 'cleanup'):
            self.assertEqual(self.seen[step]['status'], 'FAIL')
            self.assertEqual(self.seen[step]['pending_status'], 'PASS')
            self.assertIn(e2e_real.PENDING, self.seen[step]['errors'])

    def test_fallback_disable_needs_the_original_physical_primary(self):
        class Stuck(FakePC):
            def __call__(self, *args, **kwargs):
                if args == ('vdd-state',) and self.host_exits:
                    return json.dumps(dict(disabled=False, settings_xml=VDD_XML))
                return super().__call__(*args, **kwargs)

        for screens in ([dict(VIRTUAL, primary=True)],
                        [dict(PHYSICAL, monitors=['another panel']), VIRTUAL],
                        [dict(PHYSICAL, primary=False), dict(VIRTUAL, primary=True)]):
            pc = Stuck(restored=screens)
            self.assert_fails(pc, 'original physical primary is unavailable')
            self.assertNotIn(('vdd-disable',), pc.calls)
        pc = Stuck(restored=[PHYSICAL, VIRTUAL])
        self.assert_fails(pc, 'cleanup task was required')
        self.assertEqual(pc.calls.count(('vdd-disable',)), 1)

    def test_installed_host_is_refused_before_touching_the_pc(self):
        pc = FakePC()
        code, result = self.run_vdd(pc, settings={'EM_INSTALLED_HOST': '1'})
        self.assertEqual((code, result['status']), (1, 'FAIL'))
        self.assertIn('usb-direct test build', result['errors'][-1])
        self.assertEqual(pc.calls, [])

    def test_host_that_does_not_confirm_a_test_build_never_gets_a_client(self):
        self.assert_fails(FakePC(log='UDP transport ready\n'), 'usb-direct virtual-only test build')
        self.assertEqual(self.clients, 0)

    def test_vdd_enabled_before_a_client_fails(self):
        class VddOnAtStart(FakePC):
            def __call__(self, *args, **kwargs):
                if args == ('vdd-state',) and self.host and not self.client:
                    return json.dumps(dict(disabled=False, settings_xml=VDD_XML))
                return super().__call__(*args, **kwargs)
        self.assert_fails(VddOnAtStart(), 'without a client')
        self.assertEqual(self.clients, 0)

    def test_virtual_display_as_primary_fails(self):
        self.assert_fails(FakePC(connected=[dict(PHYSICAL, primary=False), dict(VIRTUAL, primary=True)]),
                          'became primary')

    def test_renumbered_physical_monitor_is_never_the_virtual_display(self):
        # Windows gave the physical panel the virtual display's old name.
        swapped = [dict(PHYSICAL, device=VIRTUAL['device']), dict(VIRTUAL, device=PHYSICAL['device'])]
        self.assert_fails(FakePC(connected=swapped), 'not the virtual display')

    def test_rejects_live_rate_change_even_when_the_xml_matches(self):
        self.assert_fails(FakePC(connected=[PHYSICAL, dict(VIRTUAL, refresh_hz=30)]),
                          'Live virtual display refresh')
        self.assert_fails(FakePC(connected=[dict(PHYSICAL, refresh_hz=60), VIRTUAL]), 'mode changed')
        self.assert_fails(FakePC(restored=[dict(PHYSICAL, refresh_hz=60)]), 'layout differs')

    def test_cloned_virtual_display_fails(self):
        cloned = dict(VIRTUAL, monitors=VIRTUAL['monitors'] + PHYSICAL['monitors'], virtual=False)
        self.assert_fails(FakePC(connected=[PHYSICAL, cloned]), 'not cloned')

    def test_capture_of_a_display_the_gate_did_not_verify_fails(self):
        log = HOST_LOG.replace('E2E virtual-only capture: opening', 'Capture: selected')
        self.assert_fails(FakePC(log=log), 'did not verify')

    def test_wrong_host_or_viewer_and_stale_or_interrupted_sessions_fail(self):
        for marker, replacement, error in (
            ('WAITING pid=1', 'WAITING pid=2', 'waiting without a client'),
            ('session=1-1 viewer=31', 'session=2-1 viewer=31', 'does not belong'),
            ('session=1-2 viewer=32', 'session=1-2 viewer=31', 'does not belong'),
            ('session=1-2 viewer=32', 'session=1-1 viewer=32', 'fresh capture'),
            ('SHUTDOWN session=1-2', 'CLOSED session=1-2', 'not active'),
            ('end=shutdown', 'end=liveness', 'did not end'),
            ('E2E_VIRTUAL_HOST_QUIT viewer=32', 'mode changed', 'host quit'),
            ('session_id=32 ', 'session_id=31 ', 'did not end'),
        ):
            with self.subTest(marker=marker, replacement=replacement):
                class Stale(FakePC):
                    def __call__(self, *args, **kwargs):
                        result = super().__call__(*args, **kwargs)
                        return result.replace(marker, replacement) if args == ('log',) else result
                self.assert_fails(Stale(), error)

    def test_early_capture_cannot_be_hidden_by_subsequent_idle(self):
        class TooEarly(FakePC):
            def __call__(self, *args, **kwargs):
                result = super().__call__(*args, **kwargs)
                return 'Desktop duplication active\n' + result if args == ('log',) else result
        self.assert_fails(TooEarly(), 'captured before')
        self.assertEqual(self.clients, 0)

    def test_host_that_already_exited_is_not_a_real_shutdown(self):
        self.assert_fails(FakePC(fail=[('stop-host', '--live')]), 'stop-host')

    def test_unrestored_display_layout_fails(self):
        moved = [dict(PHYSICAL, x=-1920)]
        self.assert_fails(FakePC(restored=moved), 'baseline')

    def test_unconfirmed_pattern_exit_fails(self):
        self.assert_fails(FakePC(fail=[('pattern', 'stop')]), 'Pattern window cleanup failed')

    def test_interrupted_cleanup_never_leaves_the_stream_pass(self):
        code, result = self.run_vdd(FakePC(), during_cleanup=('vdd-state',))
        self.assertIsNone(code)
        self.assertEqual(result['status'], 'FAIL')

    def test_held_result_passes_only_when_verified(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / 'R-vdd' / 'result.json'
            path.parent.mkdir()
            for stream, verified, status in (('PASS', True, 'PASS'), ('PASS', False, 'FAIL'),
                                             ('FAIL', True, 'FAIL')):
                with self.subTest(stream=stream, verified=verified):
                    path.write_text(json.dumps(dict(status=stream, errors=[], fps=58)))
                    held = e2e_real.hold(path)
                    self.assertEqual(held['status'], stream)
                    self.assertEqual(json.loads(path.read_text())['status'], 'FAIL')
                    final = e2e_real.finish(path, verified)
                    self.assertEqual((final['status'], final['fps']), (status, 58))
                    self.assertEqual(final['errors'] == [], status == 'PASS')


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
                (row / 'app.log').write_text(VDD_APP_LOG)
                (row / 'result.json').write_text(json.dumps(dict(status='PASS', errors=[])))

            def run(command, *, env=None, **kwargs):
                if command[0] == 'xcrun':
                    used.append((command[2], command[3]))
                    if command[2] == 'launch':
                        self.assertEqual(env['SIMCTL_CHILD_EM_USB_PORT'], '0')
                        self.assertEqual(command[command.index('-allowUSB') + 1], 'NO')
                        pc.client = True
                        milestones.write_text(VDD_RECONNECT)
                elif Path(command[0]).name == 'screenshot.sh':
                    self.assertEqual(Path(command[2]).name, 'vdd-host-exit.png')
                    used.append(('screenshot', command[1]))
                elif Path(command[-1]).name in ('e2e_pairing.sh', 'e2e_lifecycle.sh', 'e2e_input.py'):
                    complete(env)
                return str(container)

            pc = FakePC(log=HOST_LOG + 'pairing_code=123456')

            def remote(*args, **kwargs):
                remotes.append(args)
                if args == ('probe-info',): return json.dumps(dict(x=0, y=0, width=1920, height=1080, pid=1))
                return pc(*args)

            class Process:
                returncode = 0
                def __init__(self, command, *, env, **kwargs):
                    self.controller = 'remote_lifecycle.py' in str(command)
                    self.polls = 0
                    if not self.controller:
                        pc.client = env['EM_SCENARIO'] == 'R-vdd'
                        complete(env)
                def poll(self):
                    self.polls += 1
                    if self.controller or self.polls == 1:
                        return None
                    pc.client = False
                    return 0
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
                    patch.object(e2e_real.ios_simulator, 'fresh_device', return_value='EMPTY-SIM'), \
                    patch.object(e2e_real.ios_simulator, 'delete_device') as delete_device, \
                    patch.object(e2e_real, 'remote', side_effect=remote), \
                    patch.object(e2e_real, 'run', side_effect=run), \
                    patch.object(e2e_real, 'check_stream'), \
                    patch.object(e2e_real, 'check_vdd_mode', return_value=(2420, 1668, 60)), \
                    patch.object(e2e_real.time, 'sleep'), \
                    patch.object(e2e_real.subprocess, 'run', side_effect=process), \
                    patch.object(e2e_real.subprocess, 'Popen', Process), \
                    contextlib.redirect_stdout(output):
                code = e2e_real.main()
            if code == 0 and 'R-vdd' in rows:
                delete_device.assert_called_once()
                self.assertEqual(delete_device.call_args.args[0], 'EMPTY-SIM')
            results = {row: json.loads((Path(directory) / 'real' / row / 'result.json').read_text()) for row in rows}
        self.output = output.getvalue()
        return code, results, used, remotes, lists

    def test_vdd_alone_uses_a_new_simulator_and_reconnects_on_that_device(self):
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
                self.assertEqual([udid for _, udid in used], [expected] * 5 + ['EMPTY-SIM'] * 5 + [expected] * 2)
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
