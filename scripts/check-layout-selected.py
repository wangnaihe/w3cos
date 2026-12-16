#!/usr/bin/env python3
"""Validate caller-selected layout route evidence within named test phases."""

import argparse
from pathlib import Path
import re
import sys


PHASE = re.compile(r"\[layout-gate\] (begin|end) ([a-z][a-z0-9-]*)")
SELECTED = re.compile(r"\[layout-selected\] engine=(ng|legacy) reason=([a-z]+)")


def check(lines, phases, engine, reason):
    if not phases or len(set(phases)) != len(phases):
        raise ValueError("expected phases must be nonempty and unique")
    seen = []
    active = None
    counts = {}
    for raw in lines:
        line = raw.strip()
        if line.startswith("[layout-gate]"):
            match = PHASE.fullmatch(line)
            if not match:
                raise ValueError(f"malformed phase marker: {line}")
            marker, phase = match.groups()
            if marker == "begin":
                if active or len(seen) >= len(phases) or phase != phases[len(seen)]:
                    raise ValueError(f"unexpected phase: {phase}")
                active = phase
                counts[phase] = 0
            elif phase != active or counts.get(phase, 0) == 0:
                raise ValueError(f"phase not closed or missing selected layout: {phase}")
            else:
                seen.append(phase)
                active = None
        elif line.startswith("[layout-selected]"):
            match = SELECTED.fullmatch(line)
            if not active or not match or match.groups() != (engine, reason):
                raise ValueError(f"unexpected selected layout in {active}: {line}")
            counts[active] += 1
    if active or seen != phases:
        raise ValueError(f"incomplete layout evidence: expected {phases}, saw {seen}")
    return counts


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--phase", action="append", required=True)
    parser.add_argument("--engine", choices=("ng", "legacy"), required=True)
    parser.add_argument("--reason", choices=("default", "forced", "fallback", "verify"), required=True)
    parser.add_argument("log", type=Path)
    args = parser.parse_args()
    try:
        with args.log.open() as stream:
            counts = check(stream, args.phase, args.engine, args.reason)
    except (OSError, ValueError) as error:
        print(f"layout route gate: {error}", file=sys.stderr)
        return 1
    print(f"selected {args.engine}/{args.reason}: {counts}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
