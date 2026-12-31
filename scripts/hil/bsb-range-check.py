#!/usr/bin/env python3
"""scripts/hil/bsb-range-check.py: baseball deployment day, step 3 (card
MB-06p; docs/RUNBOOK.md "Baseball deployment day"; D-076 j, D-080).

Reads the `eval camera-motion` reports of the deployment day's clips and
says, for every row of the `SYN-BSB-OPCAM` ranges (docs/ACCEPTANCE.md §11.1),
whether the measured motion is inside, at the edge (within the measurement
margin) or outside, and which rows were not measured and why. When a clip
leaves a range it writes the draft of the DECISIONS entry that the runbook's
step 3 asks for (the new range, the sweep to re-run, where registration now
breaks down) and records that the zone stays off until that entry is on
`main`.

This tool never turns the zone on. In every outcome it writes `zone.json`
with `"zone": "off"` and the reasons: a range left (until its DECISIONS entry
lands), and always that steps 4 and 5 (the venue calibrated from these clips,
the zone offline on them) decide the go-live, which is Caleb's call on step
5's numbers.

Usage:
  python3 scripts/hil/bsb-range-check.py --out <dir> [--stand-in]
          [--tools <notele-tools>] <camera-motion.json | report dir>...

  --out       where range-check.txt, range-check.json, zone.json and (when a
              range is left) decisions-draft.md are written
  --stand-in  the reports are of the rehearsal's synthetic stand-in
              (scripts/hil/bsb-deploy-dryrun.sh): every line and the draft
              say "synthetic stand-in"; refused for a report labelled real
  --tools     a notele-tools binary: the draft then says whether this
              revision has the sweep and the registration report it names
              (read from the tool's usage text only; nothing is run)

Every report must be `notele-camera-motion/1`, and all of them carry one
label (`synthetic` or `real`): real and synthetic are never judged together.
A report whose range check contradicts itself (a `ranges_left` entry with no
`outside` row, an `inside_every_range` that disagrees) is refused, whole.

Exit: 0 no measured row outside its range; 1 a range left (the draft is
written; the zone stays off); 2 usage or input error.
"""

import json
import math
import os
import re
import subprocess
import sys
import time
from typing import NoReturn

SCHEMA = "notele-camera-motion/1"
VERDICTS = ("inside", "at_edge", "outside", "unmeasured")
REPORT = "camera-motion.json"


class InputError(Exception):
    pass


def usage(msg) -> NoReturn:
    sys.stderr.write("bsb-range-check: %s\n" % msg)
    sys.stderr.write(
        "usage: bsb-range-check.py --out <dir> [--stand-in] [--tools <notele-tools>] "
        "<camera-motion.json | report dir>...\n"
    )
    sys.exit(2)


def parse_args(argv):
    out = None
    stand_in = False
    tools = None
    inputs = []
    it = iter(argv)
    for a in it:
        if a == "--out":
            out = next(it, None)
            if not out:
                usage("--out needs a directory")
        elif a == "--stand-in":
            stand_in = True
        elif a == "--tools":
            tools = next(it, None)
            if not tools:
                usage("--tools needs a notele-tools binary")
        elif a in ("-h", "--help"):
            sys.stdout.write(__doc__)
            sys.exit(0)
        elif a.startswith("--"):
            usage("unknown argument '%s'" % a)
        else:
            inputs.append(a)
    if out is None:
        usage("--out is required")
    if not inputs:
        usage("name at least one camera-motion report")
    return out, stand_in, tools, inputs


def is_num(v):
    return isinstance(v, (int, float)) and not isinstance(v, bool) and math.isfinite(v)


