#!/usr/bin/env python3
"""scripts/hil/bsb-deploy-dryrun-lib.py: the helpers that
scripts/hil/bsb-deploy-dryrun.sh calls (card MB-06p, D-080). Standard library
only, Python 3.6 or later. Not an operator command: the dry run calls it.

  standin <dir>
      Checks MB-06a's stand-in (`synth motion --stand-in`): MANIFEST.json of
      kind `stand-in`, labelled synthetic, at least one clip inside every
      range and one made outside a stated range, each clip's clip.mov,
      clip.json and truth.jsonl present at the manifest's byte sizes. Prints
      one line per clip: <path> TAB <intended_outside or -> TAB <frames>.
      Exit 0, or 3 with a NOT RUN line.
  sha256 <file>...
      Prints "<hex>  <file>" per file.
  handoff <camera dir> <incoming dir>
      Every file under the camera dir has a byte-identical copy at the same
      relative path under incoming (SHA-256). Exit 0 or 1.
  sidecar <clip.mov> <camera file>
      The ingest's <clip>.ingest.json names the camera file's SHA-256 as its
      source and the clip's frame count. Exit 0 or 1.
  manifest <dir> (<ingest stdout file> <shot content>)...
      Writes <dir>/MANIFEST.md and <dir>/SHA256SUMS from the lines `ingest`
      printed, with the <...> columns filled for the stand-in (camera cam1,
      lighting day, the shot content given). Exit 0 or 2.
  expect <range-check.json> (<clip name>=<intended_outside or ->)...
      The range check left exactly the ranges each clip was made to leave,
      wrote the draft exactly when one was left, and kept the zone off.
      Exit 0 or 1.
  summary <out.json> <key>=<value>...
      Writes the rehearsal's summary (values that parse as JSON are kept as
      JSON, others as strings).
  truthcheck <camera truth report> <stand-in clip's own report> <out.json>
      Developer evidence (D-080 g): every range verdict as in the stand-in
      clip's own report; every range row with a measured verdict has a
      judged, ok recovery row; per-frame rows above their bound are a
      FINDING up to 2x the bound and a FAIL above it. Exit 0 or 1.
"""

import hashlib
import json
import math
import os
import sys
from typing import NoReturn


def die(code, msg) -> NoReturn:
    sys.stderr.write(msg + "\n")
    sys.exit(code)


def sha256(path):
    h = hashlib.sha256()
    with open(path, "rb") as f:
        while True:
            b = f.read(1 << 22)
            if not b:
                break
            h.update(b)
    return h.hexdigest()


def cmd_standin(args):
    if len(args) != 1:
        die(2, "standin: name the stand-in directory")
    d = args[0]
    man = os.path.join(d, "MANIFEST.json")
    try:
        with open(man) as f:
            m = json.load(f)
    except OSError:
        die(3, "NOT RUN: no stand-in at %s (no MANIFEST.json). MB-06a makes it: cargo run -p notele-tools "
               "--release -- synth motion --model cf-operated --stand-in --seed 1 --out \"$NOTELE_DATA/synth/"
               "opcam-standin\" (docs/PLAN.md MB-06a)" % d)
    except ValueError as e:
        die(3, "NOT RUN: %s is not JSON (%s)" % (man, e))
    if m.get("kind") != "stand-in" or m.get("label") != "synthetic":
        die(3, "NOT RUN: %s is not a synth motion stand-in (kind %r, label %r; want stand-in, synthetic)"
               % (man, m.get("kind"), m.get("label")))
    clips = m.get("clips")
    if not isinstance(clips, list) or not clips:
        die(3, "NOT RUN: %s lists no clips" % man)
    lines = []
    inside = outside = 0
    for c in clips:
        p = c.get("path")
        if not isinstance(p, str) or not p or "/" in p or p.startswith("."):
            die(3, "NOT RUN: %s: a clip path %r is not a plain directory name" % (man, p))
        if c.get("label") != "synthetic":
            die(3, "NOT RUN: %s: clip %s is labelled %r, not synthetic" % (man, p, c.get("label")))
        sizes = {f.get("path"): f.get("bytes") for f in c.get("files") or [] if isinstance(f, dict)}
        for need in ("clip.mov", "clip.json", "truth.jsonl"):
            fp = os.path.join(d, p, need)
            if not os.path.isfile(fp):
                die(3, "NOT RUN: stand-in clip %s has no %s (%s)" % (p, need, fp))
            want = sizes.get(need)
            if isinstance(want, int) and os.path.getsize(fp) != want:
                die(3, "NOT RUN: stand-in %s is %d bytes, its MANIFEST says %d: regenerate the stand-in"
                       % (fp, os.path.getsize(fp), want))
        io = c.get("intended_outside")
        if io:
            outside += 1
        else:
            inside += 1
        frames = c.get("frames")
        lines.append("%s\t%s\t%s" % (p, io or "-", frames if isinstance(frames, int) else "-"))
    if not inside or not outside:
        die(3, "NOT RUN: %s needs a clip inside every range and one made outside a stated range "
               "(has %d inside, %d outside)" % (man, inside, outside))
    sys.stdout.write("\n".join(lines) + "\n")


