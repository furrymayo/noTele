#!/usr/bin/env python3
"""scripts/crash-test-report.py: the analysis of scripts/crash-test.sh
(docs/ACCEPTANCE.md T-CRASH, D-068 j). Python standard library only; tooling,
never on the live path.

  crash-test-report.py png <file>          the test's floor logo (64x64 RGBA)
  crash-test-report.py baseline <case dir> "file: ..." or "null: ..." (the
                                           output kind the cases use)
  crash-test-report.py analyse <run dir>   rounds.csv and summary.txt; exit 0
                                           every round passed, 1 a threshold
                                           failed, 4 rounds missing or no data

Inputs per case (cases/<name>/): rounds-raw.csv (the shell's record of each
event), sample.csv (`notele-supervisor sample`: every heartbeat change of
the core, render, control and supervisor), report/frames.csv (the core's
per-tick records, when its run ended by itself), supervisor-events.jsonl.
Every time is CLOCK_MONOTONIC ns.

Per round, thresholds exactly as ACCEPTANCE T-CRASH:
  missed   zero missed output frames in [event - 1 s, event + 5 s] (the stop
           and start case: to start + 5 s): no tick missing, no frame flagged
           ring miss, output error or present late, latency (tick - frame)
           constant;
  core     the core's pid, RunId and NRestarts unchanged;
  graphics render, supervisor and systemd cases: the logo fully back (the
           first frame, from the new render, committed with every taken
           graphic at full gain and used by the core) within 2 s of the kill
           (of the start, for stop and start; of the watchdog's kill, for a
           frozen supervisor); control cases: unchanged throughout (render
           counter 9 advancing frame for frame with the committed frames).
vcore cases (D-068 h) are reported values: the output gap of the core's
restart, the render's re-attach time, the time to `vcore_stale`.
"""

import csv
import json
import math
import os
import platform
import struct
import sys
import zlib

PERIOD_NS = 1001 * 1_000_000 // 60  # 59.94 Hz: 16 683 333 ns
FLAG_RING_MISS = 1 << 1
FLAG_OUTPUT_ERROR = 1 << 3
FLAG_PRESENT_LATE = 1 << 4
BAD_FLAGS = FLAG_RING_MISS | FLAG_OUTPUT_ERROR | FLAG_PRESENT_LATE
LAYER_USED = 0
GRAPHICS_BACK_MS = 2000.0
# Render status counters (crates/render/src/process/mod.rs status_counters).
R_COMMITTED, R_LATE, R_DEGRADED_ENTRIES, R_FULL, R_LAST_FULL = 1, 2, 7, 9, 10
# Video-core counters (crates/engine/src/video/core.rs `counter`).
V_OUTPUT, V_PRESENT_LATE, V_SLIPPED, V_RING_MISS, V_OUTPUT_ERRORS = 1, 8, 9, 14, 15


def png(path):
    """A 64x64 RGBA image: an orange field with a white cross."""
    w = h = 64
    rows = []
    for y in range(h):
        row = bytearray([0])
        for x in range(w):
            if abs(x - 32) < 6 or abs(y - 32) < 6:
                row += bytes([255, 255, 255, 255])
            else:
                row += bytes([230, 120, 20, 255])
        rows.append(bytes(row))

    def chunk(kind, data):
        body = kind + data
        return struct.pack(">I", len(data)) + body + struct.pack(">I", zlib.crc32(body) & 0xFFFFFFFF)

    data = b"\x89PNG\r\n\x1a\n"
    data += chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, 6, 0, 0, 0))
    data += chunk(b"IDAT", zlib.compress(b"".join(rows), 9))
    data += chunk(b"IEND", b"")
    with open(path, "wb") as f:
        f.write(data)


def read_frames(path):
    """frames.csv as a list of dicts of ints, by tick; [] when absent."""
    if not os.path.isfile(path):
        return []
    out = []
    with open(path, newline="") as f:
        for r in csv.DictReader(f):
            try:
                out.append({k: int(v) for k, v in r.items()})
            except (TypeError, ValueError):
                continue
    out.sort(key=lambda r: r["tick"])
    return out


