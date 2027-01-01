#!/usr/bin/env python3
"""scripts/hil/bsb-deploy-dryrun-selftest.py: checks the baseball
deployment-day rehearsal's own logic (card MB-06p, D-080) on any host, in
seconds, with no footage and no build:

  A. scripts/hil/bsb-range-check.py on hand-made camera-motion reports: the
     inside clip leaves no range (exit 0, no draft); a clip outside a range
     leaves exactly it (exit 1, the DECISIONS-entry draft names it, its
     measured value, the proposed range and the sweep; zone.json says off);
     at the edge is not a range left (D-076 j); unmeasured rows are listed
     with their reason, never judged; the stand-in label is on every line and
     the draft says never to append it; a report that contradicts itself, a
     report of another schema, real and synthetic together, and --stand-in on
     a real report are refused (exit 2) with nothing written; the zone is off
     in every outcome.
  B. scripts/hil/bsb-deploy-dryrun-lib.py: `expect` passes only when exactly
     the intended ranges were left; `standin` refuses a stand-in that is
     missing a file, has a file of the wrong size, is not labelled synthetic,
     or lacks an inside or an outside clip; `handoff` finds a changed copy;
     `manifest` fills every <...> column.
  C. scripts/hil/bsb-deploy-dryrun.sh before anything big is written, in
     clean shells (`env -i`): --stage 2 says NOT YET BUILT and exits 3 with
     nothing run; a missing --stand-in or --stage is exit 2; a missing
     stand-in, no ffmpeg, an ffmpeg without libx264 and no cargo with no
     current binary each exit 3 with the script's own line, never bash's
     "command not found"; a non-empty --work is refused.

Exit 0 when every case gives the expected result, 1 otherwise.
SELFTEST_VERBOSE=1 prints every case's output.
"""

import json
import os
import shutil
import subprocess
import sys
import tempfile

HERE = os.path.dirname(os.path.abspath(__file__))
RC = os.path.join(HERE, "bsb-range-check.py")
LIB = os.path.join(HERE, "bsb-deploy-dryrun-lib.py")
DRY = os.path.join(HERE, "bsb-deploy-dryrun.sh")
VERBOSE = os.environ.get("SELFTEST_VERBOSE") == "1"
fails = []
count = 0


def check(name, ok, out=""):
    global count
    count += 1
    if ok:
        print("  ok   %s" % name)
        if VERBOSE and out:
            print("       " + out.replace("\n", "\n       "))
    else:
        print("  FAIL %s" % name)
        print("       " + (out or "(no output)").replace("\n", "\n       "))
        fails.append(name)


def run(args, env=None, cwd=None):
    p = subprocess.run(args, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, env=env, cwd=cwd,
                       universal_newlines=True, timeout=120)
    return p.returncode, p.stdout


def row(key, verdict, measured, lo, hi, margin=0.1, unit="px", reason=None):
    r = {"key": key, "verdict": verdict, "range": [lo, hi], "margin": margin, "unit": unit}
    if verdict != "unmeasured":
        r["measured"] = measured
    if verdict == "outside":
        r["outside_by"] = (measured - hi) if measured > hi else (lo - measured)
    if reason:
        r["reason"] = reason
    return r


def report(path, rows, label="synthetic", left=None, inside=None, schema="notele-camera-motion/1"):
    out = [r for r in rows if r.get("verdict") == "outside"]
    if left is None:
        left = [{"key": r["key"], "measured": r["measured"]} for r in out]
    if inside is None:
        inside = not out
    j = {
        "schema": schema, "label": label, "input": os.path.join(os.path.dirname(path), "clip.mov"),
        "model": {"name": "cf-operated"}, "scale": {"scale_source": "truth"},
        "recovery": {"ok": True},
        "range_check": {"rows": rows + [{"key": "reframe.per_batter", "values": [1, 2]}],
                        "ranges_left": left, "inside_every_range": inside},
    }
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "w") as f:
        json.dump(j, f)
    return os.path.dirname(path)


BASE = [
    row("reframe.count_per_batter", "inside", 2.0, 0, 4, unit="count"),
    row("shake.amplitude_px", "inside", 1.2, 0.0, 3.0, margin=0.45),
    row("return.spread_px", "at_edge", 40.05, 0, 40, margin=0.2),
    row("lighting.drift_rate", "unmeasured", None, 0, 1, unit="/min", reason="no dusk or cloud step measured"),
]


