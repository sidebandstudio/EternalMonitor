"""The parts of the Rust tests in ci.yml run every test program exactly once."""
import collections
import pathlib
import re
import shlex
import unittest

import cargo_shard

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


if __name__ == '__main__':
    unittest.main()