def bad_frames(records):
    """(missed ticks, flagged frames, latency values) of a tick-ordered run."""
    gaps = sum(max(0, b["tick"] - a["tick"] - 1) for a, b in zip(records, records[1:]))
    flagged = sum(1 for r in records if r["flags"] & BAD_FLAGS)
    latency = sorted({r["tick"] - r["frame"] for r in records})
    return gaps, flagged, latency


def baseline(cdir):
    recs = read_frames(os.path.join(cdir, "report", "frames.csv"))
    if not recs:
        print("null: the baseline wrote no frames.csv, so the output could not be shown to keep up")
        return 0
    gaps, flagged, latency = bad_frames(recs)
    late = sum(1 for r in recs if r["flags"] & FLAG_PRESENT_LATE)
    used = sum(1 for r in recs if r["layer_result"] == LAYER_USED)
    layers = f"; the render's layer was used on {used} of them"
    if gaps == 0 and flagged == 0 and len(latency) == 1:
        print(f"file: the 60 s baseline with a ProRes HQ file output had 0 late or missed of {len(recs)} output frames{layers}")
    else:
        print(
            f"null: the baseline with a ProRes HQ file output had {gaps} missing ticks and {flagged} flagged frames "
            f"({late} present late) of {len(recs)}, latency values {latency}{layers}; a file output would be measured, not the crash"
        )
    return 0


def read_sample(path):
    """sample.csv rows by role: dicts with ints (None for empty cells)."""
    by = {}
    if not os.path.isfile(path):
        return by
    with open(path, newline="") as f:
        rd = csv.reader(f)
        head = next(rd, None)
        if not head:
            return by
        for row in rd:
            if len(row) < 8 + 16:
                continue

            def num(s):
                return int(s) if s != "" else None

            r = {
                "mono": int(row[0]),
                "pid": num(row[2]),
                "run": num(row[3]),
                "state": num(row[4]),
                "count": num(row[5]),
                "last_frame": num(row[6]),
                "at": num(row[7]),
                "c": [num(x) for x in row[8:24]],
            }
            by.setdefault(row[1], []).append(r)
    return by


def read_events(path):
    out = []
    if not os.path.isfile(path):
        return out
    with open(path) as f:
        for line in f:
            try:
                out.append(json.loads(line))
            except ValueError:
                continue
    return out


def first_event(events, after, pred):
    for e in events:
        if e.get("t_ns", 0) > after and pred(e):
            return e
    return None


def pct(values, p):
    v = sorted(x for x in values if x is not None and not math.isnan(x))
    if not v:
        return None
    k = max(0, min(len(v) - 1, math.ceil(p / 100 * len(v)) - 1))
    return v[k]


def fmt(x):
    return "" if x is None else (f"{x:.1f}" if isinstance(x, float) else str(x))


class Case:
    def __init__(self, cdir):
        self.dir = cdir
        self.name = os.path.basename(cdir)
        self.frames = read_frames(os.path.join(cdir, "report", "frames.csv"))
        self.by_frame = {}
        for r in self.frames:
            self.by_frame.setdefault(r["frame"], r)
        self.sample = read_sample(os.path.join(cdir, "sample.csv"))
        # The core run that wrote frames.csv: the one whose heartbeat carried
        # its last frame.
        self.frames_run = None
        if self.frames:
            last = self.frames[-1]
            for v in self.sample.get("vid", []):
                if v["last_frame"] == last["frame"] and v["at"] and abs(v["at"] - last["present_end"]) < 5 * PERIOD_NS:
                    self.frames_run = v["run"]
        self.events = read_events(os.path.join(cdir, "supervisor-events.jsonl"))
        self.raw = []
        p = os.path.join(cdir, "rounds-raw.csv")
        if os.path.isfile(p):
            with open(p, newline="") as f:
                self.raw = list(csv.DictReader(f))
        self.notes = []
        p = os.path.join(cdir, "case.txt")
        if os.path.isfile(p):
            with open(p) as f:
                self.notes = f.read().split("\n")

    def rows(self, role, t0=None, t1=None):
        rs = self.sample.get(role, [])
        return [r for r in rs if r["pid"] is not None and (t0 is None or r["mono"] >= t0) and (t1 is None or r["mono"] <= t1)]

    def output_time(self, frame, run=None, after=0):
        """When input frame `frame` of core run `run` went out, and whether
        the core used its layer: frames.csv when it has the frame (and the
        frame went out after `after`), else the core heartbeat of that run.
        Frame ids start again with every core run."""
        r = self.by_frame.get(frame)
        if r is not None and (r["present_end"] or r["tick_actual"]) >= after and (run is None or self.frames_run is None or run == self.frames_run):
            return r["present_end"] or r["tick_actual"], r["layer_result"] == LAYER_USED, "frames.csv"
        for v in self.sample.get("vid", []):
            if run is not None and v["run"] != run:
                continue
            if v["at"] and v["at"] >= after and v["last_frame"] is not None and v["last_frame"] >= frame:
                return v["at"], None, "sampler"
        return None, None, None