def load_report(arg):
    path = os.path.join(arg, REPORT) if os.path.isdir(arg) else arg
    try:
        with open(path) as f:
            j = json.load(f)
    except OSError as e:
        raise InputError("%s: %s" % (path, e.strerror or e))
    except ValueError as e:
        raise InputError("%s: not JSON (%s)" % (path, e))
    if not isinstance(j, dict) or j.get("schema") != SCHEMA:
        raise InputError("%s: not a camera-motion report (schema %r, want %r)"
                         % (path, j.get("schema") if isinstance(j, dict) else None, SCHEMA))
    label = j.get("label")
    if label not in ("synthetic", "real"):
        raise InputError("%s: label %r (want synthetic or real)" % (path, label))
    rc = j.get("range_check")
    if not isinstance(rc, dict) or not isinstance(rc.get("rows"), list):
        raise InputError("%s: no range_check rows" % path)
    rows = []
    for r in rc["rows"]:
        if not isinstance(r, dict) or "verdict" not in r:
            continue  # informational rows (per-batter lists) carry no verdict
        key, v = r.get("key"), r.get("verdict")
        if not isinstance(key, str) or v not in VERDICTS:
            raise InputError("%s: range row %r has verdict %r" % (path, key, v))
        rng = r.get("range")
        if not (isinstance(rng, list) and len(rng) == 2 and all(is_num(x) for x in rng)):
            raise InputError("%s: range row %s has no numeric range" % (path, key))
        if v != "unmeasured" and not is_num(r.get("measured")):
            raise InputError("%s: range row %s is %s with no measured value" % (path, key, v))
        if v == "outside" and not is_num(r.get("outside_by")):
            raise InputError("%s: range row %s is outside with no outside_by" % (path, key))
        rows.append(r)
    if not rows:
        raise InputError("%s: the range check has no judged rows" % path)
    keys = [r["key"] for r in rows]
    if len(set(keys)) != len(keys):
        raise InputError("%s: a range row is listed twice" % path)
    outside = sorted(r["key"] for r in rows if r["verdict"] == "outside")
    left = rc.get("ranges_left")
    if not isinstance(left, list) or sorted(e.get("key") for e in left if isinstance(e, dict)) != outside \
            or len(left) != len(outside):
        raise InputError("%s: ranges_left %s does not match the rows judged outside %s"
                         % (path, json.dumps(left), outside))
    inside_all = rc.get("inside_every_range")
    if inside_all is not (not outside):
        raise InputError("%s: inside_every_range %r with %d row(s) outside"
                         % (path, inside_all, len(outside)))
    video = j.get("input") or path
    scale = j.get("scale") if isinstance(j.get("scale"), dict) else None
    return {
        "path": os.path.abspath(path),
        "clip": os.path.basename(str(video)),
        "input": str(video),
        "label": label,
        "model": (j.get("model") or {}).get("name"),
        "scale_source": scale.get("scale_source") if scale else None,
        "recovery_ok": (j.get("recovery") or {}).get("ok") if isinstance(j.get("recovery"), dict) else None,
        "rows": rows,
    }


def fmt(x):
    if not is_num(x):
        return "-"
    if x == 0:
        return "0"
    return "%.4g" % x


def sig2(x, up):
    """x rounded outward (up or down) to two significant figures."""
    if x == 0:
        return 0.0
    e = math.floor(math.log10(abs(x))) - 1
    q = 10.0 ** e
    v = (math.ceil(x / q) if up else math.floor(x / q)) * q
    return float("%.12g" % v)


def proposal(row):
    lo, hi = row["range"]
    m = row["measured"]
    margin = row.get("margin") if is_num(row.get("margin")) else 0.0
    if m > hi:
        return lo, sig2(m + margin, True)
    new_lo = sig2(m - margin, False)
    if lo >= 0 and new_lo < 0:
        new_lo = 0.0
    return new_lo, hi


def probe_tools(tools):
    """What this revision's notele-tools offers, from its usage text only."""
    def text(args):
        try:
            p = subprocess.run([tools] + args, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                               timeout=30, universal_newlines=True)
            return p.stdout
        except (OSError, subprocess.SubprocessError) as e:
            raise InputError("--tools %s: could not run it (%s)" % (tools, e))
    top = text([])
    ev = text(["eval"])
    return {
        "synth suite SYN-BSB": "SYN-BSB" in top,
        "eval reg": re.search(r"^\s*eval reg\b", ev, re.M) is not None,
    }


def commit():
    here = os.path.dirname(os.path.abspath(__file__))
    try:
        p = subprocess.run(["git", "-C", here, "rev-parse", "--short=12", "HEAD"],
                           stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
                           timeout=10, universal_newlines=True)
        return p.stdout.strip() or "unknown"
    except (OSError, subprocess.SubprocessError):
        return "unknown"


