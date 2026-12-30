#!/usr/bin/env python3
"""scripts/crash-test-report.py: the analysis of scripts/crash-test.sh
(docs/ACCEPTANCE.md T-CRASH, D-068 j). Python standard library only; tooling,
never on the live path.

  crash-test-report.py png <file>          the test's floor logo (64x64 RGBA)
  crash-test-report.py baseline <case dir> "file: ..." or "null: ..." (the
                                           output kind the cases use: file
                                           only when the output kept time
                                           and the render's layer was used
                                           on at least 80 % of the frames,
                                           D-073 a; otherwise null and why)
  crash-test-report.py analyse <run dir>   rounds.csv and summary.txt; exit 0
                                           every round passed, 1 a round failed
                                           a threshold or lacked evidence, 4 the
                                           run does not hold the manifest's
                                           rounds (INCOMPLETE)

Inputs per case (cases/<name>/): rounds-raw.csv (the shell's record of each
event), sample.csv (`notele-supervisor sample`: every heartbeat change of
the core, render, control and supervisor), report/frames.csv (the core's
per-tick records, when its run ended by itself), supervisor-events.jsonl.
Every time is CLOCK_MONOTONIC ns.

Per round, thresholds exactly as ACCEPTANCE T-CRASH (D-068 j):
  missed   zero missed output frames in [event - 1 s, event + 5 s] (the stop
           and start case: to start + 5 s): every expected tick of the
           window present, by tick (a record counts when its ideal or
           actual time is in the window; a missing tick counts when its
           ideal time is within one period of the window, so a lost first
           or last tick is never discarded; frames.csv must reach past
           both), no frame flagged ring miss, output error or present late,
           latency (tick - frame) constant, and no rise of the core's own
           present-late, slipped, ring-miss or output-error counters, each
           on its own; the counters must first be valid evidence, all
           present and never going back in the sampler rows bracketing the
           window, or the round is incomplete;
  core     the core's pid, RunId and NRestarts unchanged, from the samples
           bracketing the window and the unit's MainPID and NRestarts;
  graphics render, supervisor and systemd cases: every graphics outage (from
           the first output frame not fully shown to the first fully shown
           again, frames.csv) at most 2 s; the stop and start case counts
           from the start; a frozen supervisor's graphics stay fully shown
           from SIGSTOP to the watchdog's kill (journal.json's monotonic
           stamp; without that record the round is incomplete); control
           cases: every output frame of the window fully shown and one
           render throughout.
A frame is fully shown when frames.csv says the core used its layer and the
render's own counters (9, 10) prove that layer fully shown; the proof has
the render's 100 ms beat as its grain, so outages err long.
Evidence that does not cover a window (no frames.csv for it, sampler rows
not bracketing both edges, a gap over 50 ms in the core's or 250 ms in the
render's rows, a run change, a counter going back, a sampler row that is
not one whole sample or a header that is not the sampler's) makes the round
`incomplete`, which fails it; it never passes.
The run must hold exactly the manifest's cases and rounds (manifest.json,
written before the first case; each case closed by its `complete` marker),
all of the manifest's attempt (the markers and rounds-raw.csv rows carry its
id); otherwise the verdict is INCOMPLETE (exit 4). A run made before
manifest.json existed has one rebuilt from crash-test.log, flagged; that,
and a manifest without an attempt id, needs exactly one run banner in
crash-test.log (more: INCOMPLETE, ambiguous attempts).
vcore cases (D-068 h) are reported values: the output gap of the core's
restart, the render's re-attach time, the time to `vcore_stale`.
The idle case (round 4) is reported too: one window with no event, its
output frames, ring-miss (black) frames, missed frames and seconds of host
pressure (sys/sys.csv).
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
# D-073 a, b: `auto` picks a file output only when the baseline used the
# render's layer on at least this share of its output frames. The harness's
# choice of output kind, not a gate: no round's verdict reads it.
LAYER_USE_MIN_PCT = 80
LAYER_USE_WHY = ("beside this file output the render does not keep up on this host, "
                 "so a file output would measure the host's CPU, not the crash")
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


def layer_use(cdir):
    """(used, of): the output frames of a case's frames.csv on which the core
    used the render's layer, and how many it holds; None without one."""
    recs = read_frames(os.path.join(cdir, "report", "frames.csv"))
    if not recs:
        return None
    return sum(1 for r in recs if r["layer_result"] == LAYER_USED), len(recs)


def layer_use_ok(used, of):
    """D-073 a: the render's layer used on at least LAYER_USE_MIN_PCT % of the
    output frames (whole numbers: 80 % of 5394 frames needs 4316)."""
    return of > 0 and used * 100 >= LAYER_USE_MIN_PCT * of


def pct_floor(used, of):
    """A share in % to one decimal, rounded down, so a share under the
    minimum never prints as the minimum."""
    return f"{math.floor(used * 1000 / of) / 10:.1f}" if of else "0.0"


def layer_share(used, of):
    """The share as the baseline line and the warning give it:
    <used> of <of> (<pct> %, at least|under 80 %)."""
    return f"{used} of {of} ({pct_floor(used, of)} %, {'at least' if layer_use_ok(used, of) else 'under'} {LAYER_USE_MIN_PCT} %)"


def baseline(cdir):
    """The output kind the cases use, one line: "file: ..." only when the
    baseline's output kept time (no missing tick, no flagged frame, one
    latency) and the render's layer was used on at least 80 % of its output
    frames (D-073 a); otherwise "null: ..." and why."""
    recs = read_frames(os.path.join(cdir, "report", "frames.csv"))
    if not recs:
        print("null: the baseline wrote no frames.csv, so the output could not be shown to keep up")
        return 0
    gaps, flagged, latency = bad_frames(recs)
    late = sum(1 for r in recs if r["flags"] & FLAG_PRESENT_LATE)
    used = sum(1 for r in recs if r["layer_result"] == LAYER_USED)
    of = len(recs)
    share = layer_share(used, of)
    timing_ok = gaps == 0 and flagged == 0 and len(latency) == 1
    if timing_ok and layer_use_ok(used, of):
        print(f"file: the 60 s baseline with a ProRes HQ file output had 0 late or missed of {len(recs)} output frames; "
              f"the render's layer was used on {share}")
    elif timing_ok:
        print(
            f"null: the 60 s baseline with a ProRes HQ file output had 0 late or missed of {len(recs)} output frames, "
            f"but the render's layer was used on {share}: {LAYER_USE_WHY}"
        )
    else:
        print(
            f"null: the baseline with a ProRes HQ file output had {gaps} missing ticks and {flagged} flagged frames "
            f"({late} present late) of {len(recs)}, latency values {latency}; the render's layer was used on {share}; "
            "a file output would be measured, not the crash"
        )
    return 0


