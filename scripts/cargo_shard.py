#!/usr/bin/env python3
"""Run part of the workspace's tests, several test programs at a time.

  cargo_shard.py --only PATTERN...     the test programs whose names match
  cargo_shard.py --except PATTERN...   everything else: the other test programs,
                                       the unit tests and the examples in the docs

A pattern is the name of a file in a crate's tests/, and may have a *. A new
test program that no pattern names runs in the --except part by itself.
scripts/test_cargo_shard.py checks that the parts in ci.yml leave nothing out.

`cargo test` runs one test program after another, with as many of its tests at a
time as there are processors. Most of the time they all wait for something. Here
the PC program's unit tests come first and by themselves, more of them at a time.
Then EM_AT_ONCE programs run at the same time, 3 if it is not set, and each is
shown whole when it ends. What failed gets one more try on GitHub, on its own and
as in cargo_test.py.
"""
import fnmatch
import functools
import json
import os
import pathlib
import subprocess
import sys
import time
from concurrent.futures import ThreadPoolExecutor, as_completed

import cargo_test

WORKSPACE = ['--workspace', '--locked']
# Its tests set variables of the whole process and take turns, so each gets a
# process of its own.
ONE_BY_ONE = ('e2e_synthetic',)
# These run before the others, one after another. The unit tests and weak_wifi give
# a thread or a packet so little time that nobody may take the processors from
# them; most of the unit tests wait, so among themselves many can run at a time.
# mac_name watches the network for the name of this Mac, which other test
# programs announce too.
ALONE = {
    ('eternal-host', '--lib'): {'RUST_TEST_THREADS': '8'},
    ('eternal-host', '--test', 'weak_wifi'): {},
    ('eternal-host', '--test', 'mac_name'): {},
}


def programs():
    """The names of the workspace's test programs."""
    cargo = os.environ.get('CARGO', 'cargo')
    found = json.loads(subprocess.check_output(
        [cargo, 'metadata', '--no-deps', '--locked', '--format-version', '1']))
    return sorted({target['name'] for package in found['packages'] for target in package['targets']
                   if 'test' in target['kind']})


def split(names, mode, patterns):
    """The argument lists for cargo test, one per run."""
    unused = [p for p in patterns if not fnmatch.filter(names, p)]
    if unused or not patterns:
        sys.exit(f'No test program matches {", ".join(unused) or "an empty list"}')
    chosen = [n for n in names if any(fnmatch.fnmatchcase(n, p) for p in patterns)]
    if mode == '--only':
        return [[arg for name in chosen for arg in ('--test', name)]]
    others = [arg for name in names if name not in chosen for arg in ('--test', name)]
    # cargo runs the examples in the docs only on their own.
    return [['--lib', '--bins', *others], ['--doc']]


def build(targets):
    """Compile them, and return [(the arguments that choose it, the command, its crate's folder)]."""
    cargo = os.environ.get('CARGO', 'cargo')
    made = subprocess.run([cargo, 'test', *WORKSPACE, *targets, '--no-run', '--message-format=json-render-diagnostics'],
                          stdout=subprocess.PIPE, text=True, encoding='utf-8')
    if made.returncode:
        sys.exit(made.returncode)
    found = []
    for message in map(json.loads, made.stdout.splitlines()):
        if message['reason'] != 'compiler-artifact' or not message['executable'] or not message['profile']['test']:
            continue
        crate, target = pathlib.Path(message['manifest_path']).parent, message['target']
        kind = {'test': ['--test', target['name']], 'bin': ['--bin', target['name']]}.get(target['kind'][0], ['--lib'])
        chosen = ['-p', package(message['package_id']), *kind]
        for command in commands(target['name'], message['executable']):
            found.append((chosen, command, crate))
    return found


def commands(name, program):
    """The program, or one command for each of its tests."""
    if name not in ONE_BY_ONE:
        return [[program]]
    listed = subprocess.check_output([program, '--list', '--format', 'terse'], text=True, encoding='utf-8',
                                     env=surroundings())
    return [[program, '--exact', line[:-len(': test')]] for line in listed.splitlines() if line.endswith(': test')]


def package(package_id):
    """The name in path+file:///folder/name#1.0.0 or path+file:///folder#name@1.0.0."""
    where, _, version = package_id.partition('#')
    return version.split('@')[0] if '@' in version else where.rsplit('/', 1)[-1]


@functools.cache
def surroundings():
    """What cargo adds for a test program: where the shared libraries are."""
    cargo = os.environ.get('CARGO', 'cargo')
    target = pathlib.Path(json.loads(subprocess.check_output(
        [cargo, 'metadata', '--no-deps', '--locked', '--format-version', '1']))['target_directory'])
    rust = pathlib.Path(subprocess.check_output(['rustc', '--print', 'sysroot'], text=True).strip())
    name = {'win32': 'PATH', 'darwin': 'DYLD_FALLBACK_LIBRARY_PATH'}.get(sys.platform, 'LD_LIBRARY_PATH')
    folders = [target / 'debug/deps', target / 'debug', rust / ('bin' if sys.platform == 'win32' else 'lib')]
    before = [os.environ[name]] if os.environ.get(name) else []
    return {**os.environ, name: os.pathsep.join([*map(str, folders), *before])}


def run(chosen, command, folder, env):
    """(code, lines, seconds) of one test program."""
    began = time.monotonic()
    ran = subprocess.run(command, cwd=folder, env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
    lines = [cargo_test.COLOR.sub('', line).rstrip() for line in ran.stdout.decode('utf-8', 'replace').splitlines()]
    if ran.returncode:
        # What cargo says, which cargo_test.py reads.
        lines.append(f'error: test failed, to rerun pass `{" ".join(chosen)}` (code {ran.returncode})')
    return ran.returncode, lines, time.monotonic() - began


def show(text):
    """As bytes: Python's own encoding on Windows has no word for many characters the tests print."""
    sys.stdout.buffer.write(text.encode('utf-8', 'replace') + b'\n')
    sys.stdout.buffer.flush()


def run_all(programs, at_once, env):
    """The code and all lines, with each program's lines together."""
    code, everything = 0, []

    def ended(chosen, result):
        nonlocal code
        failed, lines, seconds = result
        code = code or failed
        everything.extend(lines)
        show('\n'.join([f'\n     Running {" ".join(chosen)} ({seconds:.1f} s)', *lines]))

    alone = [program for program in programs if tuple(program[0][1:]) in ALONE]
    for program in alone:
        ended(program[0], run(*program, {**ALONE[tuple(program[0][1:])], **env}))
    with ThreadPoolExecutor(at_once) as pool:
        running = {pool.submit(run, *program, env): program[0] for program in programs if program not in alone}
        for done in as_completed(running):
            ended(running[done], done.result())
    return code, everything


def main(args):
    if not args or args[0] not in ('--only', '--except'):
        sys.exit(__doc__)
    targets, *docs = split(programs(), args[0], args[1:])
    code, lines = run_all(build(targets), int(os.environ.get('EM_AT_ONCE') or 3), surroundings())
    if code and os.environ.get('GITHUB_ACTIONS') == 'true':
        code = cargo_test.one_more_try([*WORKSPACE, *targets, '--no-fail-fast'], code, lines)
    # Goes on after a failure, so one run names everything that is broken.
    for examples in docs:
        code = cargo_test.main([*WORKSPACE, *examples, '--no-fail-fast']) or code
    return code


if __name__ == '__main__':
    sys.exit(main(sys.argv[1:]))