def draft(reports, left, tag, stand_in, built, rev, today):
    keys = sorted(left)
    lines = []
    if stand_in:
        lines += [
            "<!-- REHEARSAL DRAFT: SYNTHETIC STAND-IN (MB-06p stage 1). Not real-footage evidence:",
            "     never append this to docs/DECISIONS.md. On deployment day the same tool writes",
            "     the real draft from the real clips' reports. -->",
            "",
        ]
    else:
        lines += [
            "<!-- DRAFT for docs/DECISIONS.md (label: %s). Take the next free D-number on main," % tag,
            "     fill in every <...>, and land it before the zone goes live. -->",
            "",
        ]
    lines.append(
        "## D-0xx (draft; the next free number on main): the CF camera's measured motion leaves "
        "the `SYN-BSB-OPCAM` range%s of %s: the new range%s, the sweep re-run and where "
        "registration now breaks down (card MB-06, deployment day)"
        % ("s" if len(keys) > 1 else "", ", ".join("`%s`" % k for k in keys), "s" if len(keys) > 1 else "")
    )
    lines.append("")
    lines.append("- Date: %s. Label: **%s**%s. Revision: `%s`." % (
        today, tag, " (not real-footage evidence)" if tag != "real" else "", rev))
    lines.append("- Measured by `notele-tools eval camera-motion` (docs/RUNBOOK.md \"Baseball deployment day\" "
                 "step 2), judged by `scripts/hil/bsb-range-check.py` (step 3; D-076 j: outside = beyond the "
                 "range by more than the measurement margin):")
    lines.append("")
    lines.append("  | Range row | Clip | Measured | Range | Beyond by | Margin |")
    lines.append("  |---|---|---|---|---|---|")
    for k in keys:
        for rep, row in left[k]:
            unit = row.get("unit") or ""
            lines.append("  | `%s` | %s | %s %s | %s to %s | %s | %s |" % (
                k, rep["clip"], fmt(row["measured"]), unit, fmt(row["range"][0]),
                fmt(row["range"][1]), fmt(row["outside_by"]), fmt(row.get("margin"))))
    lines.append("")
    lines.append("- Decisions (fill in):")
    for k in keys:
        rows = [row for _, row in left[k]]
        lo = min(proposal(r)[0] for r in rows)
        hi = max(proposal(r)[1] for r in rows)
        lines.append("  - **`%s`: %s to %s** (was %s to %s; proposed: the measured value and its margin, "
                     "rounded outward to two figures; <keep or change, and why>). Set it in "
                     "`data/motion/cf-operated.toml`, the ACCEPTANCE §11.1 table row and the table restated in "
                     "`crates/tools/src/synth/motion/tests.rs` together (that test pins the model file to the "
                     "table)." % (
                         k, fmt(lo), fmt(hi), fmt(rows[0]["range"][0]), fmt(rows[0]["range"][1])))
    sweep = "`notele-tools synth suite SYN-BSB --part opcam` (MB-03a)"
    reg = "`notele-tools eval reg` (MB-04r)"
    if built is None:
        state = "check that this revision has them before running"
    else:
        missing = [n for n, ok in (("synth suite SYN-BSB", built["synth suite SYN-BSB"]),
                                   ("eval reg", built["eval reg"])) if not ok]
        state = ("both are in this revision's notele-tools" if not missing else
                 "NOT YET BUILT on `%s`: %s (the draft waits for them)" % (rev, ", ".join(missing)))
    lines.append("  - The sweep re-run on the new range: %s, then %s (%s). Result: <per axis, the sweep "
                 "level where accepted frames fall below 50 %% and 10 %%, and the reason>." % (sweep, reg, state))
    lines.append("  - Until this entry is on `main`, the zone does not go live (RUNBOOK step 3). The zone's "
                 "go-live is then still decided on steps 4 and 5 (the venue calibrated from these clips, the "
                 "zone offline on them).")
    lines.append("- Not changed: every other range and threshold; <anything else>.")
    lines.append("- Evidence: the reports below (label %s):" % tag)
    for rep in reports:
        lines.append("  - `%s` (clip `%s`)" % (rep["path"], rep["clip"]))
    return "\n".join(lines) + "\n"