def cmd_sha256(args):
    for p in args:
        sys.stdout.write("%s  %s\n" % (sha256(p), p))


def cmd_handoff(args):
    if len(args) != 2:
        die(2, "handoff: name the camera directory and the incoming directory")
    src, dst = args
    n = 0
    bad = []
    for root, _dirs, files in os.walk(src):
        for name in sorted(files):
            a = os.path.join(root, name)
            rel = os.path.relpath(a, src)
            b = os.path.join(dst, rel)
            if not os.path.isfile(b):
                bad.append("%s: missing from the hand-off copy" % rel)
            elif sha256(a) != sha256(b):
                bad.append("%s: the copy differs from the camera's file" % rel)
            n += 1
    if bad or n == 0:
        for x in bad or ["no camera files under %s" % src]:
            print("  hand-off FAIL: %s" % x)
        sys.exit(1)
    print("  hand-off: %d camera file(s) copied with their folders, each byte-identical (SHA-256)" % n)


def cmd_sidecar(args):
    if len(args) != 2:
        die(2, "sidecar: name the ingested clip and the camera file")
    clip, cam = args
    side = clip + ".ingest.json"
    try:
        with open(side) as f:
            s = json.load(f)
    except (OSError, ValueError) as e:
        print("  sidecar FAIL: %s: %s" % (side, e))
        sys.exit(1)
    want = sha256(cam)
    got = (s.get("input") or {}).get("sha256") if isinstance(s.get("input"), dict) else None
    if got != want:
        print("  sidecar FAIL: %s names source sha256 %s, the camera file's is %s" % (side, got, want))
        sys.exit(1)
    clip_sha = sha256(clip)
    if s.get("sha256") != clip_sha:
        print("  sidecar FAIL: %s gives the clip's sha256 as %s, the clip's is %s" % (side, s.get("sha256"), clip_sha))
        sys.exit(1)
    print("  sidecar: %s names the camera file %s by its SHA-256 (%s...) and the clip by its own" % (
        os.path.basename(side), os.path.basename(cam), want[:16]))