def part_a(tmp):
    print("A. bsb-range-check.py")
    inside = report(os.path.join(tmp, "a/inside/camera-motion.json"), BASE)
    shaken = [dict(r) for r in BASE]
    shaken[1] = row("shake.amplitude_px", "outside", 4.596, 0.0, 3.0, margin=0.45)
    outside = report(os.path.join(tmp, "a/outside-shake/camera-motion.json"), shaken)

    o = os.path.join(tmp, "a/out-inside")
    rc, out = run([sys.executable, RC, "--stand-in", "--out", o, inside])
    zone = json.load(open(os.path.join(o, "zone.json"))) if os.path.isfile(os.path.join(o, "zone.json")) else {}
    check("inside clip: exit 0, no draft, zone off, at_edge is not a range left",
          rc == 0 and not os.path.exists(os.path.join(o, "decisions-draft.md")) and zone.get("zone") == "off"
          and "within the measurement margin" in out and "LEFT" not in out, out)
    check("inside clip: unmeasured row listed with its reason, never judged",
          "lighting.drift_rate" in out and "no dusk or cloud step measured" in out, out)
    check("inside clip: every clip line carries the stand-in label",
          all("[synthetic stand-in]" in ln for ln in out.splitlines() if ln.startswith("  inside")), out)

    o = os.path.join(tmp, "a/out-both")
    rc, out = run([sys.executable, RC, "--stand-in", "--out", o, inside, outside])
    dpath = os.path.join(o, "decisions-draft.md")
    draft = open(dpath).read() if os.path.isfile(dpath) else ""
    res = json.load(open(os.path.join(o, "range-check.json"))) if os.path.isfile(os.path.join(o, "range-check.json")) else {}
    check("outside clip: exit 1, exactly shake.amplitude_px left, zone off",
          rc == 1 and res.get("ranges_left") == ["shake.amplitude_px"] and res.get("zone") == "off"
          and json.load(open(os.path.join(o, "zone.json")))["zone"] == "off", out)
    check("outside clip: the draft names the row, the measured value, a widened range and the sweep",
          "`shake.amplitude_px`" in draft and "4.596" in draft and "0 to 5.1" in draft
          and "synth suite SYN-BSB --part opcam" in draft and "eval reg" in draft
          and "zone does not go live" in draft, draft)
    check("outside clip: the stand-in draft says never to append it to DECISIONS",
          "SYNTHETIC STAND-IN" in draft and "never append this to docs/DECISIONS.md" in draft, draft)
    check("same-named clips are told apart by their directory",
          sorted(c["clip"] for c in res.get("clips", [])) == ["inside/clip.mov", "outside-shake/clip.mov"],
          json.dumps(res.get("clips")))

    def refused(name, args, words):
        o2 = os.path.join(tmp, "a/refused-%d" % count)
        rc2, out2 = run([sys.executable, RC, "--out", o2] + args)
        check(name, rc2 == 2 and words in out2 and not os.path.exists(os.path.join(o2, "zone.json")), out2)

    bad = report(os.path.join(tmp, "a/bad-left/camera-motion.json"), shaken, left=[])
    refused("ranges_left disagreeing with the rows is refused", [bad], "does not match")
    bad = report(os.path.join(tmp, "a/bad-inside/camera-motion.json"), BASE, inside=False)
    refused("inside_every_range disagreeing with the rows is refused", [bad], "inside_every_range")
    bad = report(os.path.join(tmp, "a/bad-schema/camera-motion.json"), BASE, schema="other/1")
    refused("another schema is refused", [bad], "not a camera-motion report")
    real = report(os.path.join(tmp, "a/real/camera-motion.json"), BASE, label="real")
    refused("real and synthetic together are refused", [inside, real], "never judged together")
    refused("--stand-in on a real report is refused", ["--stand-in", real], "the stand-in is synthetic")
    refused("a missing report is refused", [os.path.join(tmp, "a/nowhere")], "No such file")
    noval = [dict(r) for r in BASE]
    noval[0] = {"key": "reframe.count_per_batter", "verdict": "inside", "range": [0, 4]}
    bad = report(os.path.join(tmp, "a/bad-measured/camera-motion.json"), noval)
    refused("a judged row with no measured value is refused", [bad], "no measured value")

    o = os.path.join(tmp, "a/out-real")
    rc, out = run([sys.executable, RC, "--out", o, report(os.path.join(tmp, "a/real-out/camera-motion.json"),
                                                         shaken, label="real")])
    draft = open(os.path.join(o, "decisions-draft.md")).read() if os.path.isfile(os.path.join(o, "decisions-draft.md")) else ""
    check("a real report's draft is labelled real and is the one to land",
          rc == 1 and "Label: **real**" in draft and "SYNTHETIC" not in draft and "[real]" in out, out + draft)


