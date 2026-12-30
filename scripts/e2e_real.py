#!/usr/bin/env python3
"""Run Windows capture/encoder/audio/pairing rows through the console runner."""
import argparse
import json
import os
from pathlib import Path
import re
import secrets
import subprocess
import shutil
import tempfile
import time

import ios_simulator
from win.remote import stream_target
from real_checks import (TEST_BUILD_MARKERS, check_capture_shutdown, check_capture_viewer, check_capture_waiting,
                         check_display_baseline, check_display_connected,
                         check_display_restored, check_stream, check_vdd_mode, check_virtual_capture, clean)

ROOT = Path(__file__).resolve().parent.parent
REMOTE = ROOT / 'scripts/win/remote.sh'
SCENARIOS = ('R-baseline', 'R-nvenc-h264', 'R-nvenc-hevc', 'R-amf-h264', 'R-amf-hevc',
             'R-nvenc-h264-loss3', 'R-nvenc-burst', 'R-audio', 'R-pairing', 'R-vdd', 'R-reconnect', 'R-gui', 'R-input')
PERFORMANCE_SCENARIOS = ('R-amf-h264-loss3', 'R-amf-burst', 'R-yuv-nvenc', 'R-yuv-amf', 'R-bgra-nvenc', 'R-bgra-amf', 'R-fps120', 'R-autostart')
# Input runs last: its SendInput events reset Windows' two-minute idle gate.
PENDING = 'Runner checks and cleanup did not finish'
VDD_FRAME = 'E2E_FIRST_FRAME w=2420 h=1668'


def run(command, *, env=None, output=None, timeout=600):
    if output is None:
        return subprocess.run(command, env=env, check=True, timeout=timeout,
                              text=True, stdout=subprocess.PIPE).stdout
    with output.open('w') as log:
        subprocess.run(command, env=env, check=True, timeout=timeout,
                       text=True, stdout=log, stderr=subprocess.STDOUT)


def remote(*args, **kwargs):
    return run([str(REMOTE), *args], **kwargs)


def save(path, result):
    # Preserve the last complete verdict if interrupted during publication.
    with tempfile.NamedTemporaryFile('w', dir=path.parent, delete=False) as f:
        json.dump(result, f, indent=2)
        f.write('\n')
    os.replace(f.name, path)


def hold(path, result=None):
    """Save a row's result (by default its runner's own file) with a PASS
    kept provisional: until every check and cleanup after the runner has
    finished, the file reads FAIL, also if this process is killed."""
    if result is None:
        result = json.loads(path.read_text())
    save(path, dict(result, status='FAIL', pending_status=result.get('status'),
                    errors=[*result.get('errors', []), PENDING]))
    return result


def finish(path, verified):
    """The row's final result: PASS only when its runner passed and every
    check and cleanup after it did too."""
    try:
        result = json.loads(path.read_text())
    except (FileNotFoundError, json.JSONDecodeError):
        result = {'scenario': path.parent.name}
    pending = result.pop('pending_status', None)
    errors = [error for error in result.get('errors', []) if error != PENDING]
    passed = verified and pending == 'PASS'
    result.update(status='PASS' if passed else 'FAIL', errors=errors if passed or errors else [PENDING])
    return result


def fail(path, reason):
    # The streaming runner clears its previous result on startup. An
    # inspection can fail before the runner writes the new one.
    try:
        result = json.loads(path.read_text())
    except (FileNotFoundError, json.JSONDecodeError):
        result = {'scenario': path.parent.name}
    result['status'] = 'FAIL'
    result.setdefault('errors', []).append(reason)
    save(path, result)


def verify_test_build(row):
    """The host must say it obeys ETERNAL_USB_DIRECT and ETERNAL_E2E_VIRTUAL_ONLY
    before a client connects: a shipped build would mirror the PC's screens
    and answer a cabled iPad."""
    deadline = time.monotonic() + 15
    while True:
        log = clean(remote('log'))
        if all(marker in log for marker in TEST_BUILD_MARKERS):
            break
        if time.monotonic() >= deadline:
            raise ValueError('The host did not confirm a usb-direct virtual-only test build; no client was started')
        time.sleep(.5)
    (row / 'host-test-build.log').write_text(log)