def forced_file_warning(run):
    """D-073 c: the summary's one line for a run forced to a file output whose
    baseline did not show the render keeping up beside it; "" otherwise."""
    got = layer_use(os.path.join(run, "cases", "baseline"))
    if got is None:
        return ("WARNING: output forced to file, and the baseline wrote no frames.csv, so whether the render keeps up "
                "beside this file output on this host is unknown")
    used, of = got
    if layer_use_ok(used, of):
        return ""
    return (f"WARNING: output forced to file, but in the baseline the render's layer was used on {layer_share(used, of)}: "
            "this run measures the file encoder's CPU load, not the crash")


SAMPLE_HEAD = ["mono_ns", "role", "pid", "run", "state", "count", "last_frame", "at"] + [f"c{k}" for k in range(16)]
# The roles `notele-supervisor sample` writes (crates/engine/src/supervisor/sample.rs).
SAMPLE_ROLES = ("vid", "ren", "ctl", "sup")


def read_sample(path):
    """sample.csv rows by role: dicts with ints (None for empty cells)."""
    return read_sample_checked(path)[0]


def read_sample_checked(path):
    """(rows by role, errors). A row that is not one whole sample (too few
    or too many fields, a field that is not a number) is not dropped
    silently: it is kept in `errors` as (role, mono_ns, why), role or time
    None when they cannot be read, and so is a header that is not the
    sampler's (role and time None: the whole file). A role that is empty,
    missing or not one of the sampler's is unknown (None), so its error
    stands against a window of any role, and it is an error even on a row
    of full width (re-review 5 N12). A window whose bracketing samples
    overlap an error is not covered (review r6 N9)."""
    by, errors = {}, []
    if not os.path.isfile(path):
        return by, errors
    with open(path, newline="") as f:
        rd = csv.reader(f)
        head = next(rd, None)
        if not head:
            return by, errors
        if head != SAMPLE_HEAD:
            missing = [c for c in SAMPLE_HEAD if c not in head]
            errors.append((None, None, f"sample.csv's header is not the sampler's ({'missing ' + ', '.join(missing) if missing else 'columns out of order or extra'})"))

        def num(s):
            return int(s) if s != "" else None

        for line, row in enumerate(rd, start=2):
            role = row[1] if len(row) > 1 and row[1] in SAMPLE_ROLES else None
            try:
                mono = int(row[0]) if row else None
            except ValueError:
                mono = None
            if role is None:
                given = repr(row[1]) if len(row) > 1 else "none"
                errors.append((None, mono, f"sample.csv line {line}: role {given} is not one of the sampler's ({', '.join(SAMPLE_ROLES)})"))
                continue
            if len(row) != len(SAMPLE_HEAD):
                errors.append((role, mono, f"sample.csv line {line}: {len(row)} fields, not {len(SAMPLE_HEAD)}"))
                continue
            try:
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
            except ValueError as e:
                errors.append((role, mono, f"sample.csv line {line}: {e}"))
                continue
            by.setdefault(row[1], []).append(r)
    return by, errors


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


# A sampler record gap larger than this (per role) breaks coverage: the core
# beats every output frame (16.7 ms), the render every 100 ms between frames
# (250 ms is its hung limit, SPEC §3.3).
MAX_GAP_NS = {"vid": 50_000_000, "ren": 250_000_000}
# Graphics on air through a frozen supervisor (F6): the outage may start this
# much before the watchdog's kill, the render's 100 ms beat granularity of
# the "fully shown" proof plus a frame or two.
FREEZE_TOLERANCE_NS = 150_000_000
# How far after the event the report looks for graphics to come back.
RECOVERY_SCAN_NS = 10_000_000_000
# A second of host pressure worth naming beside a round (round 4): memory
# or io "some" stall above this share of the second (sys/sys.csv).
PRESSURE_PCT = 10.0


def read_sys(path):
    """sys/sys.csv rows (crash-test-sys.py sample) as dicts of floats."""
    out = []
    if not os.path.isfile(path):
        return out
    with open(path, newline="") as f:
        for r in csv.DictReader(f):
            try:
                out.append({k: float(v) for k, v in r.items()})
            except (TypeError, ValueError):
                continue
    return out


def pressured(sys_rows, t0, t1):
    """The seconds in [t0, t1] with memory or io "some" pressure above
    PRESSURE_PCT: [(mono_ns, mem_some, io_some), ...]."""
    return [
        (int(r["mono_ns"]), r["mem_some_pct"], r["io_some_pct"])
        for r in sys_rows
        if t0 <= r["mono_ns"] <= t1 + 1e9 and (r["mem_some_pct"] > PRESSURE_PCT or r["io_some_pct"] > PRESSURE_PCT)
    ]


def ring_miss_runs(frames):
    """Runs of output frames flagged ring miss (black went out):
    [(first frame, last frame, first tick time, last tick time), ...]."""
    runs, cur = [], None
    for r in frames:
        if r["flags"] & FLAG_RING_MISS:
            t = r["tick_actual"] or r["tick_ideal"]
            if cur and r["tick"] == cur[4] + 1:
                cur = (cur[0], r["frame"], cur[2], t, r["tick"])
            else:
                if cur:
                    runs.append(cur[:4])
                cur = (r["frame"], r["frame"], t, t, r["tick"])
    if cur:
        runs.append(cur[:4])
    return runs


