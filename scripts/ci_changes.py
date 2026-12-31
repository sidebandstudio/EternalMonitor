#!/usr/bin/env python3
"""Say which groups of CI jobs a pull request can affect, as name=true or name=false lines.

  ci_changes.py            what the pull request's merge commit changes
  ci_changes.py --all      everything: a push, or anything that is not a pull request

  rust     the workspace's tests on Windows, macOS and Linux
  ios      the app's tests that need no PC program
  stream   the app and the PC program together

The basic Linux checks always run. A file no rule names counts for every group, and so
does a diff that cannot be read. scripts/test_ci_changes.py checks the rules
against what the sources really include.
"""
import fnmatch
import subprocess
import sys

GROUPS = ('rust', 'ios', 'stream')
# The first rule that matches a path decides. A * also matches slashes.
RULES = [
    # Files from the website and the notes that the PC program's tests read.
    ('docs/latest.json', 'rust'),
    ('docs/beta-fixes.json', 'rust'),
    ('docs/assets/favicon.png', 'rust'),
    ('docs/assets/icon.png', 'rust'),
    ('docs/assets/fonts/*', 'rust'),
    ('RELEASE_NOTES.md', 'rust'),
    ('i18n/glossary.md', 'rust'),
    ('.github/release-body.md', 'rust'),
    # Read by people, or checked by the Linux job.
    ('docs/*', ''),
    ('notes/*', ''),
    ('site-demos/*', ''),
    ('i18n/README.*.md', ''),
    ('.github/ISSUE_TEMPLATE/*', ''),
    ('.github/pull_request_template.md', ''),
    ('.github/CODEOWNERS', ''),
    ('ARCHITECTURE.md', ''),
    ('CONTRIBUTING.md', ''),
    ('README.md', ''),
    ('ROADMAP.md', ''),
    ('SECURITY.md', ''),
    ('SETUP.md', ''),
    ('LINUX.md', ''),
    ('scripts/linux-*', 'rust'),
    ('scripts/install-linux.py', 'rust'),
    ('scripts/test-linux-*', 'rust'),
    ('scripts/test_linux_install.py', 'rust'),
    # Workflows with their own trigger. ci.yml itself affects everything.
    ('.github/workflows/beta-installer.yml', ''),
    ('.github/workflows/nightly.yml', ''),
    ('.github/workflows/proto-fuzz.yml', ''),
    ('.github/workflows/release.yml', ''),
    ('.github/workflows/testflight.yml', ''),
    ('proto/fuzz/*', ''),
    # The app compiles these in for its tests.
    ('proto/testdata/*', 'rust ios stream'),
    ('i18n/whats-new/*', 'rust ios stream'),
    # The macOS job tests this package against the Rust reference.
    ('ios/EternalTransportV3/*', 'rust ios stream'),
    ('ios/*', 'ios stream'),
    ('camera/*', 'rust'),
    ('installer/*', 'rust'),
    ('packaging/*', 'rust'),
    ('updater/*', 'rust'),
    ('scripts/win/*', 'rust'),
    ('scripts/fixtures/*', 'rust'),
    ('host/*', 'rust stream'),
    ('credstore/*', 'rust stream'),
    ('proto/*', 'rust stream'),
    ('vendor/*', 'rust stream'),
    ('Cargo.toml', 'rust stream'),
    ('Cargo.lock', 'rust stream'),
]


def affected(paths):
    """The groups these files can affect."""
    groups = set()
    for path in paths:
        groups.update(next((names.split() for pattern, names in RULES if fnmatch.fnmatchcase(path, pattern)), GROUPS))
    return groups


def changed():
    """The files a pull request's merge commit changes against its base, or None."""
    # Both names of a file that moved count.
    result = subprocess.run(['git', 'diff', '--name-only', '--no-renames', '-z', 'HEAD^1', 'HEAD'],
                            capture_output=True, text=True)
    return [path for path in result.stdout.split('\0') if path] if result.returncode == 0 else None


def main(args):
    if args not in ([], ['--all']):
        sys.exit(__doc__)
    paths = None if args else changed()
    groups = affected(paths) if paths else set(GROUPS)
    print(f'{len(paths)} files changed' if paths else 'Everything runs', file=sys.stderr)
    for name in GROUPS:
        print(f'{name}={"true" if name in groups else "false"}')


if __name__ == '__main__':
    main(sys.argv[1:])
