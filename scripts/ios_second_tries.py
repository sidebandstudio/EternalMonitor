#!/usr/bin/env python3
"""Report the final outcome of iOS tests that failed at least once."""
import collections, os, pathlib, re, sys
tries = collections.defaultdict(list)
text = pathlib.Path(sys.argv[1]).read_text(errors='replace')
for name, result in re.findall(r"Test Case '-\[\w+\.(\w+ \w+)\]' (passed|failed) \(", text):
    tries[name.replace(' ', '.')].append(result)
second = sorted(name for name, results in tries.items() if 'failed' in results and results[-1] == 'passed')
for name in sorted(name for name, results in tries.items() if results[-1] == 'failed'):
    print(f'::error title=Failed test::{name}')
for name in second:
    print(f'::warning title=Passed only on the second try::{name}')
summary = os.environ.get('GITHUB_STEP_SUMMARY')
if second and summary:
    with open(summary, 'a') as out:
        out.write('Passed only on the second try:\n\n' + ''.join(f'- `{name}`\n' for name in second))