class Case:
    def __init__(self, cdir):
        self.dir = cdir
        self.name = os.path.basename(cdir)
        self.frames = read_frames(os.path.join(cdir, "report", "frames.csv"))
        self.sample, self.sample_errors = read_sample_checked(os.path.join(cdir, "sample.csv"))
        # The core run that wrote frames.csv: the one with the most heartbeats
        # inside frames.csv's span of output times (a core beats once per
        # output frame; its last beat, at STOPPED, carries no frame, and the
        # sampler may miss the beat of the last frame itself).
        self.frames_run = None
        if self.frames:
            t0 = self.frames[0]["present_end"] or self.frames[0]["tick_actual"]
            t1 = (self.frames[-1]["present_end"] or self.frames[-1]["tick_actual"]) + 5 * PERIOD_NS
            per = {}
            for v in self.sample.get("vid", []):
                if v["at"] and t0 <= v["at"] <= t1 and v["run"] is not None:
                    per[v["run"]] = per.get(v["run"], 0) + 1
            if per:
                self.frames_run = max(per, key=per.get)
        self.events = read_events(os.path.join(cdir, "supervisor-events.jsonl"))
        self.watchdog_kills = read_watchdog(os.path.join(cdir, "journal.json"))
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
        self.closed = os.path.isfile(os.path.join(cdir, "complete"))
        self.complete = ""
        if self.closed:
            with open(os.path.join(cdir, "complete")) as f:
                self.complete = f.read().split()
        self.sys = read_sys(os.path.join(os.path.dirname(os.path.dirname(cdir)), "sys", "sys.csv"))
        self._full = None

    def rows(self, role, t0=None, t1=None):
        rs = self.sample.get(role, [])
        return [r for r in rs if r["pid"] is not None and (t0 is None or r["mono"] >= t0) and (t1 is None or r["mono"] <= t1)]

    def bracket(self, role, w0, w1):
        """(rows, why): the sampler rows of `role` from the last one at or
        before `w0` to the first one at or after `w1`, when they cover the
        window: both edges bracketed, no gap over MAX_GAP_NS, one pid and
        run, counters never going back. `why` says what is missing."""
        for erole, emono, why in self.sample_errors:
            if emono is None and erole in (None, role):
                return None, f"{role} samples not readable ({why})"
        rs = self.rows(role)
        before = [r for r in rs if r["mono"] <= w0]
        after = [r for r in rs if r["mono"] >= w1]
        if not before:
            return None, f"no {role} sample at or before the window's start"
        if not after:
            return None, f"no {role} sample at or after the window's end (the sampler stopped?)"
        lo, hi = before[-1]["mono"], after[0]["mono"]
        for erole, emono, why in self.sample_errors:
            if erole not in (None, role):
                continue
            if emono is None or lo <= emono <= hi:
                return None, f"a {role} sample not readable in the window ({why})"
        span = [r for r in rs if lo <= r["mono"] <= hi]
        gap = max((b["mono"] - a["mono"] for a, b in zip(span, span[1:])), default=0)
        if gap > MAX_GAP_NS[role]:
            return None, f"a {gap / 1e6:.0f} ms gap in the {role} samples"
        return span, ""

    def full(self):
        """Frame ids proven fully shown by the render's own counters, per
        core run: {run: [(lo, hi), ...]} (inclusive). Between two beats of
        one render whose fully-shown count (counter 9) grew exactly as its
        committed count (counter 1), every frame it committed, the ids after
        the first beat's last committed frame up to the second's, was fully
        shown; each beat's newest fully shown frame (counter 10) is too."""
        if self._full is not None:
            return self._full
        out = {}
        by_pid = {}
        for r in self.rows("ren"):
            by_pid.setdefault(r["pid"], []).append(r)
        for rs in by_pid.values():
            for a, b in zip(rs, rs[1:]):
                if a["run"] != b["run"] or a["last_frame"] is None or b["last_frame"] is None:
                    continue
                dc = (b["c"][R_COMMITTED] or 0) - (a["c"][R_COMMITTED] or 0)
                df = (b["c"][R_FULL] or 0) - (a["c"][R_FULL] or 0)
                if dc > 0 and dc == df and b["last_frame"] > a["last_frame"]:
                    out.setdefault(b["run"], []).append((a["last_frame"] + 1, b["last_frame"]))
            for r in rs:
                if (r["c"][R_FULL] or 0) > 0 and (r["c"][R_LAST_FULL] or 0) > 0:
                    f = r["c"][R_LAST_FULL] - 1
                    out.setdefault(r["run"], []).append((f, f))
        self._full = out
        return out

    def shown(self, rec):
        """An output frame was fully shown: the core used its layer and the
        render's counters prove that layer fully shown (F4)."""
        if rec["layer_result"] != LAYER_USED or self.frames_run is None:
            return False
        return any(lo <= rec["frame"] <= hi for lo, hi in self.full().get(self.frames_run, []))


def read_watchdog(path):
    """CLOCK_MONOTONIC ns of systemd's "Watchdog timeout" lines for the
    supervisor (the journal's own monotonic stamp), from `journalctl -o
    json`; [] when the journal was not kept as JSON (a run before r3)."""
    out = []
    if not os.path.isfile(path):
        return out
    with open(path) as f:
        for line in f:
            try:
                e = json.loads(line)
            except ValueError:
                continue
            msg = e.get("MESSAGE")
            if isinstance(msg, str) and "Watchdog timeout" in msg and "notele-supervisor" in str(e.get("UNIT", e.get("USER_UNIT", ""))) + msg:
                try:
                    out.append(int(e["__MONOTONIC_TIMESTAMP"]) * 1000)
                except (KeyError, ValueError, TypeError):
                    continue
    return sorted(out)


def rec_time(r):
    return r["tick_actual"] or r["tick_ideal"]


def rec_ideal(r):
    return r["tick_ideal"] or rec_time(r)


# How far a tick's actual output time can be from its ideal one and still
# be output: the core flags PRESENT_LATE past one period (review r6 N2).
EDGE_SLACK_NS = PERIOD_NS


