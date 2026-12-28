#!/usr/bin/env python3
"""Checks one D-066 (b) repair row's rendered clip or empty twin.

usage: m2-15-repair-rows-check.py clip|twin DIR SEED

A played clip must carry the row's seed and no empty floor, and its twin the
same seed and an empty floor. Both must hold every file `eval matte` and
`plate capture` read, and the directory name must end in the seed.
Exit 0 when the row is complete, 1 with the reasons otherwise.
"""
import json
from pathlib import Path
import sys

FILES = ("clip.json", "clip.mov", "truth.jsonl", "matte", "reflection")


def problems(kind, path, seed):
    path = Path(path)
    missing = [f for f in FILES if not (path / f).exists()]
    if missing:
        return ["missing " + ", ".join(missing)]
    clip = json.loads((path / "clip.json").read_text())
    out = []
    if clip.get("format") != "notele-synth":
        out.append(f"format {clip.get('format')!r}")
    if clip.get("seed") != seed:
        out.append(f"seed {clip.get('seed')} != {seed}")
    if not isinstance(clip.get("frames"), int) or clip["frames"] <= 0:
        out.append(f"frames {clip.get('frames')!r}")
    empty = clip.get("empty_floor") is True
    if kind == "clip" and empty:
        out.append("played clip has an empty floor")
    if kind == "twin" and not empty:
        out.append("twin does not have an empty floor")
    if path.name.rsplit("-s", 1)[-1] != str(seed):
        out.append(f"name {path.name} does not end in -s{seed}")
    return out


def main(argv):
    if len(argv) != 4 or argv[1] not in ("clip", "twin"):
        print(__doc__, file=sys.stderr)
        return 64
    found = problems(argv[1], argv[2], int(argv[3]))
    print(argv[1], argv[2], "ok" if not found else "FAIL: " + "; ".join(found))
    return 1 if found else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