def main(argv):
    out, stand_in, tools, inputs = parse_args(argv)
    try:
        reports = [load_report(a) for a in inputs]
        names = [r["clip"] for r in reports]
        for r in reports:
            if names.count(r["clip"]) > 1:  # synth clip dirs all hold clip.mov
                r["clip"] = os.path.join(os.path.basename(os.path.dirname(r["input"])), r["clip"])
        if len(set(r["input"] for r in reports)) != len(reports):
            raise InputError("one clip's report is named twice")
        labels = sorted(set(r["label"] for r in reports))
        if len(labels) != 1:
            raise InputError("reports carry labels %s: real and synthetic are never judged together" % labels)
        label = labels[0]
        if stand_in and label != "synthetic":
            raise InputError("--stand-in with a report labelled %s: the stand-in is synthetic" % label)
        built = probe_tools(tools) if tools else None
    except InputError as e:
        sys.stderr.write("bsb-range-check: %s\n" % e)
        return 2
    tag = "synthetic stand-in" if stand_in else label
    rev = commit()
    today = time.strftime("%Y-%m-%d")
    os.makedirs(out, exist_ok=True)

    txt = []
    say = txt.append
    say("bsb-range-check [%s]: %d report(s), model %s" % (
        tag, len(reports), ", ".join(sorted(set(str(r["model"]) for r in reports)))))
    if label == "synthetic":
        say("  every result below is synthetic%s, never real-footage evidence" % (
            " (the rehearsal's stand-in)" if stand_in else ""))
    left = {}
    unmeasured = {}
    per_clip = []
    for rep in reports:
        rows = rep["rows"]
        by = {v: [r for r in rows if r["verdict"] == v] for v in VERDICTS}
        for r in by["outside"]:
            left.setdefault(r["key"], []).append((rep, r))
        for r in by["unmeasured"]:
            unmeasured.setdefault(r["key"], r.get("reason") or "no reason given")
        head = "  %s [%s]: " % (rep["clip"], tag)
        if by["outside"]:
            say(head + "LEFT %d range(s): %s" % (len(by["outside"]), ", ".join(r["key"] for r in by["outside"])))
        else:
            say(head + "inside every measured range")
        say("    %d inside, %d at the edge, %d outside, %d not measured; scale: %s" % (
            len(by["inside"]), len(by["at_edge"]), len(by["outside"]), len(by["unmeasured"]),
            rep["scale_source"] or "none (ft rows not measured)"))
        for r in by["outside"] + by["at_edge"]:
            say("    %-30s %-8s measured %s %s, range %s to %s, margin %s%s" % (
                r["key"], r["verdict"], fmt(r["measured"]), r.get("unit") or "", fmt(r["range"][0]),
                fmt(r["range"][1]), fmt(r.get("margin")),
                ", beyond by %s" % fmt(r["outside_by"]) if r["verdict"] == "outside" else
                " (within the measurement margin: not a range left, D-076 j)"))
        per_clip.append({
            "clip": rep["clip"], "report": rep["path"], "label": rep["label"],
            "scale_source": rep["scale_source"], "recovery_ok": rep["recovery_ok"],
            "outside": [r["key"] for r in by["outside"]],
            "at_edge": [r["key"] for r in by["at_edge"]],
            "unmeasured": [r["key"] for r in by["unmeasured"]],
            "inside": [r["key"] for r in by["inside"]],
        })
    if unmeasured:
        say("  not measured (no verdict; these rows are not checked by this step):")
        for k in sorted(unmeasured):
            say("    %-30s %s" % (k, unmeasured[k]))

    zone_why = []
    draft_path = None
    if left:
        draft_path = os.path.join(out, "decisions-draft.md")
        with open(draft_path, "w") as f:
            f.write(draft(reports, left, tag, stand_in, built, rev, today))
        zone_why.append("range(s) left: %s; the zone does not go live until their DECISIONS entry "
                        "(draft: %s) is on main" % (", ".join(sorted(left)), draft_path))
    ft_unmeasured = sorted(k for k in unmeasured if not k.startswith("lighting."))
    if ft_unmeasured:
        zone_why.append("rows not measured without a scale: %s (re-run eval camera-motion with "
                        "--frame-width-ft once a scale exists, at the latest from step 4's calibration)"
                        % ", ".join(ft_unmeasured))
    zone_why.append("steps 4 and 5 (the venue calibrated from these clips, the zone offline on them) decide "
                    "the go-live, Caleb's call on step 5's numbers; this tool never turns the zone on")
    zone = {"zone": "off", "label": tag, "why": zone_why, "reports": [r["path"] for r in reports]}
    with open(os.path.join(out, "zone.json"), "w") as f:
        f.write(json.dumps(zone, indent=2) + "\n")

    if left:
        say("bsb-range-check [%s]: RANGE LEFT (%s): DECISIONS-entry draft written to %s; zone: OFF until "
            "that entry is on main" % (tag, ", ".join(sorted(left)), draft_path))
    else:
        say("bsb-range-check [%s]: no measured row outside its range; zone: OFF (go-live waits on steps 4 "
            "and 5)" % tag)
    result = {
        "tool": "bsb-range-check", "label": tag, "revision": rev, "date": today,
        "ranges_left": sorted(left), "draft": draft_path, "zone": "off", "clips": per_clip,
        "unmeasured": unmeasured, "tools_built": built,
    }
    with open(os.path.join(out, "range-check.json"), "w") as f:
        f.write(json.dumps(result, indent=2, sort_keys=True) + "\n")
    text = "\n".join(txt) + "\n"
    with open(os.path.join(out, "range-check.txt"), "w") as f:
        f.write(text)
    sys.stdout.write(text)
    return 1 if left else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