def frames_bracket(case, w0, w1):
    """(before, records, after, why). One time convention, by tick (review
    r6 N2): a record is in the window when its ideal or its actual output
    time is; coverage needs a record whose ideal time is more than one
    period before `w0` and one more than one period after `w1` (so a lost
    tick near either edge shows as a gap), and the window's core run to be
    frames.csv's."""
    if not case.frames:
        return None, None, None, "no frames.csv"
    recs = [r for r in case.frames if w0 <= rec_ideal(r) <= w1 or w0 <= rec_time(r) <= w1]
    before = [r for r in case.frames if rec_ideal(r) < w0 - EDGE_SLACK_NS]
    after = [r for r in case.frames if rec_ideal(r) > w1 + EDGE_SLACK_NS]
    if not recs:
        return None, None, None, "frames.csv has no record in the window"
    if not before or not after:
        return None, None, None, "frames.csv does not reach past both edges of the window"
    inside = {v["run"] for v in case.rows("vid", w0, w1)}
    if case.frames_run is None or inside != {case.frames_run}:
        return None, None, None, "frames.csv is from another core run than the window's"
    return before[-1], recs, after[0], ""


def frames_cover(case, w0, w1):
    """(records, why): frames.csv's records in the window when they cover
    it ([`frames_bracket`])."""
    _, recs, _, why = frames_bracket(case, w0, w1)
    return recs, why


def window_gaps(case, before, after, w0, w1):
    """Missing ticks of the window: across every record from `before` to
    `after`, each tick absent from frames.csv whose ideal time is within
    one period of the window (its actual time could fall inside), so a gap
    touching either edge is counted, never discarded (review r6 N2)."""
    seq = [r for r in case.frames if before["tick"] <= r["tick"] <= after["tick"]]
    missing = 0
    for a, b in zip(seq, seq[1:]):
        n = b["tick"] - a["tick"]
        if n <= 1:
            continue
        ta, tb = rec_ideal(a), rec_ideal(b)
        for k in range(1, n):
            t = ta + (tb - ta) * k / n
            if w0 - EDGE_SLACK_NS <= t <= w1 + EDGE_SLACK_NS:
                missing += 1
    return missing


BAD_COUNTERS = {V_PRESENT_LATE: "present late", V_SLIPPED: "slipped", V_RING_MISS: "ring miss", V_OUTPUT_ERRORS: "output errors"}


def core_counters(case, w0, w1):
    """(rows, rises, why): the core's own counters over the window, checked
    before either evidence branch (review r6 N3): the sampler rows
    bracketing the window ([`Case.bracket`]), every one of the 16 counters
    present in every row and never going back between adjacent rows of one
    core run. `rises`: each bad-frame counter's rise on its own (no
    counter's fall can offset another's rise). `why` non-empty: the
    evidence is missing or invalid, so the round is incomplete."""
    vs, why = case.bracket("vid", w0, w1)
    if vs is None:
        return None, None, why
    for v in vs:
        gone = [i for i in range(16) if v["c"][i] is None]
        if gone:
            return None, None, f"core counter {gone[0]} missing in the sample at {v['mono']}"
    rises = dict.fromkeys(BAD_COUNTERS, 0)
    for a, b in zip(vs, vs[1:]):
        if (a["pid"], a["run"]) != (b["pid"], b["run"]):
            continue    # a new core run counts from 0
        for i in range(16):
            if b["c"][i] < a["c"][i]:
                return None, None, f"core counter {i} went back ({a['c'][i]} to {b['c'][i]})"
        for i in BAD_COUNTERS:
            rises[i] += b["c"][i] - a["c"][i]
    return vs, rises, ""


def missed_in(case, w0, w1):
    """(missed, source, detail); missed None = not covered (incomplete).
    The core's counters must be valid evidence first ([`core_counters`]);
    then from frames.csv the whole expected tick sequence of the window
    (edges included), with any rise of a bad-frame counter failing too,
    or, without frames.csv, from the counters alone."""
    vs, rises, cwhy = core_counters(case, w0, w1)
    if vs is None:
        return None, "none", f"core counters not valid evidence: {cwhy}"
    bad = sum(rises.values())
    rose = ", ".join(f"{BAD_COUNTERS[i]} +{n}" for i, n in rises.items() if n)
    before, recs, after, why = frames_bracket(case, w0, w1)
    if recs is not None:
        _, flagged, latency = bad_frames(recs)
        gaps = window_gaps(case, before, after, w0, w1)
        detail = f"{len(recs)} frames, {gaps} missing ticks, {flagged} flagged, latency {latency}"
        missed = gaps + flagged + (0 if len(latency) == 1 else 1)
        if bad:
            detail += f"; the core's own counters rose by {bad} ({rose})"
            missed = max(missed, bad)
        return missed, "frames.csv", detail
    if len({(v["pid"], v["run"]) for v in vs}) != 1:
        return None, "none", f"{why}; the core's pid or run changed inside the window"
    a, b = vs[0], vs[-1]
    expected = round((b["at"] - a["at"]) / PERIOD_NS)
    out = b["c"][V_OUTPUT] - a["c"][V_OUTPUT]
    short = max(0, expected - out - 1)
    lat = {v["c"][V_OUTPUT] - (v["last_frame"] or 0) for v in vs if v["last_frame"] is not None}
    missed = bad + short + (0 if len(lat) <= 1 else 1)
    return missed, "sampler", f"{out} frames out of {expected} expected, {bad} flagged{' (' + rose + ')' if rose else ''} ({why})"


def core_identity(case, raw, w0, w1):
    """(ok, detail); ok None = not covered (incomplete): the core's pid and
    run from the samples bracketing the window, and the shell's MainPID and
    NRestarts before and after."""
    vs, why = case.bracket("vid", w0, w1)
    if vs is None:
        return None, why, "", ""
    ids = {(v["pid"], v["run"]) for v in vs}
    rb, ra = vs[0]["run"], vs[-1]["run"]
    ok = (
        len(ids) == 1
        and raw["core_pid_before"] == raw["core_pid_after"]
        and raw["core_nrestarts_before"] == raw["core_nrestarts_after"]
        and raw["core_pid_before"] == str(vs[0]["pid"])
    )
    detail = f"pid {raw['core_pid_before']}->{raw['core_pid_after']}, NRestarts {raw['core_nrestarts_before']}->{raw['core_nrestarts_after']}, sampled {sorted(ids)}"
    return ok, detail, rb, ra


