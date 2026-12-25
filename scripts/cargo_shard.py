#!/usr/bin/env python3
"""Run part of the workspace's tests, through cargo_test.py.

  cargo_shard.py --only PATTERN...     the test programs whose names match
  cargo_shard.py --except PATTERN...   everything else: the other test programs,
                                       the unit tests and the examples in the docs

A pattern is the name of a file in a crate's tests/, and may have a *. A new
test program that no pattern names runs in the --except part by itself.
scripts/test_cargo_shard.py checks that the parts in ci.yml leave nothing out.
"""
import fnmatch
import json
import os
import subprocess
import sys

import cargo_test

WORKSPACE = ['--workspace', '--locked']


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


def main(args):
    if not args or args[0] not in ('--only', '--except'):
        sys.exit(__doc__)
    code = 0
    for targets in split(programs(), args[0], args[1:]):
        # Goes on after a failure, so one run names everything that is broken.
        code = cargo_test.main([*WORKSPACE, *targets, '--no-fail-fast']) or code
    return code


if __name__ == '__main__':
    sys.exit(main(sys.argv[1:]))
