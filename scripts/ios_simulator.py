#!/usr/bin/env python3
"""Print the UDID of the simulator the iOS tests use.

EM_SIM_UDID is used as it is. Otherwise EM_SIM_NAME (or the default iPad) names
an available simulator, exactly, on a runtime the app supports.
"""
import json
import os
import re
import subprocess
import sys

DEFAULT_NAME = 'iPad Pro 11-inch (M4)'
# The minimum iOS deployment target in ios/project.yml.
MINIMUM_IOS = 17


def select(env):
    """The simulator's UDID. A ValueError says why there is none."""
    if env.get('EM_SIM_UDID'):
        return env['EM_SIM_UDID']
    name = env.get('EM_SIM_NAME') or DEFAULT_NAME
    try:
        listing = subprocess.run(['xcrun', 'simctl', 'list', '-j', 'devices', 'available'], env=env,
                                 check=True, timeout=120, capture_output=True, text=True).stdout
    except (OSError, subprocess.SubprocessError) as error:
        detail = (getattr(error, 'stderr', None) or '').strip()
        raise ValueError(f"Could not list simulators to find '{name}': {error}" + (f'\n{detail}' if detail else '')) from error
    try:
        for runtime, devices in json.loads(listing)['devices'].items():
            version = re.fullmatch(r'com[.]apple[.]CoreSimulator[.]SimRuntime[.]iOS-([0-9]+)(?:-[0-9]+)*', runtime)
            if not version or int(version[1]) < MINIMUM_IOS:
                continue
            for device in devices:
                if device['name'] == name:
                    udid = device['udid']
                    if not isinstance(udid, str) or not udid.strip():
                        raise ValueError('invalid simulator UDID')
                    return udid
    except (ValueError, KeyError, TypeError, AttributeError) as error:
        raise ValueError(f"simctl's list of simulators could not be read to find '{name}': {error!r}") from error
    raise ValueError(f"No available simulator '{name}' with iOS {MINIMUM_IOS} or later; "
                     'set EM_SIM_NAME or EM_SIM_UDID to select another')


if __name__ == '__main__':
    try:
        print(select(os.environ))
    except ValueError as error:
        sys.exit(str(error))