def outages(case, t_from, t_until):
    """(list of (start, end), why) over frames.csv from `t_from`: each run of
    output frames not fully shown, start = the first such frame's output
    time, end = the next fully shown frame's (None: not back by `t_until`).
    `why` non-empty: frames.csv does not cover the span."""
    recs, why = frames_cover(case, t_from, t_until)
    if recs is None:
        return None, why
    out, start = [], None
    for r in recs:
        t = r["present_end"] or r["tick_actual"]
        if case.shown(r):
            if start is not None:
                out.append((start, t))
                start = None
        elif start is None:
            start = t
    if start is not None:
        out.append((start, None))
    return out, ""


def analyse_idle(case, raw):
    """The idle case (round 4): no event, one window from t_event_ns to
    t_ref_ns. Reported, never gated: output frames, ring-miss (black)
    frames, missed frames, pressure seconds; incomplete when frames.csv
    does not cover the window."""
    w0, w1 = int(raw["t_event_ns"]), int(raw["t_ref_ns"])
    row = {
        "case": raw["case"],
        "round": raw["round"],
        "t_event_ns": w0,
        "t_ref_ns": w1,
        "core_pid_before": raw["core_pid_before"],
        "core_pid_after": raw["core_pid_after"],
        "core_nrestarts_before": raw["core_nrestarts_before"],
        "core_nrestarts_after": raw["core_nrestarts_after"],
        "idle_s": round((w1 - w0) / 1e9),
    }
    hot = pressured(case.sys, w0, w1)
    row["pressure_seconds"] = len(hot) if case.sys else None
    row["pressure_detail"] = " ".join(f"{(t - w0) / 1e9:+.0f}s:mem{m:.0f}/io{i:.0f}" for t, m, i in hot[:12])
    before, recs, after, why = frames_bracket(case, w0, w1)
    if recs is None:
        row["result"], row["why_failed"] = "incomplete", f"idle window not covered: {why}"
        return row
    _, flagged, latency = bad_frames(recs)
    gaps = window_gaps(case, before, after, w0, w1)
    row["idle_frames"] = len(recs)
    row["ring_miss_frames"] = sum(1 for r in recs if r["flags"] & FLAG_RING_MISS)
    row["missed_frames"] = gaps + flagged + (0 if len(latency) == 1 else 1)
    row["missed_source"] = "frames.csv"
    row["missed_detail"] = f"{len(recs)} frames, {gaps} missing ticks, {flagged} flagged, latency {latency}"
    ok, cdetail, rb, ra = core_identity(case, raw, w0, w1)
    row["core_ok"], row["core_run_before"], row["core_run_after"] = ok, rb, ra
    row["result"] = "reported"
    row["why_failed"] = "" if ok else f"note: core identity {cdetail}"
    return row