def missed_in(case, w0, w1):
    """(missed, source, detail) over the window."""
    recs = [r for r in case.frames if w0 <= (r["tick_actual"] or r["tick_ideal"]) <= w1]
    covered = recs and recs[0]["tick_actual"] - w0 < 2 * PERIOD_NS and w1 - recs[-1]["tick_actual"] < 2 * PERIOD_NS
    if covered:
        gaps, flagged, latency = bad_frames(recs)
        detail = f"{len(recs)} frames, {gaps} missing ticks, {flagged} flagged, latency {latency}"
        missed = gaps + flagged + (0 if len(latency) == 1 else 1)
        return missed, "frames.csv", detail
    vs = case.rows("vid", w0, w1)
    if len(vs) < 2:
        return None, "none", "no core heartbeat in the window"
    runs = {(v["pid"], v["run"]) for v in vs}
    a, b = vs[0], vs[-1]

    def d(i):
        return (b["c"][i] or 0) - (a["c"][i] or 0)

    bad = d(V_PRESENT_LATE) + d(V_RING_MISS) + d(V_OUTPUT_ERRORS) + d(V_SLIPPED)
    expected = round((b["at"] - a["at"]) / PERIOD_NS)
    short = max(0, expected - d(V_OUTPUT) - 1)
    lat = {(v["c"][V_OUTPUT] or 0) - (v["last_frame"] or 0) for v in vs if v["last_frame"] is not None and len(runs) == 1}
    missed = bad + short + (0 if len(lat) <= 1 and len(runs) == 1 else 1)
    return missed, "sampler", f"{d(V_OUTPUT)} frames out of {expected} expected, {bad} flagged, {len(runs)} core runs"


def graphics_back(case, old_render, t_ref, same_render=False):
    """(ms after t_ref, source) of the first fully shown frame from a render
    other than `old_render` that the core used; with `same_render` (a frozen
    core), from any render, a frame newer than the last fully shown one at
    t_ref."""
    before = [r for r in case.rows("ren", None, t_ref) if r["c"][R_LAST_FULL]]
    floor = before[-1]["c"][R_LAST_FULL] if (same_render and before) else 0
    for r in case.rows("ren", t_ref - PERIOD_NS):
        if (r["c"][R_FULL] or 0) <= 0 or (r["c"][R_LAST_FULL] or 0) <= 0:
            continue
        if str(r["pid"]) == str(old_render) and not (same_render and r["c"][R_LAST_FULL] > floor):
            continue
        f = r["c"][R_LAST_FULL] - 1
        t, used, src = case.output_time(f, run=r["run"], after=t_ref)
        if t is None or used is False:
            continue
        return (t - t_ref) / 1e6, src
    return None, None