def cmd_manifest(args):
    if len(args) < 3 or (len(args) - 1) % 2:
        die(2, "manifest: <dir> (<ingest stdout file> <shot content>)...")
    out = args[0]
    pairs = list(zip(args[1::2], args[2::2]))
    header = ("| File | Source | Camera | Lens | Format | Frames | Duration | Lighting | Shot content "
              "| Annotated frames | Added |")
    sep = "|---|---|---|---|---|---|---|---|---|---|---|"
    rows = []
    sums = []
    for log, shot in pairs:
        with open(log) as f:
            lines = f.read().splitlines()
        sum_line = row = None
        for i, line in enumerate(lines):
            if line.startswith("add to testdata/real/SHA256SUMS:") and i + 1 < len(lines):
                sum_line = lines[i + 1]
            if line.startswith("add to testdata/real/MANIFEST.md") and i + 1 < len(lines):
                row = lines[i + 1]
        if not sum_line or not row:
            die(2, "manifest: %s has no SHA256SUMS line or MANIFEST row (did the ingest finish?)" % log)
        if "|" in shot or "<" in shot or ">" in shot:
            die(2, "manifest: shot content may not hold |, < or >")
        filled = (row.replace("<camera id>", "cam1")
                     .replace("<lens>", "long zoom (synthetic stand-in camera, no real lens)")
                     .replace("<day/night/shadow/mixed/indoor>", "day")
                     .replace("<shot content>", shot))
        if "<" in filled:
            die(2, "manifest: %s: a <...> column is left in the row: %s" % (log, filled))
        rows.append(filled)
        sums.append(sum_line)
    os.makedirs(out, exist_ok=True)
    with open(os.path.join(out, "MANIFEST.md"), "w") as f:
        f.write("# Rehearsal footage manifest: SYNTHETIC STAND-IN (MB-06p stage 1)\n\n"
                "Written by scripts/hil/bsb-deploy-dryrun.sh for a scratch footage directory. Every clip "
                "below is the MB-06a stand-in passed through a simulated camera file and `ingest`: "
                "synthetic, never real footage, never committed.\n\n## Clips\n\n")
        f.write(header + "\n" + sep + "\n" + "\n".join(rows) + "\n")
    with open(os.path.join(out, "SHA256SUMS"), "w") as f:
        f.write("\n".join(sums) + "\n")
    print("  manifest: %d row(s) and checksum line(s) written to %s" % (len(rows), out))


def cmd_expect(args):
    if len(args) < 2:
        die(2, "expect: <range-check.json> (<clip name>=<intended_outside or ->)...")
    with open(args[0]) as f:
        rc = json.load(f)
    want = {}
    for a in args[1:]:
        name, _, io = a.partition("=")
        want[name] = set() if io in ("", "-") else set(io.split(","))
    got = {c["clip"]: set(c["outside"]) for c in rc.get("clips", [])}
    fails = []
    if set(got) != set(want):
        fails.append("clips %s, expected %s" % (sorted(got), sorted(want)))
    for name in sorted(want):
        if name not in got:
            continue
        if got[name] != want[name]:
            fails.append("%s left %s, made to leave %s" % (
                name, sorted(got[name]) or "none", sorted(want[name]) or "none"))
        else:
            print("  expect: %s left %s, as the stand-in was made" % (
                name, ", ".join(sorted(got[name])) if got[name] else "no range"))
    any_left = any(want.values())
    if any_left != bool(rc.get("draft")):
        fails.append("draft %r with %s range left" % (rc.get("draft"), "a" if any_left else "no"))
    elif rc.get("draft") and not os.path.isfile(rc["draft"]):
        fails.append("the draft %s is missing" % rc["draft"])
    if rc.get("zone") != "off":
        fails.append("zone %r, must be off" % rc.get("zone"))
    zj = os.path.join(os.path.dirname(args[0]), "zone.json")
    try:
        with open(zj) as f:
            if json.load(f).get("zone") != "off":
                fails.append("%s does not say zone off" % zj)
    except (OSError, ValueError) as e:
        fails.append("%s: %s" % (zj, e))
    if not rc.get("label", "").startswith("synthetic"):
        fails.append("label %r, must be synthetic stand-in" % rc.get("label"))
    if fails:
        for x in fails:
            print("  expect FAIL: %s" % x)
        sys.exit(1)
    print("  expect: the draft %s, zone off" % ("written (%s)" % rc["draft"] if rc.get("draft") else "not written"))