def analyse_round(case, raw):
    name = raw["case"]
    if name == "idle":
        return analyse_idle(case, raw)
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
    why, gaps = [], []
    if raw.get("recovered") != "1":
        why.append(raw.get("note") or "not recovered")
    vcore = group == "vcore"
    role = {"render": "render", "control": "control", "clean": "control"}.get(group, "render")
    ready = first_event(case.events, t_ref, lambda e: e.get("event") == "ready" and e.get("role") == role)
    row["restart_ms"] = (ready["t_ns"] - t_ref) / 1e6 if ready else None
    if group in ("supervisor", "systemctl"):
        st = first_event(case.events, t_ev, lambda e: e.get("event") == "supervisor_start")
        row["supervisor_start_ms"] = (st["t_ns"] - t_ev) / 1e6 if st else None
    if name == "supervisor-stop":
        kills = [k for k in case.watchdog_kills if t_ev < k < w1]
        if kills:
            row["watchdog_kill_ms"], row["watchdog_source"] = (kills[0] - t_ev) / 1e6, "journal"
        else:
            # Diagnostic only (review r5 R6): without the journal's kill the
            # graphics cannot be shown to have stayed on air through the
            # freeze, so the round is incomplete.
            st = first_event(case.events, t_ev, lambda e: e.get("event") == "supervisor_start")
            row["watchdog_kill_ms"] = (st["t_ns"] - t_ev) / 1e6 if st else None
            row["watchdog_source"] = (
                "upper bound: the new supervisor's start (no watchdog kill in journal.json)"
                if st
                else "none: no watchdog kill in journal.json and no supervisor_start"
            )
            gaps.append("graphics through the freeze not shown: journal.json has no watchdog kill after the SIGSTOP")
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
                gaps.append("no core restart seen in the sampler")
        stale = first_event(case.events, t_ev, lambda e: e.get("event") == "alarm" and e.get("alarm") == "vcore_stale")
        row["vcore_stale_alarm_ms"] = (stale["t_ns"] - t_ev) / 1e6 if stale and stale["t_ns"] < w1 else None
        if name == "vcore-stop":
            frozen = case.rows("vid", t_ev - 200_000_000, w1)
            if frozen:
                ats = [v["at"] for v in frozen]
                row["vcore_gap_ms"] = max((b - a for a, b in zip(ats, ats[1:])), default=0) / 1e6
            if row["vcore_stale_alarm_ms"] is None:
                why.append("no vcore_stale alarm")
    # The render's own R2 degrade (SPEC §5.4) inside the window, counted so
    # a failure can be told apart; a render started inside the window counts
    # from 0 (its first beat already carries its start-up misses).
    by_pid = {}
    for r in case.rows("ren", w0, w1):
        by_pid.setdefault(r["pid"], []).append(r)
    earlier = {r["pid"]: r for r in case.rows("ren", None, w0)}

    def grew(i):
        return sum((rs[-1]["c"][i] or 0) - ((earlier[p]["c"][i] or 0) if p in earlier else 0) for p, rs in by_pid.items())

    row["render_degraded_in_window"] = grew(R_DEGRADED_ENTRIES)
    row["render_late_in_window"] = grew(R_LATE)
    hot = pressured(case.sys, w0, w1)
    row["pressure_seconds"] = len(hot) if case.sys else None
    row["pressure_detail"] = " ".join(f"{(t - t_ev) / 1e9:+.0f}s:mem{m:.0f}/io{i:.0f}" for t, m, i in hot[:12])
    missed, src, detail = missed_in(case, w0, w1)
    row["missed_frames"], row["missed_source"], row["missed_detail"] = missed, src, detail
    if not vcore:
        row["missed_ok"] = missed == 0
        if missed is None:
            gaps.append(f"missed output frames not covered: {detail}")
        elif missed:
            why.append(f"{missed} missed output frames ({detail})")
        ok, cdetail, rb, ra = core_identity(case, raw, w0, w1)
        row["core_ok"], row["core_run_before"], row["core_run_after"] = ok, rb, ra
        if ok is None:
            gaps.append(f"core identity not covered: {cdetail}")
        elif not ok:
            why.append(f"core changed: {cdetail}")
    if group == "clean":
        # Nothing is taken in CLEAN: the checks are the shell's (the core's
        # mix disabled again by the restarted control, NORMAL working).
        row["graphics_detail"] = "CLEAN restored and sent to the core again" if raw.get("recovered") == "1" else raw.get("note", "")
    elif group == "control":
        # F5: every output frame in the window used and fully shown, one
        # render pid from before the window to after it.
        rs, rwhy = case.bracket("ren", w0, w1)
        outs, owhy = outages(case, w0, w1)
        if outs is None or rs is None:
            gaps.append(f"graphics not covered: {owhy or rwhy}")
        else:
            pids = {r["pid"] for r in rs}
            recs, _ = frames_cover(case, w0, w1)
            bad = [r["frame"] for r in recs if not case.shown(r)]
            row["graphics_ok"] = len(pids) == 1 and not bad
            row["outage_ms"] = sum(((e or w1) - s) for s, e in outs) / 1e6
            if len(pids) != 1:
                why.append(f"graphics changed: the render changed ({len(pids)} pids)")
            if bad:
                why.append(f"graphics changed: {len(bad)} output frames not fully shown (frames {bad[:8]}{' ...' if len(bad) > 8 else ''})")
            row["graphics_detail"] = f"{len(recs)} output frames, {len(recs) - len(bad)} fully shown, render pids {sorted(pids)}"
    else:
        # F4, F6: the graphics outage from frames.csv, up to 10 s after the
        # event or to 250 ms before the next round's event, whichever is
        # first (the frames after the render's last beat before that kill
        # cannot be proven fully shown: the proof's grain is that beat).
        nxt = int(raw.get("_next_event_ns") or 0)
        scan_end = t_ev + RECOVERY_SCAN_NS if not nxt else min(t_ev + RECOVERY_SCAN_NS, nxt - MAX_GAP_NS["ren"])
        outs, owhy = outages(case, t_ev, scan_end)
        if outs is None:
            if vcore:
                row["graphics_detail"] = f"not measured: {owhy} (a killed core's records die with it)"
            else:
                gaps.append(f"graphics not covered: {owhy}")
        else:
            back = None
            if outs:
                first = outs[0]
                row["event_to_outage_ms"] = (first[0] - t_ev) / 1e6
                if name == "systemctl-stop-start":
                    # The stop is intended: graphics count from the start.
                    gating = [((e or 0) - max(s, t_ref)) if e is not None else None for s, e in outs]
                else:
                    gating = [(e - s) if e is not None else None for s, e in outs]
                row["outage_ms"] = (max((g for g in gating if g is not None), default=0)) / 1e6 if None not in gating else None
                row["outages"] = len(outs)
                back = outs[-1][1]
                if None in gating:
                    if not vcore:
                        why.append(f"graphics not fully back within {(scan_end - t_ev) / 1e9:.1f} s of the event (before the next one)")
                elif not vcore and row["outage_ms"] > GRAPHICS_BACK_MS:
                    why.append(f"graphics outage {row['outage_ms']:.0f} ms (> {GRAPHICS_BACK_MS:.0f})")
                if name == "supervisor-stop" and row.get("watchdog_source") == "journal":
                    kill = t_ev + row["watchdog_kill_ms"] * 1e6
                    if first[0] < kill - FREEZE_TOLERANCE_NS:
                        why.append(f"graphics went off {(kill - first[0]) / 1e6:.0f} ms before the watchdog's kill (not on air through the freeze)")
            else:
                row["outage_ms"] = 0.0
                if not vcore and group != "control":
                    gaps.append("no outage seen: the event left no trace in frames.csv")
            if back is not None:
                row["graphics_back_ms"] = (back - t_ref) / 1e6
                row["graphics_source"] = "frames.csv"
            row["graphics_ok"] = None if vcore else not any("graphics" in w for w in why)
    if gaps:
        row["result"] = "incomplete"
        why = gaps + why
    elif why:
        row["result"] = "fail"
    else:
        row["result"] = "reported" if vcore else "pass"
    if why and hot:
        why.append(f"note: {len(hot)} seconds of host memory/io pressure above {PRESSURE_PCT:.0f} % in the window ({row['pressure_detail']})")
    if why and row["render_degraded_in_window"]:
        why.append(
            f"note: the render was late {row['render_late_in_window']} times and degraded "
            f"{row['render_degraded_in_window']} times in the window (its own R2 path, SPEC §5.4)"
        )
    row["why_failed"] = "; ".join(why)
    return row


COLUMNS = [
    "case", "round", "result", "t_event_ns", "t_ref_ns",
    "missed_frames", "missed_ok", "missed_source", "missed_detail",
    "core_ok", "core_pid_before", "core_pid_after", "core_run_before", "core_run_after",
    "core_nrestarts_before", "core_nrestarts_after",
    "restart_ms", "supervisor_start_ms", "watchdog_kill_ms", "watchdog_source",
    "outage_ms", "event_to_outage_ms", "graphics_back_ms", "outages",
    "graphics_ok", "graphics_source", "graphics_detail",
    "vcore_gap_ms", "render_reattach_ms", "vcore_stale_alarm_ms",
    "render_late_in_window", "render_degraded_in_window",
    "pressure_seconds", "pressure_detail",
    "idle_s", "idle_frames", "ring_miss_frames",
    "why_failed",
]


BANNER = "crash-test: run "