def standin(tmp, name, clips, label="synthetic", sizes_off=False, drop=None):
    d = os.path.join(tmp, name)
    os.makedirs(d)
    entries = []
    for p, io in clips:
        os.makedirs(os.path.join(d, p))
        files = []
        for fn, n in (("clip.mov", 64), ("clip.json", 8), ("truth.jsonl", 8)):
            if drop == (p, fn):
                continue
            with open(os.path.join(d, p, fn), "wb") as f:
                f.write(b"x" * n)
            files.append({"path": fn, "bytes": n + (1 if sizes_off else 0)})
        entries.append({"path": p, "label": label, "intended_outside": io, "files": files, "frames": 9})
    with open(os.path.join(d, "MANIFEST.json"), "w") as f:
        json.dump({"kind": "stand-in", "label": label, "clips": entries}, f)
    return d


def part_b(tmp):
    print("B. bsb-deploy-dryrun-lib.py")
    good = standin(tmp, "b/good", [("inside", None), ("outside-shake", "shake.amplitude_px")])
    rc, out = run([sys.executable, LIB, "standin", good])
    check("a good stand-in lists its clips", rc == 0 and out.split("\n")[1].startswith("outside-shake\tshake"), out)
    for name, kw, words in (
        ("a missing clip file", {"drop": ("inside", "truth.jsonl")}, "has no truth.jsonl"),
        ("a file of the wrong size", {"sizes_off": True}, "regenerate the stand-in"),
        ("a stand-in not labelled synthetic", {"label": "real"}, "not a synth motion stand-in"),
    ):
        d = standin(tmp, "b/bad-%d" % count, [("inside", None), ("out", "shake.amplitude_px")], **kw)
        rc, out = run([sys.executable, LIB, "standin", d])
        check("standin refuses %s" % name, rc == 3 and "NOT RUN" in out and words in out, out)
    d = standin(tmp, "b/no-outside", [("inside", None)])
    rc, out = run([sys.executable, LIB, "standin", d])
    check("standin refuses a stand-in with no outside clip", rc == 3 and "has 1 inside, 0 outside" in out, out)

    o = os.path.join(tmp, "b/rc")
    os.makedirs(o)
    res = {"label": "synthetic stand-in", "zone": "off", "draft": os.path.join(o, "d.md"),
           "clips": [{"clip": "a.mov", "outside": []}, {"clip": "b.mov", "outside": ["shake.amplitude_px"]}]}
    open(os.path.join(o, "d.md"), "w").write("draft\n")
    json.dump({"zone": "off"}, open(os.path.join(o, "zone.json"), "w"))
    json.dump(res, open(os.path.join(o, "range-check.json"), "w"))
    rc, out = run([sys.executable, LIB, "expect", os.path.join(o, "range-check.json"), "a.mov=-",
                   "b.mov=shake.amplitude_px"])
    check("expect passes when exactly the intended range is left", rc == 0, out)
    rc, out = run([sys.executable, LIB, "expect", os.path.join(o, "range-check.json"), "a.mov=-",
                   "b.mov=zoom.steps"])
    check("expect fails when another range is left", rc == 1 and "made to leave" in out, out)
    rc, out = run([sys.executable, LIB, "expect", os.path.join(o, "range-check.json"), "a.mov=-", "b.mov=-"])
    check("expect fails on a range left from a clip made inside", rc == 1, out)
    json.dump({"zone": "on"}, open(os.path.join(o, "zone.json"), "w"))
    rc, out = run([sys.executable, LIB, "expect", os.path.join(o, "range-check.json"), "a.mov=-",
                   "b.mov=shake.amplitude_px"])
    check("expect fails when zone.json does not say off", rc == 1 and "zone off" in out, out)

    a = os.path.join(tmp, "b/cam/card1/CLIP")
    os.makedirs(a)
    open(os.path.join(a, "C0001.MP4"), "w").write("camera")
    shutil.copytree(os.path.join(tmp, "b/cam"), os.path.join(tmp, "b/inc"))
    rc, out = run([sys.executable, LIB, "handoff", os.path.join(tmp, "b/cam"), os.path.join(tmp, "b/inc")])
    check("handoff passes on byte-identical copies", rc == 0, out)
    open(os.path.join(tmp, "b/inc/card1/CLIP/C0001.MP4"), "w").write("camerX")
    rc, out = run([sys.executable, LIB, "handoff", os.path.join(tmp, "b/cam"), os.path.join(tmp, "b/inc")])
    check("handoff finds a changed copy", rc == 1 and "differs" in out, out)

    log = os.path.join(tmp, "b/ingest.log")
    open(log, "w").write(
        "ingest: ...\nadd to testdata/real/SHA256SUMS:\nabc  cam1-cfpitch-001.mov\n"
        "add to testdata/real/MANIFEST.md (fill in the <...> fields; describe the shot, never the place):\n"
        "| cam1-cfpitch-001.mov | camera recording | <camera id> | <lens> | ProRes | 9 | 0.2 s | "
        "<day/night/shadow/mixed/indoor> | source TC none; <shot content> | - | 2026-12-31 |\n")
    m = os.path.join(tmp, "b/man")
    rc, out = run([sys.executable, LIB, "manifest", m, log, "SYNTHETIC STAND-IN, CF pitch camera"])
    text = open(os.path.join(m, "MANIFEST.md")).read() if os.path.isfile(os.path.join(m, "MANIFEST.md")) else ""
    check("manifest fills every <...> column and labels the rows synthetic",
          rc == 0 and "<" not in text.split("## Clips")[1] and "| cam1 |" in text and "SYNTHETIC STAND-IN" in text, out + text)

    def tc_report(path, pan=0.028, shake_ok=True, verdict="inside", ran=True, mutate=None):
        rows = [
            {"parameter": "per_frame.pan_error_rms_px", "judged": True, "ok": pan <= 0.15, "measured": pan,
             "generated": 0.0, "bound": 0.15},
            {"parameter": "per_frame.focal_ratio_error_rms", "judged": True, "ok": True, "measured": 0.00016,
             "generated": 0.0, "bound": 0.0003},
            {"parameter": "shake.amplitude_px", "judged": True, "ok": shake_ok, "measured": 1.51, "generated": 1.54,
             "bound": 0.23},
            {"parameter": "zoom.frame_width_ft (every batter's framing)", "judged": True, "ok": True,
             "measured": 28.80, "generated": 28.78, "bound": 0.29},
        ]
        j = {"recovery": {"ran": ran, "ok": pan <= 0.15 and shake_ok, "rows": rows},
             "range_check": {"rows": [{"key": "shake.amplitude_px", "verdict": verdict},
                                      {"key": "zoom.frame_width_ft (narrowest, widest)", "verdict": None},
                                      {"key": "zoom.frame_width_ft", "verdict": "inside"},
                                      {"key": "lighting.dusk_min", "verdict": "unmeasured"}]}}
        if mutate:
            mutate(j)
        json.dump(j, open(path, "w"))
        return path

    def rec_row(j, name):
        return [r for r in j["recovery"]["rows"] if r["parameter"] == name][0]

    def set_row(name, **kv):
        return lambda j: rec_row(j, name).update(kv)

    def drop_row(name):
        return lambda j: j["recovery"]["rows"].remove(rec_row(j, name))

    def add_range(key, verdict):
        return lambda j: j["range_check"]["rows"].append({"key": key, "verdict": verdict})

    def empty_rows(j):
        j["recovery"]["rows"] = []

    direct = tc_report(os.path.join(tmp, "b/direct.json"))
    tco = os.path.join(tmp, "b/tc.json")
    pan = "per_frame.pan_error_rms_px"
    # (name, tc_report kwargs for the camera report, mutation of the stand-in's own report, exit, words)
    for name, kw, dmut, want_rc, words in (
        ("truthcheck passes a clip measured as the stand-in itself (a parenthesised recovery name matches its range key)",
         {}, None, 0, "every range verdict as on the stand-in clip itself (4 rows); every statistic the range "
                      "check judges recovered within its bound (2 statistics)"),
        ("truthcheck reports per-frame accuracy above the clean-render bound as a FINDING, not a FAIL",
         {"pan": 0.1551}, None, 0, "FINDING: per_frame.pan_error_rms_px 0.1551"),
        ("truthcheck: per-frame accuracy at exactly the 2x ceiling is still a FINDING (D-080 g)",
         {"pan": 0.30}, None, 0, "FINDING: per_frame.pan_error_rms_px 0.3000"),
        ("truthcheck fails per-frame accuracy just above the 2x ceiling (D-080 g)",
         {"pan": 0.3001}, None, 1, "FAIL: per_frame.pan_error_rms_px 0.3001 through the camera file and ingest "
                                   "(0.0280 on the stand-in clip itself), above the 0.3 ceiling"),
        ("truthcheck fails per-frame accuracy far above the ceiling",
         {"pan": 25.0}, None, 1, "FAIL: per_frame.pan_error_rms_px 25.0000"),
        ("truthcheck: the ceiling is 2x each row's own bound (focal ratio 0.0006 against 0.0003 is a FINDING)",
         {"mutate": set_row("per_frame.focal_ratio_error_rms", measured=0.0006, ok=False)}, None, 0,
         "FINDING: per_frame.focal_ratio_error_rms 0.0006"),
        ("truthcheck fails a focal-ratio row just above its 2x ceiling",
         {"mutate": set_row("per_frame.focal_ratio_error_rms", measured=0.000601, ok=False)}, None, 1,
         "FAIL: per_frame.focal_ratio_error_rms 0.0006"),
        ("truthcheck fails a non-numeric per-frame measured value readably",
         {"mutate": set_row(pan, measured="n/a", ok=False)}, None, 1,
         'FAIL: per_frame.pan_error_rms_px cannot be judged: measured "n/a", bound 0.15'),
        ("truthcheck fails a per-frame row with no bound readably",
         {"mutate": set_row(pan, bound=None, ok=False)}, None, 1,
         "FAIL: per_frame.pan_error_rms_px cannot be judged: measured 0.028, bound null"),
        ("truthcheck fails a per-frame row left unjudged that the stand-in's own report judges",
         {"mutate": set_row(pan, judged=False)}, None, 1,
         "FAIL: per_frame.pan_error_rms_px is not judged through the camera file"),
        ("truthcheck fails a statistic the range check judges", {"shake_ok": False}, None, 1,
         "FAIL: recovery of shake.amplitude_px"),
        ("truthcheck fails an empty recovery table", {"mutate": empty_rows}, None, 1,
         "FAIL: the recovery table is empty"),
        ("truthcheck fails a judged range row with no recovery row",
         {"mutate": drop_row("shake.amplitude_px")}, None, 1,
         "FAIL: range row shake.amplitude_px (inside) has no recovery row"),
        ("truthcheck fails a judged range row whose recovery row is not judged",
         {"mutate": set_row("shake.amplitude_px", judged=False, ok=False)}, None, 1,
         "FAIL: range row shake.amplitude_px (inside): its recovery row is not judged"),
        ("truthcheck fails an at_edge range row with no recovery row",
         {"mutate": add_range("return.spread_zoom", "at_edge")}, add_range("return.spread_zoom", "at_edge"), 1,
         "FAIL: range row return.spread_zoom (at_edge) has no recovery row"),
        ("truthcheck fails an outside range row with no recovery row",
         {"mutate": add_range("return.spread_zoom", "outside")}, add_range("return.spread_zoom", "outside"), 1,
         "FAIL: range row return.spread_zoom (outside) has no recovery row"),
        ("truthcheck fails a range verdict changed by the camera path", {"verdict": "outside"}, None, 1,
         "FAIL: range row shake.amplitude_px is outside through the camera file"),
        ("truthcheck fails when recovery did not run", {"ran": False}, None, 1, "recovery did not run"),
        # r2 F3: a per-frame row the stand-in judges must be in the camera report, or the ceiling is skipped
        ("truthcheck fails a per-frame row missing from the camera report that the stand-in judges (r2 F3)",
         {"pan": 0.1551, "mutate": drop_row(pan)}, None, 1,
         "FAIL: per_frame.pan_error_rms_px is judged on the stand-in clip itself but missing from the camera report"),
        ("truthcheck fails every per-frame row missing from the camera report, naming each (r2 F3)",
         {"mutate": lambda j: [drop_row(pan)(j), drop_row("per_frame.focal_ratio_error_rms")(j)]}, None, 1,
         ("FAIL: per_frame.focal_ratio_error_rms is judged on the stand-in clip itself but missing",
          "FAIL: per_frame.pan_error_rms_px is judged on the stand-in clip itself but missing")),
        ("truthcheck: a per-frame row the stand-in does not judge may be absent from the camera report",
         {"mutate": drop_row(pan)}, set_row(pan, judged=False), 0, "(2 statistics)"),
        # r2 F4: only JSON true counts for ok / judged / ran
        ('truthcheck fails a judged statistic whose ok is the string "false" (r2 F4)',
         {"mutate": set_row("shake.amplitude_px", ok="false")}, None, 1, "FAIL: recovery of shake.amplitude_px"),
        ('truthcheck treats judged "true" (a string) on a statistic as not judged (r2 F4)',
         {"mutate": set_row("shake.amplitude_px", judged="true")}, None, 1,
         "FAIL: range row shake.amplitude_px (inside): its recovery row is not judged"),
        ("truthcheck treats judged 1 on a per-frame row as not judged (r2 F4)",
         {"mutate": set_row(pan, judged=1)}, None, 1,
         "FAIL: per_frame.pan_error_rms_px is not judged through the camera file"),
        ('truthcheck treats ran "true" (a string) as not run (r2 F4)', {"ran": "true"}, None, 1,
         "recovery did not run"),
        # r2 F5: an RMS error cannot be negative
        ("truthcheck fails a negative per-frame RMS readably (r2 F5)", {"pan": -1.0}, None, 1,
         "FAIL: per_frame.pan_error_rms_px cannot be judged: measured -1.0, bound 0.15 (a non-negative RMS"),
        ("truthcheck: a per-frame RMS of exactly 0 passes", {"pan": 0.0}, None, 0, "(2 statistics)"),
        ('truthcheck fails a stand-in report whose per-frame judged is "true" (a string): the reference is unreadable',
         {"mutate": set_row(pan, judged=False)}, set_row(pan, judged="true"), 1,
         'FAIL: per_frame.pan_error_rms_px in the stand-in clip\'s own report has judged "true", not true or false'),
    ):
        cam = tc_report(os.path.join(tmp, "b/cam-%d.json" % count), **kw)
        d = direct if dmut is None else tc_report(os.path.join(tmp, "b/direct-%d.json" % count), mutate=dmut)
        rc, out = run([sys.executable, LIB, "truthcheck", cam, d, tco])
        want = (words,) if isinstance(words, str) else words
        check(name, rc == want_rc and all(w in out for w in want) and "Traceback" not in out,
              "exit %d\n%s" % (rc, out))


