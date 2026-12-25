"""The parts of the Rust tests in ci.yml run every test program exactly once."""
import collections
import os
import pathlib
import re
import shlex
import subprocess
import sys
import time
import unittest
from unittest import mock

import cargo_shard
import cargo_test

ROOT = pathlib.Path(__file__).resolve().parents[1]
NAMES = sorted(p.stem for crate in ('camera', 'credstore', 'host', 'proto', 'updater')
               for p in (ROOT / crate / 'tests').glob('*.rs'))


def parts(job):
    """The tests: lines of a job's matrix in ci.yml, as argument lists."""
    text = (ROOT / '.github/workflows/ci.yml').read_text(encoding='utf-8')
    body = re.search(rf'(?ms)^  {job}:\n(.*?)(?=^  [a-z0-9-]+:\n|\Z)', text)[1]
    return [shlex.split(line) for line in re.findall(r'(?m)^ +tests: (--(?:only|except) .*)$', body)]


class CargoShardTest(unittest.TestCase):
    def test_every_program_runs_once(self):
        for job in ('rust-windows', 'rust-macos'):
            with self.subTest(job):
                runs = [run for mode, *patterns in parts(job) for run in cargo_shard.split(NAMES, mode, patterns)]
                self.assertGreater(len(runs), 1)
                count = collections.Counter(arg for run in runs for arg in run if arg != '--test')
                self.assertEqual(count, collections.Counter([*NAMES, '--lib', '--bins', '--doc']))

    def test_a_new_program_joins_the_rest(self):
        self.assertEqual(cargo_shard.split(['e2e', 'new'], '--except', ['e2e']),
                         [['--lib', '--bins', '--test', 'new'], ['--doc']])
        self.assertEqual(cargo_shard.split(['e2e', 'new'], '--only', ['e2e']), [['--test', 'e2e']])

    def test_a_pattern_without_a_program_fails(self):
        with self.assertRaises(SystemExit):
            cargo_shard.split(['e2e'], '--only', ['gone'])
        with self.assertRaises(SystemExit):
            cargo_shard.split(['e2e'], '--except', [])


# Stands in for a test program with the tests a and deep::b, of which b fails.
PROGRAM = """
import sys
if '--list' in sys.argv:
    print('a: test\\ndeep::b: test\\n\\n2 tests, 0 benchmarks')
elif 'a' in sys.argv:
    print('test a ... ok\\n\\ntest result: ok. 1 passed; 0 failed')
else:
    print('test deep::b ... FAILED\\n\\nfailures:\\n\\nfailures:\\n    deep::b\\n\\ntest result: FAILED. 0 passed; 1 failed')
    sys.exit(101)
"""


class RunTest(unittest.TestCase):
    def test_the_name_of_a_package(self):
        self.assertEqual(cargo_shard.package('path+file:///home/x/host#eternal-host@0.4.0'), 'eternal-host')
        self.assertEqual(cargo_shard.package('path+file:///home/x/eternal-updater#0.4.0'), 'eternal-updater')

    def test_only_the_streaming_tests_get_a_process_each(self):
        self.assertEqual(cargo_shard.commands('busy_port', 'program'), [['program']])
        with mock.patch.object(cargo_shard.subprocess, 'check_output',
                               return_value='a: test\ndeep::b: test\nfast: benchmark\n\n2 tests, 1 benchmark\n'), \
                mock.patch.object(cargo_shard, 'surroundings', return_value={}):
            self.assertEqual(cargo_shard.commands('e2e_synthetic', 'program'),
                             [['program', '--exact', 'a'], ['program', '--exact', 'deep::b']])

    def test_what_failed_is_told_as_cargo_tells_it(self):
        chosen = ['-p', 'eternal-host', '--test', 'e2e_synthetic']
        programs = [(chosen, [sys.executable, '-c', PROGRAM, name], ROOT) for name in ('a', 'deep::b')]
        with mock.patch.object(cargo_shard, 'show'):
            code, lines = cargo_shard.run_all(programs, 2, {**os.environ})
            self.assertEqual(cargo_shard.run_all(programs[:1], 2, {**os.environ})[0], 0)
        self.assertEqual(code, 101)
        # This is what gets one more try.
        self.assertEqual(cargo_test.failed(lines), [(chosen, ['deep::b'])])

    def test_the_unit_tests_run_by_themselves_and_first(self):
        running, most, order = [], collections.Counter(), []

        def run(chosen, _command, _folder, env):
            name = ' '.join(chosen[1:])
            running.append(name)
            order.append(name)
            time.sleep(0.05)
            most[name] = max(most[name], len(running))
            running.remove(name)
            return 0, [], 0.05

        names = ['a', 'b', 'c', 'weak_wifi', 'd', 'e']
        programs = [(['-p', 'eternal-host', '--test', name], [name], ROOT) for name in names]
        programs.insert(3, (['-p', 'eternal-host', '--lib'], ['lib'], ROOT))
        with mock.patch.object(cargo_shard, 'run', run), mock.patch.object(cargo_shard, 'show'):
            self.assertEqual(cargo_shard.run_all(programs, 3, {}), (0, []))
        alone = ['eternal-host --lib', 'eternal-host --test weak_wifi']
        self.assertEqual(order[:2], alone)
        self.assertEqual([most[name] for name in alone], [1, 1])
        self.assertGreater(max(most.values()), 1)
        self.assertEqual(len(order), 7)


    def test_what_runs_alone_is_there(self):
        """A test program with another name would silently run beside the others."""
        for crate, kind, *name in cargo_shard.ALONE:
            with self.subTest(name=name):
                self.assertEqual(crate, 'eternal-host')
                self.assertTrue(kind == '--lib' or (ROOT / f'host/tests/{name[0]}.rs').is_file())

    def test_any_character_can_be_shown(self):
        script = "import cargo_shard; cargo_shard.show('test 日本 → ok')"
        ran = subprocess.run([sys.executable, '-c', script], cwd=ROOT / 'scripts', capture_output=True,
                             env={**os.environ, 'PYTHONIOENCODING': 'cp1252', 'PYTHONUTF8': '0'})
        self.assertEqual((ran.returncode, ran.stdout.decode('utf-8').strip()), (0, 'test 日本 → ok'))


if __name__ == '__main__':
    unittest.main()
