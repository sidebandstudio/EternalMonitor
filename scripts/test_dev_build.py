"""The contributor commands must leave installed builds and devices alone."""
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest


@unittest.skipUnless(os.name == 'posix' and shutil.which('bash'), 'needs bash')
class DevBuildTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        scripts = self.root / 'scripts'
        scripts.mkdir()
        for name in ('dev-ios.sh', 'dev-host.sh', 'ios_simulator.py'):
            shutil.copy(Path(__file__).with_name(name), scripts)
        self.log = self.root / 'calls'
        self.env = dict(os.environ, PATH=f'{self.root}:{os.environ["PATH"]}', EM_SIM_UDID='chosen-device',
                        TMPDIR=str(self.root), GIT_CEILING_DIRECTORIES=str(self.root.parent))
        self.fake('xcodegen')
        self.fake('xcodebuild')
        self.fake('plutil', """
case "$2" in
    CFBundleIdentifier) echo "${APP_ID:-com.eternal.monitor.dev}" ;;
    CFBundleName) echo 'EM Dev' ;;
    EMDistribution) echo Developer ;;
    EMDevRevision) echo local ;;
    CFBundleIcons.*) echo DevIcon ;;
    CFBundleShortVersionString) echo 0.4.0 ;;
    CFBundleVersion) echo 10 ;;
    *) exit 1 ;;
esac
""")
        self.fake('xcrun')

    def fake(self, name, body=''):
        path = self.root / name
        path.write_text(f'#!/bin/sh\necho "{name} $*" >> calls\n{body}\n')
        path.chmod(0o755)

    def run_script(self, name, *args):
        return subprocess.run(['bash', f'scripts/dev-{name}.sh', *args], cwd=self.root,
                              env=self.env, text=True, capture_output=True, timeout=15)

    def test_build_only_never_contacts_simulator(self):
        self.env.pop('EM_SIM_UDID')
        result = self.run_script('ios', '--build-only')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn('-configuration Release', self.log.read_text())
        self.assertNotIn('xcrun', self.log.read_text())

    def test_rejects_production_identity_before_install(self):
        self.env['APP_ID'] = 'com.eternal.monitor'
        result = self.run_script('ios')
        self.assertNotEqual(result.returncode, 0)
        self.assertIn('before installation', result.stderr)
        self.assertNotIn('xcrun', self.log.read_text())

    def test_only_the_chosen_device_and_dev_app(self):
        result = self.run_script('ios')
        self.assertEqual(result.returncode, 0, result.stderr)
        calls = self.log.read_text()
        self.assertIn('id=chosen-device', calls)
        self.assertIn('install chosen-device ', calls)
        self.assertIn('launch --terminate-running-process chosen-device com.eternal.monitor.dev', calls)
        self.assertNotIn('uninstall', calls)

    def test_mac_pattern_uses_disposable_storage_even_on_failure(self):
        self.fake('uname', 'echo Darwin')
        self.env.pop('APPDATA', None)
        self.env['HOME'] = str(self.root / 'test home')
        self.fake('cargo', """
echo "$ETERNAL_CAPTURE $ETERNAL_AUDIO $ETERNAL_KEYRING_IN_MEMORY" >> calls
echo "$APPDATA" > session
echo "$ETERNAL_DEV_AGENT_HOME" > agent-home
test -d "$APPDATA" && exit 23
""")
        result = self.run_script('host')
        self.assertEqual(result.returncode, 23, result.stderr)
        self.assertIn('synthetic synthetic 1', self.log.read_text())
        folder = Path((self.root / 'session').read_text().strip())
        self.assertEqual(folder.parent, self.root)
        self.assertFalse(folder.exists())
        self.assertEqual((self.root / 'agent-home').read_text().strip(),
                         str(self.root / 'test home/Library/Application Support'))

    def test_editor_and_pattern_host_share_the_developer_agent_profile(self):
        self.fake('uname', 'echo Darwin')
        self.env['HOME'] = str(self.root / 'test home')
        self.env['APPDATA'] = str(self.root / 'launcher-only data')
        self.fake('cargo', """
test "$APPDATA" != "$ETERNAL_DEV_AGENT_HOME" || exit 42
echo "$ETERNAL_DEV_AGENT_HOME" > agent-home
""")
        result = self.run_script('host')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual((self.root / 'agent-home').read_text().strip(),
                         str(self.root / 'test home/Library/Application Support'))