def part_c(tmp):
    print("C. bsb-deploy-dryrun.sh, clean shells")
    bash = shutil.which("bash")
    base = os.path.join(tmp, "c/base")
    os.makedirs(base)
    for t in ("git", "awk", "sed", "df", "cp", "ln", "tee", "dirname", "date", "mkdir", "grep", "find",
              "head", "du", "rm", "ls", "cat", "python3"):
        p = shutil.which(t)
        if p is None:
            check("this host has %s" % t, False)
            return
        os.symlink(sys.executable if t == "python3" else p, os.path.join(base, t))
    fake = os.path.join(tmp, "c/fake")
    os.makedirs(fake)

    def mk(dirpath, name, body):
        p = os.path.join(dirpath, name)
        with open(p, "w") as f:
            f.write("#!/bin/sh\n" + body + "\n")
        os.chmod(p, 0o755)

    enc = 'case "$*" in *-encoders*) echo " V..... libx264 H.264"; echo " V..... prores_ks ProRes";; ' \
          '*-version*) echo "ffmpeg version 0-fake";; esac'
    mk(fake, "ffmpeg", enc)
    mk(fake, "ffprobe", "exit 0")
    nox = os.path.join(tmp, "c/fake-nox264")
    os.makedirs(nox)
    mk(nox, "ffmpeg", 'case "$*" in *-encoders*) echo " V..... prores_ks ProRes";; esac')
    mk(nox, "ffprobe", "exit 0")
    good = standin(tmp, "c/data/synth/opcam-standin", [("inside", None), ("out", "shake.amplitude_px")])
    emptyhome = os.path.join(tmp, "c/home")
    os.makedirs(emptyhome)

    def dry(name, args, path, rc_want, words, extra_env=None, forbid=("command not found",)):
        env = {"HOME": emptyhome, "PATH": path, "BSB_DRYRUN_TOOL_DIRS": "", "BSB_DRYRUN_RUSTUP_DIRS": "",
               "CARGO_HOME": os.path.join(tmp, "c/no-cargo-home"),
               "CARGO_TARGET_DIR": os.path.join(tmp, "c/target-%d" % count)}
        env.update(extra_env or {})
        rc, out = run(["env", "-i"] + ["%s=%s" % kv for kv in env.items()]
                      + [bash, "--noprofile", "--norc", DRY] + args)
        ok = rc == rc_want and all(w in out for w in words) and not any(f in out for f in forbid)
        check("%s: exit %d" % (name, rc_want), ok, "exit %d\n%s" % (rc, out))

    work = lambda: os.path.join(tmp, "c/work-%d" % count)  # noqa: E731
    p_ok = base + ":" + fake
    dry("--stage 2 is not yet built, nothing run", ["--stage", "2", "--stand-in", good], p_ok, 3,
        ["NOT YET BUILT", "Nothing was run", "MB-03a", "MB-04r", "MB-05"])
    dry("no --stage", ["--stand-in", good], p_ok, 2, ["--stage 1 or --stage 2 is required"])
    dry("no --stand-in", ["--stage", "1"], p_ok, 2, ["--stand-in <dir> is required"])
    dry("a stand-in path that NOTELE_DATA did not fill", ["--stage", "1", "--stand-in", "/synth/opcam-standin"],
        p_ok, 3, ["NOT RUN: no stand-in directory", "is NOTELE_DATA set in this shell?"])
    dry("no ffmpeg anywhere", ["--stage", "1", "--stand-in", good, "--work", work()], base, 3,
        ["NOT RUN: ffmpeg is not on PATH", "brew install ffmpeg"])
    dry("an ffmpeg without libx264", ["--stage", "1", "--stand-in", good, "--work", work()],
        base + ":" + nox, 3, ["NOT RUN: this FFmpeg has no libx264 encoder"])
    dry("no cargo and no binary", ["--stage", "1", "--stand-in", good, "--work", work()], p_ok, 3,
        ["NOT RUN: cargo is not on PATH", "rustup is not installed", "notele-tools is missing", "--no-build"])
    w = work()
    os.makedirs(w)
    open(os.path.join(w, "old.log"), "w").write("x")
    dry("a non-empty --work is refused", ["--stage", "1", "--stand-in", good, "--work", w], p_ok, 2,
        ["is not empty"])
    dry("NOTELE_DATA unset: the stand-in's data root is used and said",
        ["--stage", "1", "--stand-in", good], base, 3,
        ["NOTELE_DATA is not set; using the stand-in's data root", "NOT RUN: ffmpeg"])


def main():
    tmp = tempfile.mkdtemp(prefix="bsb-deploy-dryrun-selftest.")
    try:
        part_a(tmp)
        part_b(tmp)
        part_c(tmp)
    finally:
        shutil.rmtree(tmp, ignore_errors=True)
    if fails:
        print("bsb-deploy-dryrun-selftest: FAIL (%d of %d): %s" % (len(fails), count, "; ".join(fails)))
        return 1
    print("bsb-deploy-dryrun-selftest: PASS (%d cases)" % count)
    return 0


if __name__ == "__main__":
    sys.exit(main())