def graphics_unchanged(case, w0, w1):
    """(ok, detail): one render pid; between any two of its beats every
    committed frame was fully shown; it committed about every frame."""
    rs = case.rows("ren", w0, w1)
    if len(rs) < 2:
        return False, "no render heartbeat in the window"
    pids = {r["pid"] for r in rs}
    if len(pids) != 1:
        return False, f"the render changed ({len(pids)} pids)"
    short = 0
    for a, b in zip(rs, rs[1:]):
        dc = (b["c"][R_COMMITTED] or 0) - (a["c"][R_COMMITTED] or 0)
        df = (b["c"][R_FULL] or 0) - (a["c"][R_FULL] or 0)
        short += max(0, dc - df)
    committed = (rs[-1]["c"][R_COMMITTED] or 0) - (rs[0]["c"][R_COMMITTED] or 0)
    expected = round((rs[-1]["at"] - rs[0]["at"]) / PERIOD_NS)
    if short:
        return False, f"{short} committed frames not fully shown"
    if committed < expected - 2:
        return False, f"{committed} frames committed of {expected}"
    return True, f"{committed} frames committed, all fully shown"


def analyse_round(case, raw):
    name = raw["case"]
    group = name.split("-")[0]
    t_ev = int(raw["t_event_ns"])
    t_ref = int(raw["t_ref_ns"] or t_ev)
    w0, w1 = t_ev - 1_000_000_000, max(t_ev, t_ref) + 5_000_000_000
    row = {
        "case": name,
        "round": raw["round"],
        "t_event_ns": t_ev,
        "t_ref_ns": t_ref,
        "core_pid_before": raw["core_pid_before"],
        "core_pid_after": raw["core_pid_after"],
        "core_nrestarts_before": raw["core_nrestarts_before"],
        "core_nrestarts_after": raw["core_nrestarts_after"],
    }
    why = []
    if raw.get("recovered") != "1":
        why.append(raw.get("note") or "not recovered")
    before = [v for v in case.rows("vid", None, t_ev)]
    after = [v for v in case.rows("vid", None, w1)]
    row["core_run_before"] = before[-1]["run"] if before else ""
    row["core_run_after"] = after[-1]["run"] if after else ""
    vcore = group == "vcore"
    # The frozen supervisor: the systemd watchdog's kill is the reference,
    # seen as the old render's last heartbeat.
    if name == "supervisor-stop":
        old = [r for r in case.rows("ren", t_ev) if str(r["pid"]) == raw["render_pid"]]
        if old:
            t_ref = old[-1]["at"]
            row["t_ref_ns"] = t_ref
            row["watchdog_kill_ms"] = (t_ref - t_ev) / 1e6
    # Restart time: the event to the new child's first heartbeat.
    role = {"render": "render", "control": "control", "clean": "control"}.get(group, "render")
    ready = first_event(case.events, t_ref, lambda e: e.get("event") == "ready" and e.get("role") == role)
    row["restart_ms"] = (ready["t_ns"] - t_ref) / 1e6 if ready else None
    if group in ("supervisor", "systemctl"):
        st = first_event(case.events, t_ev, lambda e: e.get("event") == "supervisor_start")
        row["supervisor_start_ms"] = (st["t_ns"] - t_ev) / 1e6 if st else None
    if vcore:
        old_pid = raw["core_pid_before"]
        vs = case.rows("vid", w0)
        old = [v for v in vs if str(v["pid"]) == old_pid and v["last_frame"] is not None]
        new = [v for v in vs if str(v["pid"]) != old_pid and v["last_frame"] is not None and v["mono"] > t_ev]
        if name == "vcore-kill":
            if old and new:
                row["vcore_gap_ms"] = (new[0]["at"] - old[-1]["at"]) / 1e6
                ren = [r for r in case.rows("ren", new[0]["mono"]) if r["run"] == new[0]["run"]]
                row["render_reattach_ms"] = (ren[0]["at"] - new[0]["at"]) / 1e6 if ren else None
            else:
                why.append("no core restart seen in the sampler")
        stale = first_event(case.events, t_ev, lambda e: e.get("event") == "alarm" and e.get("alarm") == "vcore_stale")
        row["vcore_stale_alarm_ms"] = (stale["t_ns"] - t_ev) / 1e6 if stale and stale["t_ns"] < w1 else None
        if name == "vcore-stop":
            # From the last beat before the freeze.
            frozen = [v for v in case.rows("vid", t_ev - 200_000_000, w1)]
            if frozen:
                ats = [v["at"] for v in frozen]
                row["vcore_gap_ms"] = max((b - a for a, b in zip(ats, ats[1:])), default=0) / 1e6
            if row["vcore_stale_alarm_ms"] is None:
                why.append("no vcore_stale alarm")
    # The render's own R2 degrade (late frames, SPEC §5.4) inside the window
    # is not caused by the event, but takes graphics off for 1 s: counted so
    # a failure can be told apart.
    # A render started inside the window counts from 0: its first beat
    # already carries its start-up misses.
    by_pid = {}
    for r in case.rows("ren", w0, w1):
        by_pid.setdefault(r["pid"], []).append(r)
    earlier = {r["pid"]: r for r in case.rows("ren", None, w0)}

    def grew(i):
        return sum((rs[-1]["c"][i] or 0) - ((earlier[p]["c"][i] or 0) if p in earlier else 0) for p, rs in by_pid.items())

    row["render_degraded_in_window"] = grew(R_DEGRADED_ENTRIES)
    row["render_late_in_window"] = grew(R_LATE)
    missed, src, detail = missed_in(case, w0, w1)
    row["missed_frames"], row["missed_source"], row["missed_detail"] = missed, src, detail
    if not vcore:
        row["missed_ok"] = missed == 0
        if missed is None:
            why.append(f"missed frames unknown: {detail}")
        elif missed:
            why.append(f"{missed} missed output frames ({detail})")
        core_ok = raw["core_pid_before"] == raw["core_pid_after"] and raw["core_nrestarts_before"] == raw["core_nrestarts_after"]
        runs = {(v["pid"], v["run"]) for v in case.rows("vid", w0, w1)}
        core_ok = core_ok and len(runs) == 1 and row["core_run_before"] == row["core_run_after"]
        row["core_ok"] = core_ok
        if not core_ok:
            why.append(f"core changed: pid {raw['core_pid_before']}->{raw['core_pid_after']}, NRestarts {raw['core_nrestarts_before']}->{raw['core_nrestarts_after']}, runs {sorted(runs)}")
    if group == "clean":
        # Nothing is taken in CLEAN: the checks are the shell's (the core's
        # mix disabled again by the restarted control, NORMAL working).
        row["graphics_detail"] = "CLEAN restored and sent to the core again" if raw.get("recovered") == "1" else raw.get("note", "")
    elif group == "control":
        ok, detail = graphics_unchanged(case, w0, w1)
        row["graphics_ok"] = ok
        row["graphics_detail"] = detail
        if not ok:
            why.append(f"graphics changed: {detail}")
    else:
        ms, src = graphics_back(case, raw["render_pid"], t_ref, same_render=name == "vcore-stop")
        row["graphics_back_ms"] = ms
        row["graphics_source"] = src
        if not vcore:
            row["graphics_ok"] = ms is not None and ms <= GRAPHICS_BACK_MS
            if ms is None:
                why.append("graphics never fully back")
            elif ms > GRAPHICS_BACK_MS:
                why.append(f"graphics back after {ms:.0f} ms (> {GRAPHICS_BACK_MS:.0f})")
        elif ms is None:
            why.append("graphics never fully back")
    if why and row["render_degraded_in_window"]:
        why.append(
            f"note: the render was late {row['render_late_in_window']} times and degraded "
            f"{row['render_degraded_in_window']} times in the window (its own R2 path, SPEC §5.4)"
        )
    row["result"] = "pass" if not why else "fail"
    if vcore and not why:
        row["result"] = "reported"
    row["why_failed"] = "; ".join(why)
    return row


