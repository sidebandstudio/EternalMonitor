#!/usr/bin/env python3
"""Run `cargo test` with the given arguments, on GitHub with one more try.

  cargo_test.py --workspace --locked

GitHub's machines stand still for seconds now and then, and another test runs
into its time limit each time. There, up to MOST tests that failed get one more
try, and the run names each that passed only then. A real fault fails twice.
Everything else is `cargo test` as it is: a build that fails, a test program that
ends without a list of what failed, and any run outside GitHub.
"""
import os
import re
import shlex
import subprocess
import sys

MOST = 5
COLOR = re.compile(r'\x1b\[[0-9;]*m')
RERUN = re.compile(r'to rerun pass `([^`]+)`')
PASSED = re.compile(r'^test result: ok\. (\d+) passed')
# Arguments that choose test programs, and how many values they take.
TARGETS = {'--lib': 0, '--bins': 0, '--tests': 0, '--all-targets': 0, '--doc': 0, '--test': 1, '--bin': 1,
           '--no-fail-fast': 0}


def run(args):
    """Run it, show its output as it comes, and return the code and the lines."""
    lines = []
    process = subprocess.Popen(args, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
    for raw in process.stdout:
        sys.stdout.buffer.write(raw)
        sys.stdout.buffer.flush()
        lines.append(COLOR.sub('', raw.decode('utf-8', 'replace')).rstrip())
    return process.wait(), lines


def failed(lines):
    """[(the arguments that choose the test program, [its tests that failed])],
    or None if one of them ended without saying which."""
    found, names, listing = [], [], False
    for line in lines:
        if line == 'failures:':
            # The second list has only the names.
            names, listing = [], True
        elif listing and line.startswith('    ') and ' ' not in line.strip():
            names.append(line.strip())
        elif listing and line.startswith('test result:'):
            listing = False
        elif target := RERUN.search(line):
            if not names:
                return None
            found.append((shlex.split(target[1]), names))
            names = []
    return found


def without_targets(args):
    kept, skip = [], 0
    for arg in args:
        if skip:
            skip -= 1
        elif arg.split('=')[0] in TARGETS:
            skip = 0 if '=' in arg else TARGETS[arg]
        else:
            kept.append(arg)
    return kept


def only_targets(args):
    kept, take = [], 0
    for arg in args:
        if take:
            kept.append(arg)
            take -= 1
        elif arg in TARGETS:
            kept.append(arg)
            take = TARGETS[arg]
    return kept


def main(args):
    cargo = os.environ.get('CARGO', 'cargo')
    if os.environ.get('GITHUB_ACTIONS') != 'true' or '--' in args:
        return subprocess.call([cargo, 'test', *args])
    return one_more_try(args, *run([cargo, 'test', *args, *([] if '--no-fail-fast' in args else ['--no-fail-fast'])]))


def one_more_try(args, code, lines):
    """The code of a run that ended with `code` and `lines`, after a second try of what failed."""
    if code == 0:
        return 0
    cargo = os.environ.get('CARGO', 'cargo')
    programs = failed(lines)
    if not programs or sum(len(names) for _, names in programs) > MOST:
        return code
    second = []
    for target, names in programs:
        print(f'\nOne more try: {", ".join(names)}', flush=True)
        again, lines = run([cargo, 'test', *without_targets(args), *only_targets(target), '--', '--exact', *names])
        passed = sum(int(found[1]) for line in lines if (found := PASSED.match(line)))
        if again != 0 or passed != len(names):
            return code
        second += [f'{" ".join(only_targets(target))} {name}' for name in names]
    for name in second:
        print(f'::warning title=Passed only on the second try::{name}')
    if summary := os.environ.get('GITHUB_STEP_SUMMARY'):
        with open(summary, 'a', encoding='utf-8') as out:
            out.write('Passed only on the second try:\n\n' + ''.join(f'- `{name}`\n' for name in second))
    return 0


if __name__ == '__main__':
    sys.exit(main(sys.argv[1:]))