def verify_idle_host(row, baseline, name):
    """The tracked host is still running, with no client and no VDD."""
    host = json.loads(remote('rss'))
    save(row / f'host-{name}.json', host)
    state = json.loads(remote('vdd-state'))
    save(row / f'vdd-{name}.json', state)
    if not state['disabled']:
        raise ValueError(f'VDD was enabled without a client ({name})')
    display = json.loads(remote('display-state'))
    save(row / f'display-{name}.json', display)
    check_display_restored(display, baseline)
    deadline = time.monotonic() + 10
    while True:
        log = remote('log')
        try:
            check_capture_waiting(log, host['pid'], first=name == 'idle')
            break
        except ValueError:
            if time.monotonic() >= deadline:
                raise
            time.sleep(.25)
    (row / f'host-{name}.log').write_text(log)
    return host['pid']


def verify_vdd_output(row, state, milestones, baseline, name, pid, previous=None):
    """Connected: the VDD mode, a physical primary in its own mode, and a
    capture that opened only the virtual display."""
    expected = check_vdd_mode(state, milestones)
    display = json.loads(remote('display-state'))
    save(row / f'display-{name}.json', display)
    device = check_display_connected(display, baseline, expected)
    log = remote('log')
    (row / f'host-{name}.log').write_text(log)
    check_virtual_capture(log, device)
    return check_capture_viewer(log, milestones, pid, previous)