def cmd_summary(args):
    if not args:
        die(2, "summary: <out.json> <key>=<value>...")
    out = {}
    for a in args[1:]:
        k, _, v = a.partition("=")
        try:
            out[k] = json.loads(v)
        except ValueError:
            out[k] = v
    with open(args[0], "w") as f:
        f.write(json.dumps(out, indent=2, sort_keys=True) + "\n")


MEASURED_VERDICTS = ("inside", "at_edge", "outside")
# D-080 (g): a per-frame trajectory row above its D-076 (h) bound is a FINDING up to this many times the
# bound and a FAIL above it (exactly at the ceiling still passes).
PER_FRAME_CEILING = 2.0


def is_num(x):
    return isinstance(x, (int, float)) and not isinstance(x, bool) and math.isfinite(x)


def stat_key(name):
    """`zoom.frame_width_ft (every batter's framing)` -> `zoom.frame_width_ft`."""
    return name.split(" (", 1)[0].strip()


def cmd_truthcheck(args):
    """The camera path did not change what is measured: <camera truth report> <stand-in's own report> <out.json>.

    FAIL when recovery did not run; the recovery table is empty; a range row with a measured verdict
    (inside, at_edge, outside) has no judged recovery row, or a judged one that is not ok; a per-frame row
    the stand-in's own report judges is missing from the camera report or unjudged in it; a per-frame row
    has a non-numeric or negative measured value or a non-positive bound, or is above PER_FRAME_CEILING
    times its bound; or the two reports judge different range rows or give a row different verdicts. A
    per-frame row between its bound and the ceiling is a FINDING (D-080 g). `ran`, `judged` and `ok` count
    only when they are JSON true; any other value is not run, not judged, not ok. A per-frame `judged` in the
    stand-in's own report that is not a boolean is a FAIL: a malformed reference must not relax the check."""
    if len(args) != 3:
        die(2, "truthcheck: <report of the ingested clip beside the truth> <the stand-in clip's own report> <out.json>")
    try:
        cam, direct = (json.load(open(p)) for p in args[:2])
    except (OSError, ValueError) as e:
        die(2, "truthcheck: %s" % e)
    if not isinstance(cam, dict) or not isinstance(direct, dict):
        die(2, "truthcheck: a report is not a JSON object")
    fails = []
    findings = []
    rec = cam.get("recovery")
    rec = rec if isinstance(rec, dict) else {}
    drec = direct.get("recovery")
    drec = drec if isinstance(drec, dict) else {}
    if rec.get("ran") is not True:
        fails.append("recovery did not run beside the truth")
    rows = [r for r in rec.get("rows") or [] if isinstance(r, dict)]
    if not rows:
        fails.append("the recovery table is empty: nothing was compared with the truth")
    drows = {r.get("parameter"): r for r in drec.get("rows") or [] if isinstance(r, dict)}
    by_stat = {}
    for r in rows:
        k = r.get("parameter")
        if not isinstance(k, str) or not k:
            fails.append("a recovery row has no parameter name: %s" % json.dumps(r, sort_keys=True))
            continue
        if k.startswith("per_frame."):
            if r.get("judged") is not True:
                if (drows.get(k) or {}).get("judged") is True:
                    fails.append("%s is not judged through the camera file, but is on the stand-in clip itself" % k)
                continue
            m, b = r.get("measured"), r.get("bound")
            if not (is_num(m) and m >= 0 and is_num(b) and b > 0):
                fails.append("%s cannot be judged: measured %s, bound %s (a non-negative RMS and a positive "
                             "bound expected)" % (
                    k, json.dumps(m), json.dumps(b)))
                continue
            dm = (drows.get(k) or {}).get("measured")
            own = ("%.4f" % dm) if is_num(dm) else "not reported"
            ceiling = PER_FRAME_CEILING * b
            if m > ceiling:
                fails.append("%s %.4f through the camera file and ingest (%s on the stand-in clip itself), above the "
                             "%.4g ceiling: %g times the %.4g bound D-076 (h) sets for uncompressed renders (D-080 g)" % (
                                 k, m, own, ceiling, PER_FRAME_CEILING, b))
            elif m > b:
                findings.append("%s %.4f through the camera file and ingest (%s on the stand-in clip itself), above "
                                "the %.4g bound D-076 (h) sets for uncompressed renders, within the %.4g ceiling "
                                "(D-080 g)" % (k, m, own, b, ceiling))
            continue
        by_stat.setdefault(stat_key(k), []).append(r)
        if r.get("judged") is True and r.get("ok") is not True:
            fails.append("recovery of %s: measured %s, generated %s, bound %s" % (
                k, r.get("measured"), r.get("generated"), r.get("bound")))

    present = {r.get("parameter") for r in rows}
    for k in sorted(k for k in drows if isinstance(k, str) and k.startswith("per_frame.")):
        dj = drows[k].get("judged")
        if not isinstance(dj, bool):
            fails.append("%s in the stand-in clip's own report has judged %s, not true or false: the reference "
                         "is unreadable" % (k, json.dumps(dj)))
        elif dj and k not in present:
            fails.append("%s is judged on the stand-in clip itself but missing from the camera report: its "
                         "per-frame accuracy was not compared with the truth" % k)

    def verdicts(j):
        return {r["key"]: r["verdict"] for r in (j.get("range_check") or {}).get("rows") or []
                if isinstance(r, dict) and isinstance(r.get("key"), str) and "verdict" in r}
    cv, dv = verdicts(cam), verdicts(direct)
    judged_stats = 0
    for key in sorted(k for k, v in cv.items() if v in MEASURED_VERDICTS):
        cands = by_stat.get(stat_key(key), [])
        if not cands:
            fails.append("range row %s (%s) has no recovery row: its statistic was not compared with the truth" % (
                key, cv[key]))
        elif not any(c.get("judged") is True for c in cands):
            fails.append("range row %s (%s): its recovery row is not judged" % (key, cv[key]))
        elif all(c.get("ok") is True for c in cands if c.get("judged") is True):
            judged_stats += 1
    if not cv or set(cv) != set(dv):
        fails.append("the two reports judge different range rows")
    changed = sorted(k for k in cv if k in dv and cv[k] != dv[k])
    for k in changed:
        fails.append("range row %s is %s through the camera file, %s on the stand-in clip itself" % (k, cv[k], dv[k]))
    for x in fails:
        print("  truth check FAIL: %s" % x)
    for x in findings:
        print("  truth check FINDING: %s" % x)
    if not fails:
        print("  truth check: every range verdict as on the stand-in clip itself (%d rows); every statistic the "
              "range check judges recovered within its bound (%d statistics)%s" % (
                  len(cv), judged_stats, "" if not findings else "; per-frame accuracy: see FINDING"))
    with open(args[2], "w") as f:
        json.dump({"ok": not fails, "fails": fails, "findings": findings, "rows_compared": len(cv),
                   "statistics_recovered": judged_stats, "per_frame_ceiling_x_bound": PER_FRAME_CEILING}, f, indent=2)
    sys.exit(1 if fails else 0)


CMDS = {
    "standin": cmd_standin, "sha256": cmd_sha256, "handoff": cmd_handoff, "sidecar": cmd_sidecar,
    "manifest": cmd_manifest, "expect": cmd_expect, "summary": cmd_summary, "truthcheck": cmd_truthcheck,
}

if __name__ == "__main__":
    if len(sys.argv) < 2 or sys.argv[1] not in CMDS:
        die(2, "bsb-deploy-dryrun-lib: one of %s" % ", ".join(sorted(CMDS)))
    CMDS[sys.argv[1]](sys.argv[2:])