def banners(run):
    """The run banners in crash-test.log (one per attempt that wrote it)."""
    p = os.path.join(run, "crash-test.log")
    if not os.path.isfile(p):
        return []
    with open(p) as f:
        return [line for line in f if BANNER in line]


def read_manifest(run):
    """(manifest, note): manifest.json, or for a run made before it existed
    (b46d97c's crash-test.sh) one rebuilt from crash-test.log's first line
    `... crash-test: run <id>, <head>, <n> rounds of: <cases>`, with a note
    saying so; (None, why) when neither is there. A manifest carries the
    run's attempt id (review r5 R7); one without (made before r5) and a
    rebuilt one are accepted only when crash-test.log holds exactly one run
    banner, never a pick among attempts."""
    n_banners = len(banners(run))
    p = os.path.join(run, "manifest.json")
    if os.path.isfile(p):
        try:
            with open(p) as f:
                m = json.load(f)
            if not (isinstance(m.get("cases"), list) and isinstance(m.get("rounds"), int)):
                return None, "manifest.json lacks cases or rounds"
        except ValueError as e:
            return None, f"manifest.json unreadable: {e}"
        if isinstance(m.get("attempt"), str) and m["attempt"]:
            return m, ""
        if n_banners != 1:
            return None, f"ambiguous attempts: manifest.json has no attempt id and crash-test.log holds {n_banners} run banners"
        return m, "manifest.json has no attempt id (made before review r5); accepted: crash-test.log holds one run"
    p = os.path.join(run, "crash-test.log")
    if os.path.isfile(p):
        if n_banners > 1:
            return None, f"ambiguous attempts: no manifest.json and crash-test.log holds {n_banners} run banners"
        with open(p) as f:
            first = f.readline()
        mark = BANNER
        if mark in first and " rounds of: " in first:
            head, cases = first.split(" rounds of: ", 1)
            try:
                rounds = int(head.rsplit(",", 1)[1].strip())
            except (IndexError, ValueError):
                return None, "crash-test.log's first line has no round count"
            return {"cases": cases.split(), "rounds": rounds, "reconstructed": True}, (
                "manifest reconstructed from crash-test.log's first line (a run made before manifest.json existed); "
                "a case counts as closed when its case.txt ends with take_ready_s"
            )
    return None, "no manifest.json and no crash-test.log to rebuild one from"


