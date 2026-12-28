#!/usr/bin/env python3
"""File/provenance helpers for plate-synth-proof.sh; no geometry or keying.

Python standard library only (3.9+). TOML is emitted by hand for this proof's
known core-writer venue and committed graphics; the Rust tools strictly parse
and verify it before capture/evaluation. This is not a general TOML codec.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import sys
import tempfile


def check_output(output, repo):
    output, repo = Path(output).resolve(), Path(repo).resolve()
    if output.is_relative_to(repo):
        raise ValueError("proof output must be outside the repository")
    if any((p / "MANIFEST.json").exists() for p in (output, *output.parents)):
        raise ValueError("proof output must not be inside an input suite")


def check_space(output):
    stat = os.statvfs(output)
    if stat.f_bavail * stat.f_frsize < 40 * 1024 ** 3:
        raise ValueError("render refused: keep at least 40 GiB free")


def atomic(path, text):
    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    name = None
    try:
        with tempfile.NamedTemporaryFile(mode="w", encoding="utf-8", dir=path.parent,
                                         prefix="." + path.name + "-", delete=False) as out:
            name = out.name
            out.write(text)
            out.flush()
            os.fsync(out.fileno())
        os.replace(name, path)
        name = None
    finally:
        if name is not None:
            os.unlink(name)


def bind(venue, preset):
    venue, preset = Path(venue), Path(preset)
    text = venue.read_text(encoding="utf-8")
    if not text.startswith('format = "notele-venue"\nschema_version = '):
        raise ValueError("expected the calibration tool's deterministic venue header")
    relative = os.path.relpath(preset.resolve(strict=True), venue.parent.resolve(strict=True))
    relative = relative.replace(os.sep, "/")
    digest = hashlib.sha256(preset.read_bytes()).hexdigest()
    section = '\n[keyer]\npreset = {}\nsha256 = {}\n'.format(
        json.dumps(relative), json.dumps(digest))
    if re.search(r"(?m)^\[keyer\]$", text):
        if section not in text:
            raise ValueError("existing proof preset binding differs; use a fresh proof directory")
        return
    if '\nschema_version = 1\n' in text:
        text = text.replace('\nschema_version = 1\n', '\nschema_version = 2\n', 1)
    elif '\nschema_version = 2\n' not in text:
        raise ValueError("unsupported venue schema_version")
    atomic(venue, text + section)


def graphics(source, target, graphic_id):
    text = Path(source).read_text(encoding="utf-8")
    if graphic_id == "all":
        atomic(target, text)
        return
    header, *blocks = text.split("[[graphic]]")
    chosen = []
    for block in blocks:
        match = re.search(r"(?m)^id = ([0-9]+)$", block)
        if match is None:
            raise ValueError("expected literal graphic id in committed proof graphics")
        if match.group(1) == graphic_id:
            chosen.append("[[graphic]]" + block)
    if len(chosen) != 1:
        raise ValueError("proof graphic id must occur exactly once")
    atomic(target, header + chosen[0])


def rows(directory):
    with (Path(directory) / "truth.jsonl").open(encoding="utf-8") as source:
        result = [json.loads(line) for line in source if line.strip()]
    if not result:
        raise ValueError("empty synthetic truth")
    return result


def views(empty, played, reference):
    # Compare recorded core-model inputs, never reconstruct a projection here.
    a, b, c = rows(empty), rows(played), rows(reference)
    if len(a) != len(b) or len(c) < len(a):
        raise ValueError("played/empty frame counts differ or reference is shorter")
    metas = [json.loads((Path(d) / "clip.json").read_text(encoding="utf-8"))
             for d in (empty, played, reference)]
    for key in ("optics", "field"):
        if metas[0].get(key) is None or not all(m[key] == metas[0][key] for m in metas[1:]):
            raise ValueError("played/empty/calibration {} differs".format(key))
    for n, (left, right, original) in enumerate(zip(a, b, c)):
        for key in ("frame", "mount", "ptz", "distortion", "centre"):
            if key not in left or left[key] != right[key] or left[key] != original[key]:
                raise ValueError("truth view differs at frame {} key {}".format(n, key))
    print("truth views equal: empty, played and calibration reference; {} frames".format(len(a)))


def table(files):
    print("shot/gloss | frames | footprint px | raw P % | raw H % | incl-reflection holes % | reflection holes % (reported (ungated, provisional, D-050)) | output P % | output H % | suppressed frames | available footprint | raw/output P/H and support gate")
    failed = False
    for file in files:
        value = json.loads(Path(file).read_text(encoding="utf-8"))
        if value["plate_draw_view"] != "venue-fixed" or any(value["integrity"].values()):
            raise ValueError("{}: not an integrity-clean venue-fixed result".format(file))
        total = value["total"]
        if total["occluder_px"] <= 0:
            raise ValueError("{}: no players cross this graphic footprint".format(file))
        p, h = total["occluder_painted"], total["field_holes"]
        output = total.get("output")
        if not isinstance(output, dict):
            raise ValueError("{}: missing effective-output accounting; historical raw-only result is not reset proof".format(file))
        op, oh = output["occluder_painted"], output["field_holes"]
        r = total["reflection"]["as_occluder_of_reflection"]
        passed = (p <= 0.005 and h <= 0.02 and op <= 0.005 and oh <= 0.02
                  and output["ordinary_floor_fraction"] >= 0.10)
        failed |= not passed
        print("{} | {} | {} | {:.6f} | {:.6f} | {:.6f} | {:.6f} | {:.6f} | {:.6f} | {} | {:.6f} | {}".format(
            Path(file).stem, total["frames"], total["footprint_px"], 100 * p, 100 * h,
            100 * total["field_holes_incl_reflections"], 100 * r,
            100 * op, 100 * oh, output["suppressed_frames"], output["available_footprint_fraction"],
            "PASS" if passed else "FAIL"))
        for clip in value["clips"]:
            print("  PlateStats {}: {}".format(clip["id"], json.dumps(clip["plate_stats"], sort_keys=True)))
    return int(failed)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    p = commands.add_parser("check-output")
    p.add_argument("output")
    p.add_argument("repo")
    p = commands.add_parser("check-space")
    p.add_argument("output")
    p = commands.add_parser("bind")
    p.add_argument("venue")
    p.add_argument("preset")
    p = commands.add_parser("graphics")
    p.add_argument("source")
    p.add_argument("target")
    p.add_argument("graphic_id")
    p = commands.add_parser("views")
    p.add_argument("empty")
    p.add_argument("played")
    p.add_argument("reference")
    p = commands.add_parser("table")
    p.add_argument("files", nargs="+")
    args = parser.parse_args()
    if args.command == "check-output":
        check_output(args.output, args.repo)
    elif args.command == "check-space":
        check_space(args.output)
    elif args.command == "bind":
        bind(args.venue, args.preset)
    elif args.command == "graphics":
        graphics(args.source, args.target, args.graphic_id)
    elif args.command == "views":
        views(args.empty, args.played, args.reference)
    else:
        return table(args.files)
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main())
    except (OSError, ValueError, KeyError, TypeError) as error:
        print("plate proof: {}".format(error), file=sys.stderr)
        sys.exit(2)
