"""The rules that let a pull request skip CI jobs know every file those jobs read."""
import pathlib
import re
import subprocess
import unittest

import ci_changes

ROOT = pathlib.Path(__file__).resolve().parents[1]
# What a draft pull request leaves for the moment it is marked ready.
FULL = {'browser-viewer', 'ios-iphone', 'duo-app', 'pc-current', 'pc-older', 'ios-duo', 'duo-pc', 'stream-app', 'system-e2e',
        'every-role'}
CRATES = ('camera', 'credstore', 'host', 'proto', 'updater')
WORKFLOW = (ROOT / '.github/workflows/ci.yml').read_text(encoding='utf-8')


def tracked(*where):
    out = subprocess.check_output(['git', '-C', str(ROOT), 'ls-files', '-z', *where], text=True)
    return [path for path in out.split('\0') if path]


def job(name):
    return re.search(rf'(?ms)^  {name}:\n(.*?)(?=^  [a-z0-9-]+:\n|\Z)', WORKFLOW)[1]


class CiChangesTest(unittest.TestCase):
    def test_files_the_crates_read_run_the_rust_jobs(self):
        """Every path to an existing file outside the crates, in a string of a Rust source."""
        files, seen = set(tracked()), set()
        for source in tracked(*(f'{crate}/*.rs' for crate in CRATES)):
            text = (ROOT / source).read_text(encoding='utf-8')
            for quoted in re.findall(r'"((?:\.\./)+[^"\n]+)"', text):
                # From the source's own folder, or from its crate's.
                for base in (pathlib.Path(source).parent, pathlib.Path(source.split('/')[0])):
                    path = (ROOT / base / quoted).resolve()
                    if path.is_relative_to(ROOT) and (name := str(path.relative_to(ROOT))) in files:
                        seen.add(name)
        self.assertGreater(len(seen), 5)
        for name in sorted(seen):
            with self.subTest(name):
                self.assertIn('rust', ci_changes.affected([name]))

    def test_folders_the_app_compiles_run_its_jobs(self):
        folders = re.findall(r'path: \.\./(\S+)', (ROOT / 'ios/project.yml').read_text(encoding='utf-8'))
        self.assertGreater(len(folders), 1)
        for folder in folders:
            with self.subTest(folder):
                self.assertEqual(ci_changes.affected([f'{folder}/new']), set(ci_changes.GROUPS))

    def test_the_rules(self):
        for path, groups in {
            'LINUX.md': '', 'scripts/linux-cargo.sh': 'rust', 'scripts/install-linux.py': 'rust',
            'scripts/test-linux-mirror.sh': 'rust', 'scripts/test-linux-wayland.sh': 'rust',
            'scripts/test-linux-media.sh': 'rust', 'scripts/linux-test-dummy.conf': 'rust',
            'scripts/test-linux-kwin.sh': 'rust', 'scripts/test-linux-tray.sh': 'rust',
            'scripts/test-linux-power.sh': 'rust',
            'scripts/test_linux_install.py': 'rust', 'scripts/test-linux-uninstall.sh': 'rust',
            'scripts/linux-touch-receiver.py': 'rust',
            'host/src/main.rs': 'rust stream', 'ios/EternalMonitor/App.swift': 'ios stream',
            'ios/EternalTransportV3/Package.swift': 'rust ios stream', 'docs/index.html': '',
            'docs/latest.json': 'rust', 'README.md': '', 'installer/EternalMonitor.iss': 'rust',
            '.github/workflows/ci.yml': 'rust ios stream', 'scripts/test_ios.sh': 'rust ios stream',
            'rust-toolchain.toml': 'rust ios stream', 'a/new/folder': 'rust ios stream',
        }.items():
            with self.subTest(path):
                self.assertEqual(ci_changes.affected([path]), set(groups.split()))
        self.assertEqual(ci_changes.affected(['docs/index.html', 'ios/project.yml']), {'ios', 'stream'})

    def test_every_job_waits_for_its_group(self):
        expected = {
            'rust-windows': 'rust', 'rust-macos': 'rust', 'browser-viewer': 'rust', 'linux-host': 'rust',
            'linux-touch': 'rust',
            'ios-app': 'ios stream', 'ios-build': 'ios', 'ios-iphone': 'ios',
            'duo-app': 'ios stream', 'pc-current': 'ios stream', 'pc-older': 'ios stream',
            'ios-duo': 'ios', 'duo-pc': 'ios stream',
            'stream-app': 'stream', 'system-e2e': 'stream', 'every-role': 'stream',
        }
        self.assertEqual(set(re.findall(r'(?m)^  ([a-z0-9-]+):$', WORKFLOW.split('\njobs:\n')[1])),
                         {'changes', 'rust-linux', *expected})
        for name, groups in expected.items():
            with self.subTest(name):
                first, *builds = re.search(r'(?m)^    needs: \[?([^\]\n]*)\]?$', job(name))[1].split(', ')
                self.assertEqual(first, 'changes')
                condition = re.search(r'(?m)^    if: \$\{\{ !cancelled\(\) && (.*) \}\}$', job(name))[1]
                # Drafts skip these.
                full = "needs.changes.outputs.full != 'false' && "
                self.assertEqual(condition.startswith(full), name in FULL)
                condition = condition.replace(full, '')
                # Only a clear "false" skips a job; a failed changes job skips nothing.
                self.assertEqual(re.findall(r"needs\.changes\.outputs\.(\w+) != 'false'", condition), groups.split())
                # A job that tests a build needs that build, and it runs whenever the job does.
                self.assertEqual(re.findall(r"needs\.([\w-]+)\.result == 'success' &&", condition), builds)
                for build in builds:
                    self.assertLessEqual(set(groups.split()), set(expected[build].split()))
        self.assertNotIn('needs:', job('rust-linux'))


    def test_a_draft_that_becomes_ready_runs_everything(self):
        """GitHub starts no run for that by itself, and nothing else would test what a draft skipped."""
        self.assertIn('types: [opened, synchronize, reopened, ready_for_review]\n', WORKFLOW)
        self.assertIn("      full: ${{ github.event_name != 'pull_request' || !github.event.pull_request.draft || "
                      "contains(github.event.pull_request.labels.*.name, 'full-ci') }}\n", job('changes'))
        # Nothing that runs on a draft may wait for a job that does not.
        for name in re.findall(r'(?m)^  ([a-z0-9-]+):$', WORKFLOW.split('\njobs:\n')[1]):
            needs = re.search(r'(?m)^    needs: \[?([^\]\n]*)\]?$', job(name))
            if needs and name not in FULL:
                self.assertFalse(FULL & set(needs[1].split(', ')), name)


if __name__ == '__main__':
    unittest.main()