def analyse(run):
    cases_dir = os.path.join(run, "cases")
    manifest, mnote = read_manifest(run)
    rows, missing, cases = [], [], {}
    if manifest is None:
        missing.append(mnote)
    expected = [] if manifest is None else [c for c in manifest["cases"] if c != "baseline"]
    present = sorted(n for n in os.listdir(cases_dir) if n != "baseline") if os.path.isdir(cases_dir) else []
    for extra in sorted(set(present) - set(expected)):
        if manifest is not None:
            missing.append(f"{extra}: a case directory the manifest does not list")
    for name in expected:
        cdir = os.path.join(cases_dir, name)
        if not os.path.isdir(cdir):
            missing.append(f"{name}: no case directory")
            continue
        case = Case(cdir)
        cases[name] = case
        closed = case.closed or (manifest.get("reconstructed") and any(n.startswith("take_ready_s") for n in case.notes))
        if not closed:
            missing.append(f"{name}: the case never closed (no complete marker)")
        attempt = manifest.get("attempt")
        if attempt:
            # Every piece of evidence is this attempt's (review r5 R7).
            if case.closed and attempt not in case.complete:
                missing.append(f"{name}: its complete marker is not this attempt's ({' '.join(case.complete) or 'empty'})")
            other = sorted({r.get("attempt") or "none" for r in case.raw if r.get("attempt") != attempt})
            if other:
                missing.append(f"{name}: rounds-raw.csv has rows of another attempt ({', '.join(other)})")
        if "up_failed" in case.notes:
            missing.append(f"{name}: the engine did not come up")
        seen = {}
        for raw in case.raw:
            seen[raw.get("round", "")] = seen.get(raw.get("round", ""), 0) + 1
        want = manifest.get("case_rounds", {}).get(name, manifest["rounds"])
        for k in range(1, want + 1):
            n = seen.get(str(k), 0)
            if n == 0:
                missing.append(f"{name}: round {k} missing")
            elif n > 1:
                missing.append(f"{name}: round {k} recorded {n} times")
        for k in sorted(set(seen) - {str(k) for k in range(1, want + 1)}):
            missing.append(f"{name}: round {k!r} is not one the manifest asked for")
        # Each round's analysis stops at the next round's event.
        times = sorted(int(r["t_event_ns"]) for r in case.raw if r.get("t_event_ns", "").isdigit())
        for raw in case.raw:
            t = int(raw["t_event_ns"]) if raw.get("t_event_ns", "").isdigit() else 0
            later = [x for x in times if x > t]
            raw["_next_event_ns"] = str(later[0]) if later else ""
        for raw in case.raw:
            if raw.get("case") != name:
                missing.append(f"{name}: a row for case {raw.get('case')!r}")
                continue
            try:
                rows.append(analyse_round(case, raw))
            except (KeyError, ValueError, TypeError, IndexError) as e:
                rows.append({"case": name, "round": raw.get("round", ""), "result": "incomplete", "why_failed": f"analysis error: {e!r}"})
        for n in case.notes:
            if n.startswith("rounds_not_run"):
                missing.append(f"{name}: rounds from {n.split()[1]} not run (frame budget)")
    with open(os.path.join(run, "rounds.csv"), "w", newline="") as f:
        w = csv.writer(f)
        w.writerow(COLUMNS)
        for r in rows:
            w.writerow([fmt(r.get(c)) for c in COLUMNS])
    # output-kind.txt: line 1 the baseline's verdict; with --output-kind
    # null or file a line "forced: <kind> (...)" after it (D-071 h). A label
    # only: no rule reads it.
    kind, forced = "", ""
    p = os.path.join(run, "output-kind.txt")
    if os.path.isfile(p):
        with open(p) as f:
            got = f.read().strip().splitlines()
        kind = got[0].strip() if got else ""
        forced = next((ln[len("forced: "):].strip() for ln in got[1:] if ln.startswith("forced: ")), "")
    # The input's label only (D-069 f): NDI rounds are judged by the same
    # rules as file rounds. A manifest before D-069 has no input_kind: file.
    input_kind = (manifest or {}).get("input_kind", "file")
    lines = [
        f"T-CRASH on {'NDI input' if input_kind == 'ndi' else 'file I/O'} under the systemd units (scripts/crash-test.sh, D-068 j"
        + (", D-069 f)" if input_kind == "ndi" else ")"),
        f"input_kind = {input_kind}",
    ]
    # The file input's loop layout, a label only (D-071 d): a manifest from
    # before D-071 has none, and its loop was streamed.
    if input_kind != "ndi":
        lines.append(f"input: file, loop layout {(manifest or {}).get('loop_layout') or 'stream'}")
    lines += [
        f"host: {platform.system()} {platform.release()}, {os.cpu_count()} CPUs; evidence class: target only when run on the target machine",
        f"output: {forced.split()[0]} (forced by --output-kind, D-071 h; the baseline said: {kind or 'unknown'})" if forced
        else f"output: {kind or 'unknown'}",
    ]
    # D-073 c: a forced file output whose baseline's render did not keep up
    # beside it gets one warning line (a label only: no rule reads it).
    warn = forced_file_warning(run) if forced.split()[:1] == ["file"] else ""
    if warn:
        lines.append(warn)
    lines += [
        "graphics: the outage (first output frame not fully shown to the first fully shown again, frames.csv) gates at 2 s; "
        "fully shown = the core used the layer and the render's counters prove it full, to the render's 100 ms beat",
        "stale or frozen layers: refused by the core's FrameId and RunId check on every layer (T-IPC), not measured here",
    ]
    if mnote:
        lines.append(f"NOTE: {mnote}")
    lines += ["", f"{'case':22} {'n':>3} {'fail':>4}  {'restart ms p50/p95/max':>24}  {'outage ms p50/p95/max':>24}  {'event->back ms p50/p95/max':>28}"]
    by_case = {}
    for r in rows:
        by_case.setdefault(r["case"], []).append(r)
    for name, rs in by_case.items():
        fails = sum(1 for r in rs if r.get("result") in ("fail", "incomplete"))

        def trio(key):
            v = [r.get(key) for r in rs if isinstance(r.get(key), float)]
            return "/".join(fmt(pct(v, p)) or "-" for p in (50, 95, 100))

        lines.append(f"{name:22} {len(rs):>3} {fails:>4}  {trio('restart_ms'):>24}  {trio('outage_ms'):>24}  {trio('graphics_back_ms'):>28}")
        if name.startswith("vcore"):
            lines.append(f"{'':22}   vcore gap ms {trio('vcore_gap_ms')}, render re-attach ms {trio('render_reattach_ms')}, vcore_stale alarm ms {trio('vcore_stale_alarm_ms')}")
        if name == "supervisor-stop":
            src = sorted({str(r.get("watchdog_source")) for r in rs})
            lines.append(f"{'':22}   SIGSTOP to the watchdog's kill, ms {trio('watchdog_kill_ms')} ({', '.join(src)}); event to outage start ms {trio('event_to_outage_ms')}")
        if name == "idle":
            for r in rs:
                lines.append(f"{'':22}   idle {r.get('idle_s')} s: {r.get('idle_frames')} output frames, {r.get('ring_miss_frames')} ring-miss (black), {r.get('missed_frames')} missed, {r.get('pressure_seconds')} seconds of pressure > {PRESSURE_PCT:.0f} %")
        for r in rs:
            if r.get("result") in ("fail", "incomplete"):
                lines.append(f"{'':22}   round {r['round']} {r.get('result').upper()}: {r.get('why_failed')}")
        case = cases.get(name)
        if case is not None and case.frames:
            runs = ring_miss_runs(case.frames)
            n = sum(b - a + 1 for a, b, _, _ in runs)
            near = sum(1 for _, _, t0, t1 in runs if pressured(case.sys, t0 - 1_000_000_000, t1))
            lines.append(
                f"{'':22}   ring-miss (black) output frames in the whole frames.csv: {n} in {len(runs)} runs"
                + (f", {near} of them within 1 s of a pressure second" if case.sys and runs else "")
            )
            span = [r for r in case.sys if case.frames[0]["tick_actual"] <= r["mono_ns"] <= case.frames[-1]["tick_actual"]]
            if span and "disk_busy_pct" in span[0]:

                def p3(key):
                    return "/".join(f"{pct([r[key] for r in span], p):.1f}" for p in (50, 95, 100))

                lines.append(
                    f"{'':22}   host over frames.csv's span: read MB/s {p3('read_mb_s')}, disk busy % {p3('disk_busy_pct')}, "
                    f"read await ms {p3('read_await_ms')}, io some % {p3('io_some_pct')} (p50/p95/max)"
                )
            for a, b, t0, t1 in runs[:12]:
                hot = pressured(case.sys, t0 - 1_000_000_000, t1)
                lines.append(f"{'':22}     frames {a}-{b}: {'pressure ' + ' '.join(f'mem{m:.0f}/io{i:.0f}' for _, m, i in hot[:4]) if hot else 'no pressure second above ' + format(PRESSURE_PCT, '.0f') + ' %' if case.sys else 'no sys.csv'}")
    if cases:
        anyc = next(iter(cases.values()))
        if anyc.sys:
            hot = pressured(anyc.sys, 0, float("inf"))
            lines.append(f"host: {len(anyc.sys)} seconds sampled, {len(hot)} with memory or io pressure above {PRESSURE_PCT:.0f} % (sys/sys.csv)")
        else:
            lines.append("host: no sys/sys.csv (a run before round 4)")
    failed = sum(1 for r in rows if r.get("result") in ("fail", "incomplete"))
    lines.append("")
    for m in missing:
        lines.append(f"INCOMPLETE: {m}")
    if failed:
        verdict, code = f"FAIL: {failed} of {len(rows)} rounds failed a threshold or lacked evidence", 1
    elif missing or not rows:
        verdict, code = f"INCOMPLETE: {len(rows)} rounds reported, the run does not hold every round the manifest asked for", 4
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
