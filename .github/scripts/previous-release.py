#!/usr/bin/env python3
"""Print the newest release tag older than a version. Pass CURRENT; tags on stdin.

Semantic versioning order: a prerelease sorts before its release
(0.18.0-alpha < 0.18.0), numeric identifiers compare as numbers.
"""
import re
import sys


def key(version):
    match = re.fullmatch(r'v?(\d+)\.(\d+)\.(\d+)(?:-([0-9A-Za-z.-]+))?', version.strip())
    if not match:
        return None
    core = tuple(int(part) for part in match.group(1, 2, 3))
    if match[4] is None:
        return core, (1,)
    parts = tuple((0, int(p), '') if p.isdigit() else (1, 0, p) for p in match[4].split('.'))
    return core, (0, parts)


current = key(sys.argv[1])
assert current, f'not a version: {sys.argv[1]}'
older = [(key(tag), tag.strip()) for tag in sys.stdin if key(tag) and key(tag) < current]
assert older, f'no release older than {sys.argv[1]}'
print(max(older)[1])