COLUMNS = [
    "case", "round", "result", "t_event_ns", "t_ref_ns",
    "missed_frames", "missed_ok", "missed_source", "missed_detail",
    "core_ok", "core_pid_before", "core_pid_after", "core_run_before", "core_run_after",
    "core_nrestarts_before", "core_nrestarts_after",
    "restart_ms", "supervisor_start_ms", "watchdog_kill_ms",
    "graphics_back_ms", "graphics_ok", "graphics_source", "graphics_detail",
    "vcore_gap_ms", "render_reattach_ms", "vcore_stale_alarm_ms",
    "render_late_in_window", "render_degraded_in_window",
    "why_failed",
]


def analyse(run):
    cases_dir = os.path.join(run, "cases")
    if not os.path.isdir(cases_dir):
        print(f"crash-test-report: no cases in {run}", file=sys.stderr)
        return 4
    rows, missing = [], []
    for name in sorted(os.listdir(cases_dir)):
        if name == "baseline":
            continue
        case = Case(os.path.join(cases_dir, name))
        if "up_failed" in case.notes:
            missing.append(f"{name}: the engine did not come up")
        for raw in case.raw:
            try:
                rows.append(analyse_round(case, raw))
            except (KeyError, ValueError, TypeError, IndexError) as e:
                rows.append({"case": name, "round": raw.get("round", ""), "result": "fail", "why_failed": f"analysis error: {e!r}"})
        for n in case.notes:
            if n.startswith("rounds_not_run"):
                missing.append(f"{name}: rounds from {n.split()[1]} not run (frame budget)")
    with open(os.path.join(run, "rounds.csv"), "w", newline="") as f:
        w = csv.writer(f)
        w.writerow(COLUMNS)
        for r in rows:
            w.writerow([fmt(r.get(c)) for c in COLUMNS])
    kind = ""
    p = os.path.join(run, "output-kind.txt")
    if os.path.isfile(p):
        with open(p) as f:
            kind = f.read().strip()
    lines = [
        "T-CRASH on file I/O under the systemd units (scripts/crash-test.sh, D-068 j)",
        f"host: {platform.system()} {platform.release()}, {os.cpu_count()} CPUs; evidence class: target only when run on the target machine",
        f"output: {kind or 'unknown'}",
        "stale or frozen layers: refused by the core's FrameId and RunId check on every layer (T-IPC), not measured here",
        "",
        f"{'case':22} {'n':>3} {'fail':>4}  {'restart ms p50/p95/max':>24}  {'graphics back ms p50/p95/max':>30}",
    ]
    by_case = {}
    for r in rows:
        by_case.setdefault(r["case"], []).append(r)
    for name, rs in by_case.items():
        fails = sum(1 for r in rs if r.get("result") == "fail")

        def trio(key):
            v = [r.get(key) for r in rs if isinstance(r.get(key), float)]
            return "/".join(fmt(pct(v, p)) or "-" for p in (50, 95, 100))

        lines.append(f"{name:22} {len(rs):>3} {fails:>4}  {trio('restart_ms'):>24}  {trio('graphics_back_ms'):>30}")
        if name.startswith("vcore"):
            lines.append(f"{'':22}   vcore gap ms {trio('vcore_gap_ms')}, render re-attach ms {trio('render_reattach_ms')}, vcore_stale alarm ms {trio('vcore_stale_alarm_ms')}")
        if name == "supervisor-stop":
            lines.append(f"{'':22}   watchdog kill after SIGSTOP, ms {trio('watchdog_kill_ms')} (graphics back is counted from it)")
        for r in rs:
            if r.get("result") == "fail":
                lines.append(f"{'':22}   round {r['round']}: {r.get('why_failed')}")
    failed = sum(1 for r in rows if r.get("result") == "fail")
    lines.append("")
    for m in missing:
        lines.append(f"NOT RUN: {m}")
    if failed:
        verdict, code = f"FAIL: {failed} of {len(rows)} rounds failed a threshold", 1
    elif missing or not rows:
        verdict, code = f"INCOMPLETE: {len(rows)} rounds reported, some not run", 4
    else:
        verdict, code = f"PASS: all {len(rows)} rounds", 0
    lines.append(verdict)
    with open(os.path.join(run, "summary.txt"), "w") as f:
        f.write("\n".join(lines) + "\n")
    return code


def main(argv):
    if len(argv) == 3 and argv[1] == "png":
        png(argv[2])
        return 0
    if len(argv) == 3 and argv[1] == "baseline":
        return baseline(argv[2])
    if len(argv) == 3 and argv[1] == "analyse":
        return analyse(argv[2])
    print(__doc__.split("\n\n")[1], file=sys.stderr)
    return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv))
