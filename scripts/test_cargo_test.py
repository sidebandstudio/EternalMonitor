import os
import pathlib
import subprocess
import sys
import tempfile
import unittest

SCRIPT = pathlib.Path(__file__).with_name('cargo_test.py')

# Stands in for cargo: each call prints the next file and leaves with its code.
CARGO = '''#!/usr/bin/env python3
import pathlib, sys
here = pathlib.Path(__file__).parent
with open(here / 'calls', 'a') as calls:
    calls.write(' '.join(sys.argv[1:]) + '\\n')
number = len((here / 'calls').read_text().splitlines())
code, _, text = (here / f'{number}.txt').read_text().partition('\\n')
print(text, end='')
sys.exit(int(code))
'''


def program(target, *names, passed=3):
    listed = ''.join(f'    {name}\n' for name in names)
    if not names:
        return f'running {passed} tests\n\ntest result: ok. {passed} passed; 0 failed; 0 ignored\n\n'
    return (f'test {names[0]} ... FAILED\n\nfailures:\n\n---- {names[0]} stdout ----\nthread panicked at a.rs:1:1:\n'
            f'    left\n\nfailures:\n{listed}\ntest result: FAILED. {passed} passed; {len(names)} failed; 0 ignored\n\n'
            f'\x1b[1m\x1b[31merror\x1b[0m: test failed, to rerun pass `{target}`\n')


class CargoTest(unittest.TestCase):
    def run_script(self, *outputs, args=('--workspace', '--locked'), github='true'):
        """The exit code, cargo's calls, what was printed, and the summary."""
        with tempfile.TemporaryDirectory() as folder:
            folder = pathlib.Path(folder)
            cargo = folder / 'cargo'
            cargo.write_text(CARGO)
            cargo.chmod(0o755)
            for number, (code, text) in enumerate(outputs, 1):
                (folder / f'{number}.txt').write_text(f'{code}\n{text}')
            env = {**os.environ, 'CARGO': str(cargo), 'GITHUB_ACTIONS': github,
                   'GITHUB_STEP_SUMMARY': str(folder / 'summary')}
            ran = subprocess.run([sys.executable, str(SCRIPT), *args], env=env, capture_output=True, text=True)
            summary = folder / 'summary'
            return (ran.returncode, (folder / 'calls').read_text().splitlines(), ran.stdout,
                    summary.read_text() if summary.exists() else '')

    def test_a_run_that_passes_is_not_repeated(self):
        code, calls, _, summary = self.run_script((0, program('-p a --lib')))
        self.assertEqual((code, calls, summary), (0, ['test --workspace --locked --no-fail-fast'], ''))

    def test_what_failed_gets_one_more_try_and_is_named(self):
        first = program('-p host --lib', 'a::slow', 'b::slow') + program('-p host --test busy_port', 'waits')
        code, calls, output, summary = self.run_script(
            (101, first + 'error: 2 targets failed:\n    `-p host --lib`\n    `-p host --test busy_port`\n'),
            (0, program('-p host --lib', passed=2) + program('-p wire --lib', passed=0)),
            (0, program('-p host --test busy_port', passed=1)))
        self.assertEqual(code, 0)
        self.assertEqual(calls[1:], ['test --workspace --locked --lib -- --exact a::slow b::slow',
                                     'test --workspace --locked --test busy_port -- --exact waits'])
        self.assertIn('::warning title=Passed only on the second try::--lib b::slow', output)
        self.assertIn('- `--test busy_port waits`', summary)

    def test_a_real_fault_stays_red(self):
        code, calls, output, _ = self.run_script((101, program('-p host --lib', 'broken')),
                                                 (101, program('-p host --lib', 'broken', passed=0)))
        self.assertEqual((code, len(calls)), (101, 2))
        self.assertNotIn('::warning', output)

    def test_a_second_try_that_ran_nothing_is_no_pass(self):
        code, _, _, _ = self.run_script((101, program('-p host --lib', 'gone')), (0, program('-p host --lib', passed=0)))
        self.assertEqual(code, 101)

    def test_no_second_try_without_names_or_with_many(self):
        crash = 'running 9 tests\nerror: test failed, to rerun pass `-p host --lib`\n(signal: 11, SIGSEGV)\n'
        build = 'error[E0425]: cannot find value `x`\nerror: could not compile `host`\n'
        many = program('-p host --lib', *(f't{number}' for number in range(6)))
        for text in (crash, build, many, program('-p host --lib', 'slow') + crash):
            code, calls, _, _ = self.run_script((101, text))
            self.assertEqual((code, len(calls)), (101, 1), text)

    def test_the_other_arguments_stay(self):
        args = ('-p', 'host', '--features', 'browser-viewer', '--locked', '--lib', '--test', 'viewer')
        code, calls, _, _ = self.run_script((101, program('-p host --test viewer', 'waits')),
                                            (0, program('-p host --test viewer', passed=1)), args=args)
        self.assertEqual(code, 0)
        self.assertEqual(calls[1], 'test -p host --features browser-viewer --locked --test viewer -- --exact waits')

    def test_elsewhere_it_is_cargo_test_as_it_is(self):
        code, calls, _, _ = self.run_script((101, program('-p host --lib', 'slow')), github='')
        self.assertEqual((code, calls), (101, ['test --workspace --locked']))


if __name__ == '__main__':
    unittest.main()