def verify_vdd_host_exit(row, env, baseline, pid, previous):
    """Reconnect, then exit the host while its virtual display is still in use."""
    udid = env['EM_SIM_UDID']
    container = run(['xcrun','simctl','get_app_container',udid,'com.eternal.monitor','data'], env=env).strip()
    milestone = Path(container) / 'tmp/eternal-e2e.log'
    milestone.unlink(missing_ok=True)
    launch_env = dict(env, SIMCTL_CHILD_EM_AUTOCONNECT=env['EM_REMOTE_HOST'] + ':' + env['EM_PORT'], SIMCTL_CHILD_EM_E2E_LOG='1',
                      SIMCTL_CHILD_EM_USB_PORT='0')
    run(['xcrun','simctl','launch',udid,'com.eternal.monitor','-didSeeOnboarding','YES',
         '-allowUSB','NO','-playPCaudio','NO','-privateConnection','NO','-returnToLastPC','NO'], env=launch_env)
    try:
        deadline = time.monotonic() + 45
        while not milestone.exists() or VDD_FRAME not in milestone.read_text():
            if time.monotonic() > deadline:
                raise ValueError('VDD did not reconnect before the active-host-exit check')
            time.sleep(.2)
        state = json.loads(remote('vdd-state'))
        save(row / 'vdd-before-host-exit.json', state)
        if state['disabled']:
            raise ValueError('VDD was disabled before the active-host-exit check')
        active = verify_vdd_output(row, state, milestone.read_text(), baseline, 'before-host-exit', pid, previous)
        # A clean shutdown takes the simulator back to the connect page.
        # Validate the live pattern before stopping and retaining the image.
        run([str(ROOT / 'scripts/screenshot.sh'), udid, str(row / 'vdd-host-exit.png'),
             '--assert-pattern', '--assert-vdd-pattern', '--video', '2420x1668'],
            env=env, output=row / 'vdd-host-exit-pixels.json')
        # The tracked host is alive; --live fails unless this stop ends it.
        if check_capture_viewer(remote('log'), milestone.read_text(), pid, previous) != active:
            raise ValueError('The capture changed before shutdown')
        host = json.loads(remote('rss'))
        if host['pid'] != pid:
            raise ValueError('The host changed before shutdown')
        save(row / 'host-before-exit.json', host)
        remote('stop-host', '--live', output=row / 'active-host-stop.log')
        if json.loads(remote('host-info')) is not None:
            raise ValueError('The host was still tracked after its shutdown')
        log = remote('log')
        (row / 'host-after-exit.log').write_text(log)
        check_capture_shutdown(log, active)
        deadline = time.monotonic() + 20
        while True:
            state = json.loads(remote('vdd-state'))
            if state['disabled']:
                save(row / 'vdd-active-host-exit.json', state)
                break
            if time.monotonic() > deadline:
                raise ValueError('VDD remained enabled after active host exit')
            time.sleep(.5)
        display = json.loads(remote('display-state'))
        save(row / 'display-active-host-exit.json', display)
        check_display_restored(display, baseline)
    finally:
        if milestone.exists():
            shutil.copy2(milestone, row / 'vdd-host-exit-app.log')
        run(['xcrun','simctl','terminate',udid,'com.eternal.monitor'], env=env)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--list', action='store_true')
    parser.add_argument('--rows', nargs='+', choices=SCENARIOS + PERFORMANCE_SCENARIOS, default=list(SCENARIOS))
    args = parser.parse_args()
    if args.list:
        print('\n'.join(args.rows))
        return 0
    try:
        address, default_gpu = stream_target()
    except ValueError as error:
        parser.error(str(error))
    size = os.environ.get('EM_SIZE', '1920x1080')
    if not re.fullmatch(r'[1-9][0-9]*x[1-9][0-9]*', size):
        parser.error('EM_SIZE must be the primary display width and height, for example 3440x1440')
    width, height = map(int, size.split('x'))
    evidence = Path(os.environ.get('EM_EVIDENCE_DIR', '/Users/aldo/Desktop/EternalMonitor-Handoff/evidence')).resolve()
    out = evidence / 'real'
    out.mkdir(parents=True, exist_ok=True)
    # Desktop and input evidence must never land in any checked-out repository.
    if subprocess.run(['git', '-C', str(out), 'rev-parse', '--is-inside-work-tree'],
                      capture_output=True).returncode == 0:
        parser.error('EM_EVIDENCE_DIR must be outside a git checkout')
    failed = False
    skip_build = '1' if os.environ.get('EM_PREBUILT') == '1' else '0'
    udid = None
    archive = evidence / 'real-archive' / str(time.time_ns())
    for scenario in args.rows:
        row = out / scenario
        if row.exists() and any(row.iterdir()):
            archive.mkdir(parents=True, exist_ok=True)
            shutil.move(str(row), str(archive / scenario))
        row.mkdir(parents=True, exist_ok=True)
        save(row / 'result.json', dict(scenario=scenario, status='NOT RUN', errors=['Prerequisite not reached']))
    for scenario in args.rows:
        row = out / scenario
        row.mkdir(parents=True, exist_ok=True)
        result_path = row / 'result.json'
        save(result_path, dict(scenario=scenario, status='FAIL', errors=['Run did not finish']))
        started = time.monotonic()
        pattern_started = host_started = probe_started = False
        fresh_device = None
        tone = None
        tone_log = None
        controller = None
        controller_log = None
        gui_checked = False
        vdd_owned = vdd_checked = False
        display_baseline = None
        # PASS needs every check (checked) and cleanup (not row_failed).
        checked = row_failed = False
        measurement_host_log = None
        env = dict(os.environ, EM_SCENARIO=scenario, EM_OUTPUT_DIR=str(row),
                   EM_EVIDENCE_DIR=str(evidence), EM_UI_EVIDENCE_DIR=str(row / 'ui'),
                   DEVELOPER_DIR=os.environ.get('DEVELOPER_DIR') or '/Applications/Xcode.app/Contents/Developer',
                   EM_SCREENSHOT=str(row / 'simulator.png'), EM_REMOTE_HOST=address,
                   EM_PORT='19876', EM_SIZE=size, EM_DURATION='20', EM_TIMEOUT='180',
                   EM_SKIP_BUILD=skip_build, EM_TRANSPORT='udp', EM_PRIVATE='0', EM_REQUIRE_PAIRING='0', EM_AUDIO='0', EM_BITRATE_MBPS='15',
                   EM_REQUIRE_REPAIRS='0')
        hevc = scenario.endswith('hevc')
        family = next((gpu for gpu in ('amf', 'nvenc') if gpu in scenario.split('-')), default_gpu)
        encoder = ('hevc_' if hevc else 'h264_') + family
        host_fps = 120 if scenario == 'R-fps120' else 60
        host_args = ['ETERNAL_HEADLESS=1', 'ETERNAL_ENCODER=h264_' + family,
                     f'ETERNAL_HEVC={int(hevc)}', f'ETERNAL_FPS={host_fps}', 'ETERNAL_MAX_DGRAM=1200',
                     'ETERNAL_E2E_LOG=1', 'ETERNAL_USB_DIRECT=127.0.0.1:0']
        # These rows target the simulator over UDP. A physically attached
        # iPad must not claim their session through the USB supervisor.
        env['EM_CODEC'] = 'hevc' if hevc else 'h264'
        if scenario.startswith(('R-yuv-', 'R-bgra-')):
            direct = scenario.startswith('R-bgra-')
            host_args += ['ETERNAL_INPUT=' + ('bgra' if direct else 'yuv420')]
            if direct:
                env.update(EM_DURATION='600', EM_TIMEOUT='720')
        if scenario == 'R-fps120':
            env.update(EM_TARGET_FPS='120', EM_DURATION='60', EM_MIN_FPS='0')
        if scenario.endswith('-h264-loss3'):
            env['EM_REQUIRE_REPAIRS'] = '1'
            host_args += ['ETERNAL_DROP=0.03', 'ETERNAL_REORDER=0.01']
        if scenario.endswith('-burst'):
            env['EM_BITRATE_MBPS'] = '40'
            host_args += ['ETERNAL_ABR=0', 'ETERNAL_FORCE_IDR_PERIOD=60']
        if family == 'amf':
            host_args += ['ETERNAL_AMF_DIAG=1']
        if scenario == 'R-audio':
            env.update(EM_AUDIO='1', EM_DURATION='40')
        if scenario in ('R-audio', 'R-pairing', 'R-gui', 'R-autostart'):
            host_args[0] = 'ETERNAL_HEADLESS=0'
        if scenario == 'R-gui':
            env['EM_DURATION'] = '60'
        if scenario == 'R-vdd':
            # The host never captures a physical screen in this row, and the
            # stream runner leaves the host for the active-exit check.
            # The stream process never owns the row's public verdict.
            env.update(EM_CAPTURE_DISPLAY='virtual', EM_SIZE='2420x1668', EM_STOP_REMOTE_HOST='0',
                       EM_OUTPUT_DIR=str(row / 'stream'))
            (row / 'stream').mkdir()
            host_args += ['ETERNAL_E2E_VIRTUAL_ONLY=1']
        if scenario == 'R-pairing':
            env['EM_REQUIRE_PAIRING'] = '1'
            host_args[0] = 'ETERNAL_HEADLESS=0'
        print('==> ' + scenario, flush=True)
        try:
            # Use the selected model and OS throughout. For R-vdd the selected
            # simulator supplies only the type, never the app data or keychain.
            udid = udid or ios_simulator.select(env)
            env['EM_SIM_UDID'] = udid
            if scenario == 'R-vdd' and env.get('EM_INSTALLED_HOST') == '1':
                raise ValueError('R-vdd needs the usb-direct test build: an installed host ignores '
                                 'ETERNAL_USB_DIRECT and would mirror the PC to a cabled iPad')
            if json.loads(remote('host-info')) is not None:
                raise ValueError('Another host run is already tracked; finish it before starting this matrix')
            if scenario == 'R-vdd':
                fresh_device = ios_simulator.fresh_device(udid, env)
                env.update(EM_SIM_UDID=fresh_device, SIMCTL_CHILD_EM_USB_PORT='0')
                save(row / 'temporary-simulator.json', {'udid': fresh_device})
                state = json.loads(remote('vdd-state'))
                save(row / 'vdd-before.json', state)
                if not state['disabled']:
                    raise ValueError('VDD is already enabled; refusing to change another session’s display')
                display_baseline = json.loads(remote('display-state'))
                save(row / 'display-before.json', display_baseline)
                check_display_baseline(display_baseline)
            # Set flags before startup so partial launches also get cleaned up.
            if scenario == 'R-input':
                probe_started = True
                remote('probe', 'start', 'fullscreen', output=row / 'probe-start.log')
                probe = json.loads(remote('probe-info'))
                save(row / 'probe-ready.json', probe)
                if (probe['x'], probe['y'], probe['width'], probe['height']) != (0, 0, width, height):
                    raise ValueError(f'The foreground input probe must cover the {size} primary screen')
                host_args += ['ETERNAL_INPUT_WINDOW_PID=' + str(probe['pid']), 'ETERNAL_INPUT_RECORDER_LOG=1']
                env.update(EM_INPUT_WIDTH=str(width), EM_INPUT_HEIGHT=str(height))
            else:
                env['EM_PATTERN_OWNER'] = secrets.token_hex(16)
                pattern_started = True
                remote('pattern', 'start', *(['virtual'] if scenario == 'R-vdd' else []),
                       env=env, output=row / 'pattern-start.log')
            host_started = True
            vdd_owned = scenario == 'R-vdd'
            remote('run-host', *host_args, env=env, output=row / 'host-start.log')
            if scenario == 'R-vdd':
                verify_test_build(row)
                pid = verify_idle_host(row, display_baseline, 'idle')
            if scenario == 'R-input':
                remote('probe-arm', output=row / 'probe-arm.log')
            if scenario in ('R-reconnect', 'R-input'):
                lifecycle = row / 'lifecycle'
                lifecycle.mkdir(exist_ok=True)
                for name in ('stop.request', 'start.request', 'started.json', 'stopped.json', 'restarted.json', 'error.txt'):
                    (lifecycle / name).unlink(missing_ok=True)
                env.update(EM_LIFECYCLE_DIR=str(lifecycle), EM_INPUT_HOST=address + ':19876',
                           EM_INPUT_HOST_LOG=str(row / 'live-host.log'))
                controller_log = (row / 'controller.log').open('w')
                controller = subprocess.Popen(['python3', str(ROOT / 'scripts/remote_lifecycle.py'),
                                               str(lifecycle), env['EM_INPUT_HOST_LOG'], *host_args],
                                              env=env, stdout=controller_log, stderr=subprocess.STDOUT)
                runner = ['python3', str(ROOT / 'scripts/e2e_input.py')] if scenario == 'R-input' else [str(ROOT / 'scripts/e2e_lifecycle.sh')]
                run(runner, env=env, output=row / 'run.log')
                result = hold(result_path)
                if controller.poll() is not None or (lifecycle / 'error.txt').exists():
                    raise ValueError('The real host restart controller failed')
            elif scenario == 'R-pairing':
                deadline = time.monotonic() + 30
                while True:
                    log = remote('log')
                    (row / 'host.log').write_text(log)
                    match = re.search(r'pairing_code=(\d{6})', clean(log))
                    if match:
                        break
                    if time.monotonic() >= deadline:
                        raise ValueError('No startup pairing code in the real host log')
                    time.sleep(.2)
                env.update(EM_PAIRING_CODE=match[1], EM_PAIRING_HOST=address + ':19876')
                remote('gui', 'Home', scenario + '-pairing', output=row / 'pairing-card.json')
                run([str(ROOT / 'scripts/pixels.sh'), str(evidence / 'windows' / (scenario + '-pairing.png')),
                     '--assert-ui'], output=row / 'pairing-pixels.json')
                run([str(ROOT / 'scripts/e2e_pairing.sh')], env=env, output=row / 'run.log')
                result = hold(result_path)
            else:
                # Build/install first, then start the thirty-second PC tone when
                # the app actually begins video; boot/build time is not tone time.
                with (row / 'run.log').open('w') as log:
                    client = subprocess.Popen([str(ROOT / 'scripts/e2e_ios.sh')], env=env,
                                              stdout=log, stderr=subprocess.STDOUT)
                    deadline = time.monotonic() + int(env['EM_TIMEOUT']) + 120
                    try:
                        while client.poll() is None:
                            app_log = Path(env['EM_OUTPUT_DIR']) / 'app.log'
                            milestones = app_log.read_text() if app_log.exists() else ''
                            if scenario == 'R-vdd' and not vdd_checked and VDD_FRAME in milestones:
                                state = json.loads(remote('vdd-state'))
                                save(row / 'vdd-connected.json', state)
                                previous = verify_vdd_output(row, state, milestones, display_baseline, 'connected', pid)
                                # Only the verified pattern window, never the desktop.
                                remote('shot', scenario + '-connected', env=env, output=row / 'vdd-connected-shot.log')
                                vdd_checked = True
                            if scenario == 'R-audio' and tone is None and 'E2E_FIRST_FRAME' in milestones:
                                tone_log = (row / 'tone.log').open('w')
                                tone = subprocess.Popen([str(REMOTE), 'tone', '30'], stdout=tone_log, stderr=subprocess.STDOUT)
                            if scenario == 'R-autostart' and not gui_checked and milestones.count('E2E_STATS') >= 4:
                                remote('autostart', scenario, output=row / 'autostart-controls.json')
                                run([str(ROOT / 'scripts/pixels.sh'), str(evidence / 'windows' / (scenario + '.png')),
                                     '--assert-ui'], output=row / 'autostart-pixels.json')
                                gui_checked = True
                            if scenario in ('R-audio', 'R-gui') and not gui_checked and milestones.count('E2E_STATS') >= 4:
                                for view in (('Home', 'Device', 'Settings', 'Performance') if scenario == 'R-gui' else ('Home',)):
                                    name = scenario + '-' + view.lower()
                                    remote('gui', view, name, '--connected', output=row / (view.lower() + '-controls.json'))
                                    run([str(ROOT / 'scripts/pixels.sh'), str(evidence / 'windows' / (name + '.png')),
                                         '--assert-ui'], output=row / (view.lower() + '-pixels.json'))
                                gui_checked = True
                            if time.monotonic() >= deadline:
                                raise TimeoutError('Simulator row exceeded its startup and measurement deadline')
                            time.sleep(.2)
                        if client.returncode:
                            raise subprocess.CalledProcessError(client.returncode, client.args)
                        child_result = Path(env['EM_OUTPUT_DIR']) / 'result.json'
                        result = hold(result_path, json.loads(child_result.read_text()))
                        # Only this runner builds the Release streaming app.
                        # Pairing/input/lifecycle UI tests build Debug products.
                        skip_build = '1'
                    finally:
                        if client.poll() is None:
                            client.terminate()
                            client.wait(timeout=20)
                if scenario == 'R-audio':
                    if tone is None:
                        raise ValueError('The Windows tone was not started')
                    if tone.wait(timeout=60):
                        raise ValueError('The Windows tone failed; see tone.log')
                if scenario in ('R-audio', 'R-gui', 'R-autostart') and not gui_checked:
                    raise ValueError('Connected host GUI evidence was not collected')
                if scenario == 'R-vdd':
                    if not vdd_checked:
                        raise ValueError('VDD connection/mode evidence was not collected')
                    # The next phase starts a separate client to test host exit.
                    # Its traffic is outside the completed FPS measurement.
                    measurement_host_log = remote('log')
                    (row / 'host-measurement.log').write_text(measurement_host_log)
                    deadline = time.monotonic() + 20
                    while True:
                        state = json.loads(remote('vdd-state'))
                        if state['disabled']:
                            save(row / 'vdd-disconnected.json', state)
                            break
                        if time.monotonic() >= deadline:
                            raise ValueError('VDD remained enabled after the app disconnected')
                        time.sleep(.5)
                    if verify_idle_host(row, display_baseline, 'disconnected') != pid:
                        raise ValueError('The host changed during the disconnect test')
                    verify_vdd_host_exit(row, env, display_baseline, pid, previous)
            host_log = remote('log')
            (row / ('host-final.log' if scenario == 'R-reconnect' else 'host.log')).write_text(host_log)
            (row / 'host.stderr.log').write_text(remote('stderr'))
            if scenario not in ('R-pairing', 'R-reconnect', 'R-input'):
                check_stream(result, measurement_host_log if measurement_host_log is not None else host_log, encoder,
                             repairs=scenario.endswith('loss3'),
                             bitrate=40000000 if scenario.endswith('burst') else None,
                             audio=scenario == 'R-audio')
            hold(result_path, result)
            if scenario == 'R-fps120':
                from real_checks import check_high_refresh
                check_high_refresh(result, host_log)
                hold(result_path, result)
            if scenario.startswith(('R-yuv-', 'R-bgra-')):
                colors = json.loads(run([str(ROOT / 'scripts/pixels.sh'), str(row / 'simulator.png'),
                                        '--video', size, '--quadrants', '--assert-pattern']))
                save(row / 'colors.json', colors)
                if scenario.startswith('R-bgra-'):
                    baseline = out / ('R-yuv-' + family) / 'colors.json'
                    if not baseline.exists():
                        raise ValueError('Run R-yuv-' + family + ' before its BGRA comparison')
                    if json.loads((baseline.parent / 'result.json').read_text())['status'] != 'PASS':
                        raise ValueError('YUV color reference did not pass its stream checks')
                    from real_checks import check_bgra
                    check_bgra(result, host_log, colors, json.loads(baseline.read_text()))
                    hold(result_path, result)
            if family == 'amf':
                remote('diagnostic', env['EM_CODEC'], scenario, output=row / 'bitstream-validation.log')
            if scenario == 'R-vdd':
                # Use the virtual display alone, captured before teardown.
                screenshot = evidence / 'windows' / (scenario + '-connected.png')
            else:
                remote('shot', scenario, output=row / 'desktop-shot.log')
                screenshot = evidence / 'windows' / (scenario + '.png')
            run([str(ROOT / 'scripts/pixels.sh'), str(screenshot), '--assert-pattern'], output=row / 'desktop-pixels.json')
            if result['status'] != 'PASS':
                row_failed = True
            checked = True
        except (OSError, ValueError, subprocess.SubprocessError) as error:
            row_failed = True
            fail(result_path, str(error))
            print(f'FAIL: {scenario}: {error}', flush=True)
        finally:
            if controller is not None:
                controller.terminate()
                try:
                    controller.wait(timeout=50)
                except subprocess.TimeoutExpired:
                    controller.kill()
                    controller.wait(timeout=5)
                    fail(result_path, 'Host log/restart controller did not stop')
                    row_failed = True
                controller_log.close()
            if tone is not None:
                try:
                    # The tone is bounded on the PC. Await its completion even
                    # when the client fails, rather than abandoning a remote sound.
                    tone.wait(timeout=65)
                except subprocess.TimeoutExpired:
                    fail(result_path, 'Windows tone did not finish within its bound')
                    row_failed = True
                if tone_log:
                    tone_log.close()
            if host_started:
                try:
                    (row / ('host-final.log' if scenario == 'R-reconnect' else 'host.log')).write_text(remote('log'))
                except (OSError, UnicodeError, subprocess.SubprocessError) as error:
                    print('Could not collect final host log: ' + str(error), flush=True)
                try:
                    remote('stop-host', output=row / 'host-stop.log')
                except (OSError, subprocess.SubprocessError) as error:
                    fail(result_path, 'Host cleanup: ' + str(error))
                    row_failed = True
                    try:
                        remote('stop-host', '--kill', output=row / 'host-force-cleanup.log')
                    except (OSError, subprocess.SubprocessError) as force_error:
                        print('Host force cleanup failed: ' + str(force_error), flush=True)
            if probe_started:
                try:
                    remote('probe', 'stop', output=row / 'probe-stop.log')
                except (OSError, subprocess.SubprocessError) as error:
                    fail(result_path, 'Probe cleanup: ' + str(error))
                    row_failed = True
            if pattern_started:
                try:
                    remote('pattern', 'stop', env=env, output=row / 'pattern-stop.log')
                except (OSError, subprocess.SubprocessError):
                    row_failed = True
                    result = json.loads(result_path.read_text())
                    result.update(status='FAIL')
                    result.setdefault('errors', []).append('Pattern window cleanup failed')
                    save(result_path, result)
            if vdd_owned:
                try:
                    state = json.loads(remote('vdd-state'))
                    save(row / 'vdd-after-host.json', state)
                    if not state['disabled']:
                        # The host deliberately refuses to remove the last
                        # display. Require the original primary here, then
                        # check again in the console before launching Disable.
                        live = json.loads(remote('display-state'))
                        save(row / 'display-before-cleanup.json', live)
                        primary = check_display_baseline(display_baseline)
                        present = [s for s in live.get('screens', []) if s.get('primary')]
                        if (live.get('session') != display_baseline.get('session') or
                                len(present) != 1 or present[0].get('virtual') or
                                present[0].get('monitors') != primary['monitors']):
                            raise ValueError('Leaving the VDD enabled because the original physical primary is unavailable')
                        remote('vdd-disable', output=row / 'vdd-cleanup.log')
                        raise ValueError('Host exit left the VDD enabled; cleanup task was required')
                except (OSError, ValueError, subprocess.SubprocessError) as error:
                    row_failed = True
                    result = json.loads(result_path.read_text())
                    result.update(status='FAIL')
                    result.setdefault('errors', []).append('VDD cleanup: ' + str(error))
                    save(result_path, result)
            if display_baseline is not None:
                try:
                    display = json.loads(remote('display-state'))
                    save(row / 'display-after.json', display)
                    check_display_restored(display, display_baseline)
                except (OSError, ValueError, subprocess.SubprocessError) as error:
                    row_failed = True
                    fail(result_path, 'Display baseline: ' + str(error))
            if scenario in ('R-input', 'R-pairing', 'R-reconnect') and host_started:
                try:
                    container = run(['xcrun', 'simctl', 'get_app_container',
                                     env['EM_SIM_UDID'], 'com.eternal.monitor', 'data'], env=env).strip()
                    shutil.copy2(Path(container) / 'tmp/eternal-e2e.log', row / 'milestones.log')
                except (OSError, subprocess.SubprocessError) as error:
                    fail(result_path, 'App milestone evidence: ' + str(error))
                    row_failed = True
            if fresh_device is not None:
                try:
                    ios_simulator.delete_device(fresh_device, env)
                except (OSError, subprocess.SubprocessError) as error:
                    row_failed = True
                    fail(result_path, 'Temporary simulator cleanup: ' + str(error))
            result = finish(result_path, checked and not row_failed)
            result['elapsed'] = round(time.monotonic() - started, 2)
            save(result_path, result)
            failed = failed or row_failed or result['status'] != 'PASS'
        print(json.dumps(result), flush=True)
        # A failed desktop prerequisite must not trigger the remaining GUI rows.
        if result['status'] != 'PASS':
            break
    return int(failed)


if __name__ == '__main__':
    raise SystemExit(main())
