#!/usr/bin/env python3
"""scripts/input-trace-report.py: reads a video core's input trace (D-069 e).

  input-trace-report.py <input-trace.csv> [--frames <frames.csv>]
                        [--out <report.txt>] [--json <report.json>]
                        [--gap-periods 3] [--excerpt 40]

The trace is the CSV `[input] trace` writes (crates/io/src/trace.rs):
records `mono_ns,tid,point,seq,a,b` at every stage of the input pipeline
(file: read, demux, dec_in, dec_out, conv, pull; NDI: recv, demux, sink,
pull), `sched` rows with the scheduling state of every thread that wrote a
record (state, minflt, majflt, utime, stime, cpu_ns, wait_ns, slices, wait
channel), `thread`, `gone` and `drops` rows, and `#` lines (header, notes,
footer). A core that restarts on the same path appends a run of its own
(its own header, its pid in the first line); runs are kept apart: no
inter-arrival is taken across two runs. frames.csv is the core's own record of every output tick, on the
same CLOCK_MONOTONIC.

What it prints:
  - the trace's notes (which element each probe sits on) and its threads;
  - the whole run, per stage: records, inter-arrival p50/p99/max and the
    number of gaps longer than 50 ms; and per thread its fault and
    run-queue totals;
  - an event for every run of non-valid frames in frames.csv (signal not
    `valid`) and for every gap between consecutive arrivals (`conv` for a
    file input, `sink` for NDI) longer than --gap-periods frame periods
    (default 3, 50 ms). For each event: every stage's own gap across it
    (its last record before, its first after, and the thread), which stage
    stopped first and on which thread (named only when every stage it
    compares is traced and has a record in the LEAD_IN_NS before the window
    and one after it; else unknown, with the reason), that thread's sampled state through
    the gap (time in each state and wait channel; minor and major fault,
    on-CPU and run-queue-wait deltas; an excerpt of its sched rows, at most
    --excerpt lines), the other threads' states in one line each, and the
    capture calls (`pull`) in the window.

It judges nothing and has no exit code for a stall: exit 0 when it read the
files, 2 on a usage error or a file it cannot read. Standard library only.
"""
import argparse
import bisect
import csv
import json
import sys

PERIOD_NS = 1001 * 1_000_000_000 // 60000  # 16 683 333 ns, 59.94 Hz
GAP_50_MS = 50_000_000
FILE_STAGES = ["read", "demux", "dec_in", "dec_out", "conv", "pull"]
NDI_STAGES = ["recv", "demux", "sink", "pull"]
STAGES = set(FILE_STAGES) | set(NDI_STAGES)
PULL_OUTCOME = {0: "taken", 1: "timeout", 2: "end", 3: "error", 4: "repeated", 5: "no-signal", 6: "wrong-format"}
SIGNAL = {0: "valid", 1: "no-signal", 2: "wrong-format", 3: "missing"}
FLAG = {1: "MIX_LATE", 2: "RING_MISS", 4: "INPUT_BLACK", 8: "OUTPUT_ERROR", 16: "PRESENT_LATE", 32: "SOURCE_8BIT"}
TRACE_HEAD_15 = "mono_ns,tid,point,seq,a,b,state,minflt,majflt,utime,stime,cpu_ns,wait_ns,slices,text"
TRACE_HEAD = TRACE_HEAD_15 + ",stream"   # amendment (b): the stream slot appended
STREAM_DECODEBIN_OUT = 8                 # decodebin's output: the raw-video dec_out
TAGGED = ("demux", "dec_in", "dec_out")  # the file stages that can carry several streams
ONE_STREAM = ("read", "conv", "pull")    # the file stages with one stream, declared by probe rows (fifth amendment b)


class Bad(Exception):
    pass


def ms(ns):
    return f"{ns / 1e6:.1f} ms"


def pct(sorted_vals, q):
    if not sorted_vals:
        return None
    i = min(len(sorted_vals) - 1, max(0, int(round(q * (len(sorted_vals) - 1)))))
    return sorted_vals[i]


def flag_names(f):
    return "|".join(n for b, n in FLAG.items() if f & b) or "-"


SCHED_ROW_NS = 50_000_000  # the sampler writes a row at least this often
ROW_SLACK_NS = 10_000_000  # sampler wake-up and writer slack on top of it
# A row tells a thread's state from its time to the next row, at most this
# long (amendment c): a longer gap between two rows is a hole, not observed.
ROW_COVER_NS = SCHED_ROW_NS + ROW_SLACK_NS
# An event's lead-in (sixth amendment b): a first stop needs each stage it
# compares to have a record at most this long before the event's window
# (and one after it). New here, no earlier lead-in existed: the pipeline
# holds about 100 ms (2 frames in decodebin's multiqueue, 4 in the
# appsink; docs/STATUS.md), so a stage upstream of a stop has its last
# record at most that long before the output runs dry; 250 ms is that
# with margin. A stage silent for longer is not observed around the event.
LEAD_IN_NS = 250_000_000


class Life:
    """One thread's lifetime within one core run (review S2): from its
    `thread` row (or first sched row) to its `gone` row or the run's end. A
    kernel id reused by another thread, in the same run or a later one, is
    another lifetime; nothing is carried from one to the next."""

    def __init__(self, run, tid, name, start):
        self.run, self.tid, self.name, self.start = run, tid, name, start
        self.end = None     # the gone row's time
        self.rows = []      # sched rows, in time order
        self.t = []
        self.key = f"{run}:{tid}"

    def intervals(self, run_end):
        """What the sched rows observed, as (start, end, row) intervals
        (amendment c, review r2 S1): each row from its time to the next row,
        but at most ROW_COVER_NS, never past `gone` or the run's last
        timestamp. A longer gap between rows is a hole. Empty without rows."""
        out = []
        for i, r in enumerate(self.rows):
            hi = r["t"] + ROW_COVER_NS
            if i + 1 < len(self.rows):
                hi = min(hi, self.rows[i + 1]["t"])
            for cap in (self.end, run_end):
                if cap is not None:
                    hi = min(hi, cap)
            if hi > r["t"]:
                out.append((r["t"], hi, r))
        return out


class Trace:
    def __init__(self, path):
        self.notes = []
        self.runs = []       # per run: {"head": first header line, "footer": text or None}
        self.stage = {}      # point -> the selected stream's (t, tid, seq, a, b, run, slot), in time order
        self.all_stage = {}  # point -> every record, every stream
        self.streams = {}    # (run, slot) -> {"owner", "id"}
        self.sel_rows = {}   # run -> [(how 0 id / 1 ancestry / 2 unknown, text, slot, decoder "1"/"0"/"")]
        self.slot_stages = {}  # (run, slot) -> the stages it carries probes for (second amendment b)
        self.probes = {}     # (run, stage) -> attached (probe rows; fifth amendment b), False if any row refused
        self.run_cols = {}   # run -> 16 with the stream column, 15 a legacy trace
        self.lives = []      # Life, in order of appearance
        self.run_end = {}    # run -> last timestamp seen in it
        self.drops = {}      # run -> [(t, full so far, contended so far)]
        self.bad_lines = 0
        try:
            f = open(path, newline="")
        except OSError as e:
            raise Bad(f"cannot read {path}: {e}")
        current = {}  # (run, tid) -> the Life open now
        with f:
            head_seen = False
            for n, line in self._lines(f):
                if line.startswith("#"):
                    text = line[1:].strip()
                    if text.startswith("notele input trace"):
                        self.runs.append({"head": text, "footer": None})
                    if text.startswith("end:"):
                        if self.runs:
                            self.runs[-1]["footer"] = text
                    elif len(self.runs) <= 1:
                        self.notes.append(text)
                    continue
                if not head_seen:
                    if line not in (TRACE_HEAD, TRACE_HEAD_15):
                        raise Bad(f"{path}:{n}: not an input trace (header {line[:80]!r})")
                    head_seen = True
                    self.run_cols[len(self.runs)] = 16 if line == TRACE_HEAD else 15
                    continue
                if line in (TRACE_HEAD, TRACE_HEAD_15):
                    # The next run's header: with the stream column or not.
                    self.run_cols[len(self.runs)] = 16 if line == TRACE_HEAD else 15
                    continue
                c = line.split(",")
                if len(c) not in (15, 16):
                    self.bad_lines += 1
                    continue
                try:
                    t, tid, point = int(c[0]), int(c[1]), c[2]
                    run = len(self.runs)
                    if point in STAGES or point in ("sched", "thread", "gone"):
                        self.run_end[run] = max(self.run_end.get(run, t), t)
                    slot = int(c[15]) if len(c) == 16 and c[15] != "" else None
                    if point in STAGES:
                        a = int(c[4]) if c[4] else None
                        self.all_stage.setdefault(point, []).append((t, tid, int(c[3]), a, int(c[5]), run, slot))
                    elif point == "stream":
                        self.streams.setdefault((run, slot), {"owner": c[14], "id": None})["owner"] = c[14]
                    elif point == "stream_id":
                        self.streams.setdefault((run, slot), {"owner": "?", "id": None})["id"] = c[14]
                    elif point == "selected":
                        self.sel_rows.setdefault(run, []).append((int(c[4] or 2), c[14], slot, c[5]))
                    elif point == "slot":
                        # The stages a slot carries probes for; its last row wins.
                        self.slot_stages[(run, slot)] = {x for x in c[14].split("+") if x}
                    elif point == "probe":
                        # A one-stream stage's probe: a = 1 attached, 0
                        # refused; a refusal is never undone.
                        self.probes[(run, c[14])] = self.probes.get((run, c[14]), True) and c[4] == "1"
                    elif point == "sched":
                        row = {"t": t, "state": c[6], "minflt": int(c[7]), "majflt": int(c[8]),
                               "utime": int(c[9]), "stime": int(c[10]), "cpu_ns": int(c[11]),
                               "wait_ns": int(c[12]), "slices": int(c[13]), "wchan": c[14] or "0"}
                        life = current.get((run, tid))
                        if life is None:
                            life = self._new_life(current, run, tid, "?", t)
                        life.rows.append(row)
                    elif point == "thread":
                        # A registration starts a lifetime; one still open
                        # for this id ends here (its id was reused).
                        old = current.get((run, tid))
                        if old is not None and old.end is None:
                            old.end = t
                        self._new_life(current, run, tid, c[14], t)
                    elif point == "gone":
                        life = current.pop((run, tid), None)
                        if life is not None:
                            life.end = t
                    elif point == "drops":
                        # Cumulative within the run: a = queue full, b =
                        # contended (b empty in traces before review B1).
                        self.drops.setdefault(run, []).append((t, int(c[4] or 0), int(c[5] or 0)))
                    else:
                        self.bad_lines += 1
                except ValueError:
                    self.bad_lines += 1
            if not head_seen:
                raise Bad(f"{path}: no header line (an empty or truncated trace)")
        for v in self.all_stage.values():
            v.sort(key=lambda r: r[0])
        # Fifth amendment (b): the selection rows before any inference: a
        # trace with a selected row is a file trace (an NDI trace has none);
        # else a read or conv record makes it one.
        file_kind = bool(self.sel_rows) or "conv" in self.all_stage or "read" in self.all_stage
        self.kind = "file" if file_kind else "ndi"
        self._select()
        for v in self.stage.values():
            v.sort(key=lambda r: r[0])
        self.times = {p: [r[0] for r in v] for p, v in self.stage.items()}
        self._losses()
        self.footer = self.runs[-1]["footer"] if self.runs else None
        n_key = {}
        for life in self.lives:
            life.rows.sort(key=lambda r: r["t"])
            life.t = [r["t"] for r in life.rows]
            n_key[life.key] = n_key.get(life.key, 0) + 1
            if n_key[life.key] > 1:
                life.key = f"{life.key}#{n_key[life.key]}"
        self.order = FILE_STAGES if self.kind == "file" else NDI_STAGES
        self.arrival = "conv" if self.kind == "file" else "sink"

    def _lines(self, f):
        """(line number, line) without the newline. Empty lines (the
        separator a writer adds after a torn row) are skipped; a run header
        glued to a torn row (a writer before review S1) is split off, and the
        torn part counted as one bad line."""
        mark = "# notele input trace"
        for n, line in enumerate(f, 1):
            line = line.rstrip("\n")
            if not line:
                continue
            i = line.find(mark)
            if i > 0:
                self.bad_lines += 1
                line = line[i:]
            yield n, line

    def _select(self):
        """Which stream each core run delivered (amendment b; second
        amendment b), and the pipeline's records: those of a stage with one
        stream, and of a tagged stage only the selected stream's. Only a
        file trace without the stream column (or an NDI trace, one stream by
        construction) is read as one legacy stream; in any other, the
        selected rows decide, and no selected row is unknown. An explicit
        unknown row dominates (fifth amendment b): any in a run makes that
        run unknown, whatever its other rows say. The decoder decision is the selected row's
        declaration: `dec_out` is the selected decoder slot's, or decodebin's
        output (slot 8) when the selection declares no decoder. Each stage
        the selected stream needs and its slots do not declare (slot rows),
        and each one-stream stage (read, conv, pull) its probe row does not
        declare attached (fifth amendment b), is listed as missing: every
        depth and first stop that needs it is unknown (stage not traced). A
        first stop needs every stage of the pipeline (an untraced stage,
        upstream or down, may have stopped first); the multiqueue depth
        demux, dec_out and the decoder decision; the appsink's conv and
        pull; a stage the stream does not pass (dec_in for raw video) none."""
        runs = {r[5] for v in self.all_stage.values() for r in v} | set(self.sel_rows)
        self.selection = {}
        # Sixth amendment (b): a trace with no declaration row at all (no
        # probe or slot row: made before round 7) is read as before, its
        # stage availability undeclared; in one that carries declarations,
        # an NDI stage (still one stream) not declared attached is missing.
        self.undeclared = not self.probes and not self.slot_stages
        for run in runs:
            if self.kind != "file" or self.run_cols.get(run, 15) == 15:
                missing = [] if self.kind == "file" or self.undeclared else \
                    [st for st in NDI_STAGES if not self.probes.get((run, st), False)]
                self.selection[run] = {"status": "single", "slots": set(), "why": "one stream", "decoders": set(),
                                       "decoder": None, "missing": missing}
                continue
            rows = self.sel_rows.get(run, [])
            slots, ids, how, why, decs = set(), [], set(), "", set()
            for h, text, slot, dec in rows:
                decs.add(dec)
                if h == 0:
                    ids.append(text)
                    how.add("stream id")
                    slots |= {sl for (rn, sl), v in self.streams.items() if rn == run and v["id"] == text}
                elif h == 1 and slot is not None:
                    how.add("pad ancestry")
                    slots.add(slot)
                elif h == 2:
                    why = text or "unknown"
            if why or not slots:
                why = why or ("no selected row" if not rows else f"no traced stream has the selected id {', '.join(ids)}")
                self.selection[run] = {"status": "unknown", "slots": set(), "why": why, "decoders": set(),
                                       "decoder": None, "missing": []}
                continue
            decoder = True if "1" in decs else (False if "0" in decs else None)
            stages = lambda sl: self.slot_stages.get((run, sl), set())
            avail = set().union(*(stages(sl) for sl in slots))
            missing = [] if "demux" in avail else ["demux"]
            if decoder is None:
                missing.append("decoder decision")
            elif decoder:
                missing += [st for st in ("dec_in", "dec_out") if st not in avail]
            elif "dec_out" not in stages(STREAM_DECODEBIN_OUT):
                missing.append("dec_out (decodebin output)")
            missing += [st for st in ONE_STREAM if not self.probes.get((run, st), False)]
            decoders = {sl for sl in slots if {"dec_in", "dec_out"} & stages(sl)} if decoder else set()
            self.selection[run] = {"status": "selected", "slots": slots, "why": " and ".join(sorted(how)),
                                   "ids": ids, "decoders": decoders, "decoder": decoder, "missing": missing}
        self.others = {}  # (run, slot) -> {point: records}
        for point, v in self.all_stage.items():
            for r in v:
                if self.in_pipeline(point, r):
                    self.stage.setdefault(point, []).append(r)
                elif r[6] is not None and r[6] != STREAM_DECODEBIN_OUT:
                    o = self.others.setdefault((r[5], r[6]), {})
                    o[point] = o.get(point, 0) + 1

    def in_pipeline(self, point, r):
        sel = self.selection.get(r[5], {"status": "single"})
        if r[6] is None or sel["status"] in ("single", "unknown"):
            return True
        if point == "dec_out":
            if sel["decoder"]:
                return r[6] in sel["decoders"]
            return r[6] == STREAM_DECODEBIN_OUT if sel["decoder"] is False else r[6] in sel["slots"]
        return r[6] in sel["slots"]

    def needed(self, run):
        """The stages a first stop in core run `run` compares (sixth
        amendment b): every stage the delivered stream passes. A selected
        file stream: read, demux, dec_in when a decoder carries it, dec_out,
        conv, pull; an NDI trace with declarations: all four; otherwise (a
        legacy trace, or one without declarations) every stage with a record
        in the run."""
        sel = self.selection.get(run, {})
        if self.kind == "file" and sel.get("status") == "selected":
            return [p for p in FILE_STAGES if p != "dec_in" or sel.get("decoder")]
        if self.kind == "ndi" and not self.undeclared:
            return list(NDI_STAGES)
        return [p for p in self.order if any(r[5] == run for r in self.stage.get(p, []))]

    def observed(self, point, w0, w1, across_runs=False):
        """Whether the stage has a record in the window's lead-in, [w0 -
        LEAD_IN_NS, w0], and one at or after w1, of the same core run unless
        `across_runs` (sixth amendment b)."""
        ts, rs = self.times.get(point, []), self.stage.get(point, [])
        i = bisect.bisect_right(ts, w0) - 1
        j = bisect.bisect_left(ts, w1)
        if i < 0 or ts[i] < w0 - LEAD_IN_NS or j >= len(ts):
            return False
        return across_runs or rs[i][5] == rs[j][5]

    def run_at(self, t):
        """The core run of the last pipeline record at or before t (else the
        first after)."""
        best = None
        for p, ts in self.times.items():
            i = bisect.bisect_right(ts, t) - 1
            if i >= 0 and (best is None or ts[i] > best[0]):
                best = (ts[i], self.stage[p][i][5])
        if best is None:
            firsts = [(v[0][0], v[0][5]) for v in self.stage.values() if v]
            return min(firsts)[1] if firsts else None
        return best[1]

    def stages_missing(self, run):
        """The stages the selected stream needs and has no probe for."""
        return self.selection.get(run, {}).get("missing", [])

    def selection_unknown(self, run):
        return self.selection.get(run, {}).get("status") == "unknown"

    def _losses(self):
        """Record loss (review S4). Per run, the drops (the sum of full and
        contended, each the run's last cumulative value; runs summed) and
        the windows they fell in (from the previous drops row, or the run's
        first record, to the row). Per run and stage, every discontinuity
        in the stage's own seq: the window between the records around it
        and the records missing."""
        self.dropped_by_run = {}
        self.drop_windows = {}
        run_start = {}
        for v in self.stage.values():
            for r in v:
                run_start[r[5]] = min(run_start.get(r[5], r[0]), r[0])
        for run, rows in self.drops.items():
            rows.sort()
            full = max(r[1] for r in rows)
            cont = max(r[2] for r in rows)
            self.dropped_by_run[run] = full + cont
            prev_t, prev_n = run_start.get(run, rows[0][0]), 0
            for t, f, c in rows:
                if f + c > prev_n:
                    self.drop_windows.setdefault(run, []).append((prev_t, t))
                prev_t, prev_n = t, f + c
        self.dropped = sum(self.dropped_by_run.values())
        self.seq_gaps = {}   # (run, point, slot) -> [(t before, t after)], every stream
        self.lost = {}       # point -> the pipeline's records missing by seq
        self.lost_other = 0  # other streams' records missing by seq
        lost_in_run = {}
        for point, v in self.all_stage.items():
            by_key = {}
            for r in v:
                by_key.setdefault((r[5], r[6]), []).append(r)
            for (run, slot), rs in by_key.items():
                rs = sorted(rs, key=lambda r: r[2])
                piped = self.in_pipeline(point, rs[0])
                for a, b in zip(rs, rs[1:]):
                    if b[2] - a[2] > 1:
                        n = b[2] - a[2] - 1
                        self.seq_gaps.setdefault((run, point, slot), []).append((min(a[0], b[0]), max(a[0], b[0])))
                        if piped:
                            self.lost[point] = self.lost.get(point, 0) + n
                        else:
                            self.lost_other += n
                        lost_in_run[run] = lost_in_run.get(run, 0) + n
        # Drops the seq gaps account for are placed by them; drops beyond
        # (lost after a stage's last surviving record, which no seq shows)
        # could be any stage's: their windows count against every stage.
        for run in list(self.drop_windows):
            if lost_in_run.get(run, 0) >= self.dropped_by_run.get(run, 0):
                del self.drop_windows[run]

    def lossy(self, run, points, t0, t1):
        """Whether the pipeline's records of `points` in core run `run` may
        be missing between t0 and t1: a seq discontinuity of one of them on
        a stream the pipeline reads (amendment e: a gap on another stream
        does not count), or a drop the seqs cannot place, overlapping
        [t0, t1]."""
        over = lambda w: w[0] <= t1 and w[1] >= t0
        if any(over(w) for w in self.drop_windows.get(run, [])):
            return True
        for (rn, p, slot), ws in self.seq_gaps.items():
            if rn == run and p in points and self.in_pipeline(p, (0, 0, 0, 0, 0, rn, slot)):
                if any(over(w) for w in ws):
                    return True
        return False

    def _new_life(self, current, run, tid, name, t):
        life = Life(run, tid, name, t)
        self.lives.append(life)
        current[(run, tid)] = life
        return life

    def life_at(self, run, tid, t):
        """The lifetime of thread `tid` in core run `run` at time t."""
        cand = [lf for lf in self.lives if lf.run == run and lf.tid == tid]
        for lf in cand:
            if lf.start <= t and (lf.end is None or t <= lf.end):
                return lf
        before = [lf for lf in cand if lf.start <= t]
        return before[-1] if before else (cand[0] if cand else None)

    def name(self, tid, run=None, t=None):
        lf = self.life_at(run, tid, t if t is not None else 0) if run is not None else \
            next((x for x in self.lives if x.tid == tid), None)
        return lf.name if lf else "?"

    def intervals(self, life):
        return life.intervals(self.run_end.get(life.run))

    def span(self):
        ts = [v[0] for v in self.times.values() if v] + [v[-1] for v in self.times.values() if v]
        return (min(ts), max(ts)) if ts else (0, 0)

    def stage_gap(self, point, w0, w1, across_runs=False):
        """The stage's longest gap between consecutive records that overlaps
        [w0, w1]: (last before, first after, tid of the last before), or
        None when it has no record on both sides. Both records of one core
        run unless `across_runs` (an event at a restart)."""
        ts = self.times.get(point, [])
        if len(ts) < 2:
            return None
        lo = max(0, bisect.bisect_left(ts, w0) - 1)
        hi = min(len(ts) - 1, bisect.bisect_right(ts, w1))
        best = None
        for i in range(lo, hi):
            a, b = ts[i], ts[i + 1]
            if not across_runs and self.stage[point][i][5] != self.stage[point][i + 1][5]:
                continue
            if a < w1 and b > w0 and (best is None or b - a > best[1] - best[0]):
                best = (a, b, self.stage[point][i][1], self.stage[point][i][5])
        return best


UNKNOWN = "unknown (records lost)"
UNKNOWN_SEL = "unknown (selected stream unknown)"
UNKNOWN_STAGE = "unknown (stage not traced)"
UNKNOWN_OBS = "unknown (stage not observed around the event)"


def in_flight(tr, t):
    """Frames between the stages at time t, within the core run that is
    running then: file `demux - dec_out` (in decodebin's multiqueue, and the
    decoder) and `conv - taken pulls` (in the appsink); NDI `sink - taken
    or repeated pulls` is not a depth (the synchroniser repeats), so only the
    file's two are given. None before the first record. A stage's count is
    its last record's seq + 1 (immune to loss before it); a depth is
    `unknown (records lost)` when its stage's records may be missing between
    that record and t, and the appsink's whenever a pull may be missing
    before t (taken pulls are a filtered count, review S4)."""
    if tr.kind != "file":
        return None
    last = [tr.stage[p][bisect.bisect_right(tr.times[p], t) - 1]
            for p in ("demux", "dec_out", "conv", "pull")
            if p in tr.stage and bisect.bisect_right(tr.times[p], t) > 0]
    if not last:
        return None
    run = max(last, key=lambda r: r[0])[5]
    if tr.selection_unknown(run):
        return {"multiqueue": UNKNOWN_SEL, "appsink": UNKNOWN_SEL}
    # demux - dec_out needs both stages and the decoder decision (second
    # amendment b); conv - pulls needs only the untagged stages.
    mq_untraced = bool(set(tr.stages_missing(run)) & {"demux", "dec_out", "dec_out (decodebin output)", "decoder decision"})
    as_untraced = bool(set(tr.stages_missing(run)) & {"conv", "pull"})

    def count(point):
        """Per stream slot the last record's seq + 1, summed; lossy when a
        slot may have lost records since its last one."""
        rs = [r for r in tr.stage.get(point, [])[:bisect.bisect_right(tr.times.get(point, []), t)] if r[5] == run]
        if not rs:
            return 0, tr.lossy(run, [point], 0, t)
        by = {}
        for r in rs:
            if r[6] not in by or r[2] > by[r[6]][2]:
                by[r[6]] = r
        return sum(r[2] + 1 for r in by.values()), any(tr.lossy(run, [point], r[0], t) for r in by.values())

    (d, dl), (o, ol), (c, cl) = count("demux"), count("dec_out"), count("conv")
    pulls = [r for r in tr.stage.get("pull", [])[:bisect.bisect_right(tr.times.get("pull", []), t)] if r[5] == run]
    p = sum(1 for r in pulls if r[4] == 0)
    pl = tr.lossy(run, ["pull"], 0, t)
    return {"multiqueue": UNKNOWN_STAGE if mq_untraced else (UNKNOWN if dl or ol else d - o),
            "appsink": UNKNOWN_STAGE if as_untraced else (UNKNOWN if cl or pl else c - p)}


def thread_state(tr, life, g0, g1):
    """Time in each (state, wchan) over [g0, g1] where this lifetime's sched
    rows observed it: the union of its row intervals (amendment c; never
    past its gone row or its run's end, review r1 S2), holes left out. The
    counter deltas are between the rows that bracket the observed part
    (within the lifetime). None without rows."""
    if life is None or not life.rows:
        return None
    keys = ("minflt", "majflt", "cpu_ns", "wait_ns", "slices", "utime", "stime")
    spans, observed, used = {}, 0, []
    for a, b, r in tr.intervals(life):
        lo, hi = max(a, g0), min(b, g1)
        if hi > lo:
            k = (r["state"], r["wchan"])
            spans[k] = spans.get(k, 0) + (hi - lo)
            observed += hi - lo
            used.append(r)
    if not used:
        return {"spans": [], "delta": {k: 0 for k in keys}, "rows": [], "covered": False,
                "observed_ns": 0, "window_ns": g1 - g0}
    ts = life.t
    i0 = life.rows.index(used[0])
    i1 = min(len(ts) - 1, bisect.bisect_left(ts, g1))
    rows = life.rows[i0:i1 + 1]
    first, last = rows[0], rows[-1]
    d = {k: last[k] - first[k] for k in keys}
    return {"spans": sorted(spans.items(), key=lambda kv: -kv[1]), "delta": d, "rows": rows,
            "covered": observed == g1 - g0, "observed_ns": observed, "window_ns": g1 - g0}


def state_line(st):
    if st is None:
        return "no sched rows (sampler off, or the thread was not sampled)"
    if not st["spans"]:
        return "not observed in this window (sampling gap or outside the sampled lifetime)"
    total = sum(v for _, v in st["spans"]) or 1
    sp = ", ".join(f"{s}{'/' + w if w not in ('0', '') else ''} {ms(v)} ({100 * v / total:.0f} %)" for (s, w), v in st["spans"][:4])
    d = st["delta"]
    cov = "" if st["covered"] else (f" (observed {ms(st['observed_ns'])} of {ms(st['window_ns'])}: the rest "
                                    "not observed (sampling gap or outside the sampled lifetime))")
    return (f"{sp}; faults +{d['minflt']} minor +{d['majflt']} major; on CPU {ms(d['cpu_ns'])}, "
            f"runnable waiting {ms(d['wait_ns'])}, {d['slices']} slices{cov}")


def state_json(st):
    if st is None:
        return None
    return {"spans": [[s, w, v] for (s, w), v in st["spans"]], "delta": st["delta"], "covered": st["covered"],
            "observed_ns": st["observed_ns"]}


def excerpt(st, limit):
    """Sched rows through the gap, consecutive rows of the same state and
    wait channel folded into one, at most `limit` lines."""
    out = []
    rows = st["rows"]
    i = 0
    while i < len(rows):
        j = i
        while j + 1 < len(rows) and (rows[j + 1]["state"], rows[j + 1]["wchan"]) == (rows[i]["state"], rows[i]["wchan"]):
            j += 1
        r0, r1 = rows[i], rows[j]
        out.append(f"{r0['t']}..{r1['t']} ({ms(r1['t'] - r0['t'])}, {j - i + 1} rows) {r0['state']} {r0['wchan']} "
                   f"minflt {r0['minflt']}->{r1['minflt']} majflt {r0['majflt']}->{r1['majflt']} "
                   f"wait_ns {r0['wait_ns']}->{r1['wait_ns']}")
        i = j + 1
    if len(out) > limit:
        keep = limit // 2
        out = out[:keep] + [f"... {len(out) - 2 * keep} more ..."] + out[-keep:]
    return out


def read_frames(path):
    try:
        f = open(path, newline="")
    except OSError as e:
        raise Bad(f"cannot read {path}: {e}")
    rows = []
    with f:
        rd = csv.DictReader(f)
        need = {"frame", "tick", "captured_at", "tick_ideal", "flags", "signal"}
        if not need.issubset(rd.fieldnames or []):
            raise Bad(f"{path}: not a frames.csv (columns {rd.fieldnames})")
        for r in rd:
            try:
                rows.append({k: int(r[k]) for k in ("frame", "tick", "captured_at", "tick_ideal", "flags", "signal")})
            except (TypeError, ValueError):
                continue
    rows.sort(key=lambda r: r["tick"])
    return rows


def non_valid_runs(frames):
    """Runs of consecutive ticks whose signal is not valid: (first, last)."""
    runs, cur = [], None
    for r in frames:
        if r["signal"] != 0:
            if cur and r["tick"] == cur[-1]["tick"] + 1:
                cur.append(r)
            else:
                if cur:
                    runs.append(cur)
                cur = [r]
        else:
            if cur:
                runs.append(cur)
            cur = None
    if cur:
        runs.append(cur)
    return runs


def capture_time(r):
    """When frame r["frame"] was (or should have been) captured: the end of
    its period, tick_time(frame + 1) on the output's clock (D = tick -
    frame ticks before its output tick)."""
    return r["tick_ideal"] - (r["tick"] - r["frame"] - 1) * PERIOD_NS


def analyse_window(tr, w0, w1, limit, across_runs=False):
    """Every stage's gap across [w0, w1], the first to stop, and the
    threads' states."""
    stages = []
    for p in tr.order:
        g = tr.stage_gap(p, w0, w1, across_runs)
        if g:
            stages.append({"stage": p, "last_before": g[0], "first_after": g[1], "gap_ns": g[1] - g[0], "tid": g[2], "run": g[3]})
    for st in stages:
        st["records_lost"] = tr.lossy(st["run"], [st["stage"]], st["last_before"], st["first_after"])
    stopped = [s for s in stages if s["gap_ns"] > 3 * PERIOD_NS]
    first = None
    pulls_in = [(t, a, b) for (t, _tid, _s, a, b, _r, _sl) in tr.stage.get("pull", []) if w0 <= t <= w1]
    if any(tr.selection_unknown(s["run"]) for s in stages):
        return stages, UNKNOWN_SEL, pulls_in
    # A stage the selected stream has no probe for, upstream or down, may
    # be the one that stopped first (second and fifth amendments b).
    if any(tr.stages_missing(s["run"]) for s in stages):
        return stages, UNKNOWN_STAGE, pulls_in
    if any(s["records_lost"] for s in stages):
        # A gap with records missing in it may be no gap at all, and a stage
        # that lost records may have stopped earlier or later than it shows.
        return stages, UNKNOWN, [(t, a, b) for (t, _tid, _s, a, b, _r, _sl) in tr.stage.get("pull", []) if w0 <= t <= w1]
    # Sixth amendment (b): only among closed gaps. A stage the first stop
    # compares that has no record in the lead-in or none after the window
    # (one gone silent, or not yet heard from) may be the one that stopped.
    run = tr.run_at(w0)
    unseen = [p for p in tr.needed(run) if not tr.observed(p, w0, w1, across_runs)] if run is not None else []
    if unseen:
        return stages, (UNKNOWN_OBS, unseen), pulls_in
    if stopped:
        # Earliest to stop; on a tie within 1 ms the upstream stage.
        t0 = min(s["last_before"] for s in stopped)
        first = next(s for s in sorted(stopped, key=lambda s: tr.order.index(s["stage"])) if s["last_before"] - t0 <= 1_000_000)
    pulls = []
    for (t, tid, seq, a, b, _run, _slot) in tr.stage.get("pull", []):
        if w0 <= t <= w1:
            pulls.append((t, a, b))
    return stages, first, pulls


def report(tr, frames, args):
    out = []
    period = PERIOD_NS
    gap_limit = args.gap_periods * period
    j = {"kind": tr.kind, "arrival_stage": tr.arrival, "dropped": tr.dropped, "lost_by_seq": tr.lost,
         "lost_other_streams": tr.lost_other, "bad_lines": tr.bad_lines,
         "stages": {}, "threads": {}, "events": []}
    t_lo, t_hi = tr.span()
    out.append(f"input trace: {args.trace}")
    out.append(f"  {tr.kind} input; arrival stage {tr.arrival}; span {ms(t_hi - t_lo)}; "
               f"{sum(len(v) for v in tr.stage.values())} records, {tr.dropped} dropped (all runs; full or contended), "
               f"{sum(len(lf.rows) for lf in tr.lives)} sched rows, {tr.bad_lines} unreadable lines")
    if len(tr.runs) > 1:
        out.append(f"  {len(tr.runs)} core runs in this file (a core restarted on the same path):")
        for k, r in enumerate(tr.runs, 1):
            out.append(f"    run {k}: {r['head']}; {'footer: ' + r['footer'] if r['footer'] else 'no footer (killed, or stopped by a signal)'}")
    j["runs"] = [{"head": r["head"], "footer": r["footer"], "dropped": tr.dropped_by_run.get(k, 0)}
                 for k, r in enumerate(tr.runs, 1)]
    for k in sorted(tr.dropped_by_run):
        f_ = max(r[1] for r in tr.drops[k])
        c_ = max(r[2] for r in tr.drops[k])
        out.append(f"  run {k}: {f_} records dropped because the queue was full, {c_} because a push lost its compare-exchanges")
    if tr.lost:
        out.append("  records missing by their stage's seq: " + ", ".join(f"{p} {n}" for p, n in sorted(tr.lost.items()))
                   + "; a depth or first stop next to them reads unknown (records lost)")
    if tr.lost_other:
        out.append(f"  {tr.lost_other} records of other streams missing by seq (not the delivered stream's; no depth is affected)")
    j["selection"] = {}
    for run in sorted(tr.selection):
        sel = tr.selection[run]
        j["selection"][str(run)] = {"status": sel["status"], "slots": sorted(sel["slots"]), "why": sel["why"],
                                    "decoders": sorted(sel["decoders"]), "decoder": sel["decoder"],
                                    "missing": sel["missing"]}
        if sel["status"] == "selected":
            names = ", ".join(f"{sl} {tr.streams.get((run, sl), {}).get('owner', '?')}" for sl in sorted(sel["slots"]))
            out.append(f"  run {run}: delivered stream on slots {names} (by {sel['why']}); dec_out "
                       + {True: "from its decoder", False: "is decodebin's output (raw video)",
                          None: "not decided (no decoder declaration)"}[sel["decoder"]])
            if sel["missing"]:
                out.append(f"  run {run}: the delivered stream has no probe for {', '.join(sel['missing'])}: "
                           f"every depth and first stop that needs it reads {UNKNOWN_STAGE}")
        elif sel["status"] == "unknown":
            out.append(f"  run {run}: delivered stream UNKNOWN ({sel['why']}): every depth and first stop in it reads {UNKNOWN_SEL}")
        elif sel["missing"]:
            out.append(f"  run {run}: no probe for {', '.join(sel['missing'])} (refused, or not declared): "
                       f"every first stop that needs it reads {UNKNOWN_STAGE}")
    if tr.undeclared:
        out.append("  stage availability undeclared (trace made before round 7): no probe or slot row says which "
                   "stages were traced; read as before, from the records alone")
    j["other_streams"] = []
    for (run, slot), counts in sorted(tr.others.items()):
        info = tr.streams.get((run, slot), {})
        j["other_streams"].append({"run": run, "slot": slot, "owner": info.get("owner"), "id": info.get("id"), "records": counts})
        out.append(f"  run {run}: other stream, slot {slot} {info.get('owner', '?')} (id {info.get('id') or 'unknown'}): "
                   + ", ".join(f"{p} {n}" for p, n in sorted(counts.items())) + " records, not counted in any depth or stop")
    if tr.footer:
        out.append(f"  footer: {tr.footer}")
    else:
        out.append("  no footer: the core did not end cleanly (killed?); the trace runs to its last drain")
    for n in tr.notes:
        out.append(f"  # {n}")
    for lf in tr.lives:
        out.append(f"  thread {lf.tid} {lf.name} (run {lf.run}){' gone at ' + str(lf.end) if lf.end is not None else ''}")

    out.append("")
    out.append("whole run, per stage (inter-arrival of consecutive records):")
    out.append(f"  {'stage':8} {'records':>8} {'p50':>9} {'p99':>9} {'max':>10} {'gaps>50ms':>10}  threads")
    for p in tr.order:
        ts = tr.times.get(p, [])
        rs = tr.stage.get(p, [])
        # Within one core run only.
        d = sorted(b[0] - a[0] for a, b in zip(rs, rs[1:]) if a[5] == b[5])
        tids = sorted({(r[5], r[1]) for r in tr.stage.get(p, [])})
        g50 = sum(1 for x in d if x > GAP_50_MS)
        row = {"records": len(ts), "lost": tr.lost.get(p, 0), "p50_ns": pct(d, 0.5), "p99_ns": pct(d, 0.99), "max_ns": d[-1] if d else None,
               "gaps_over_50ms": g50, "tids": sorted({t for _, t in tids})}
        j["stages"][p] = row
        if not ts:
            out.append(f"  {p:8} {0:>8} (no records)")
            continue
        f = lambda v: "-" if v is None else f"{v / 1e6:.2f}"
        out.append(f"  {p:8} {len(ts):>8} {f(row['p50_ns']):>9} {f(row['p99_ns']):>9} {f(row['max_ns']):>10} {g50:>10}  "
                   + ", ".join(f"{t} {tr.name(t, run, rs[0][0])}" for run, t in tids))
    out.append("  (milliseconds)")
    for lf in tr.lives:
        rows = lf.rows
        if len(rows) < 2:
            continue
        a, b = rows[0], rows[-1]
        # Shares of the lifetime's sampled span: each state where its rows
        # observed it, and the holes as not observed (amendment c).
        states = {}
        for lo, hi, r in tr.intervals(lf):
            states[r["state"]] = states.get(r["state"], 0) + hi - lo
        span = max(b["t"] - a["t"], sum(states.values())) or 1
        hole = max(0, span - sum(states.values()))
        # Counters within this lifetime only, never across two.
        th = {"name": lf.name, "run": lf.run, "tid": lf.tid, "minflt": b["minflt"] - a["minflt"],
              "majflt": b["majflt"] - a["majflt"], "wait_ns": b["wait_ns"] - a["wait_ns"],
              "cpu_ns": b["cpu_ns"] - a["cpu_ns"], "states": {k: v / span for k, v in states.items()},
              "not_observed": hole / span}
        j["threads"][lf.key] = th
        out.append(f"  thread {lf.tid} {lf.name} (run {lf.run}): faults +{th['minflt']} minor +{th['majflt']} major, on CPU "
                   f"{ms(th['cpu_ns'])}, runnable waiting {ms(th['wait_ns'])}; time in state "
                   + ", ".join(f"{k} {100 * v:.1f} %" for k, v in sorted(th["states"].items(), key=lambda kv: -kv[1]))
                   + (f", not observed {100 * th['not_observed']:.1f} %" if th["not_observed"] else ""))

    events = []
    runs = non_valid_runs(frames) if frames is not None else []
    for run in runs:
        w0 = capture_time(run[0]) - period
        w1 = capture_time(run[-1])
        sigs = sorted({SIGNAL.get(r["signal"], str(r["signal"])) for r in run})
        fl = 0
        for r in run:
            fl |= r["flags"]
        events.append({"kind": "frames", "w0": w0, "w1": w1,
                       "what": f"{len(run)} non-valid frames (ticks {run[0]['tick']}..{run[-1]['tick']}, frames "
                               f"{run[0]['frame']}..{run[-1]['frame']}; {', '.join(sigs)}; flags {flag_names(fl)})",
                       "frames": len(run)})
    arr = tr.stage.get(tr.arrival, [])
    for ra, rb in zip(arr, arr[1:]):
        a, b = ra[0], rb[0]
        if b - a > gap_limit:
            if ra[5] != rb[5]:
                events.append({"kind": "restart", "w0": a, "w1": b,
                               "what": f"{tr.arrival} gap of {ms(b - a)} across a core restart (run {ra[5]} to run {rb[5]})", "frames": 0})
                continue
            events.append({"kind": "gap", "w0": a, "w1": b,
                           "what": f"{tr.arrival} arrival gap of {ms(b - a)} ({(b - a) / period:.1f} periods)", "frames": 0})
    events.sort(key=lambda e: (e["w0"], e["kind"]))
    out.append("")
    nv = sum(e["frames"] for e in events)
    ng = sum(1 for e in events if e["kind"] == "gap")
    if frames is None:
        out.append(f"events: {ng} {tr.arrival} gaps > {args.gap_periods} periods (no frames.csv given)")
    else:
        out.append(f"events: {len(runs)} runs of non-valid frames ({nv} frames) in {len(frames)} frames.csv records; "
                   f"{ng} {tr.arrival} gaps > {args.gap_periods} periods")
    for k, e in enumerate(events, 1):
        stages, first, pulls = analyse_window(tr, e["w0"], e["w1"], args.excerpt, e["kind"] == "restart")
        out.append("")
        out.append(f"event {k}: {e['what']}")
        out.append(f"  window {e['w0']}..{e['w1']} ({ms(e['w1'] - e['w0'])})")
        ev = {"kind": e["kind"], "what": e["what"], "w0": e["w0"], "w1": e["w1"], "frames": e["frames"],
              "stages": stages, "first_stopped": None}
        for s in stages:
            mark = " <- stopped first" if isinstance(first, dict) and s is first else ""
            if s["records_lost"]:
                mark += " (records lost in this gap)"
            out.append(f"  {s['stage']:8} last before {s['last_before']} first after {s['first_after']} gap {ms(s['gap_ns'])} "
                       f"(tid {s['tid']} {tr.name(s['tid'], s['run'], s['last_before'])}){mark}")
        missing = [p for p in tr.order if p in tr.stage and not any(s["stage"] == p for s in stages)]
        if missing:
            out.append(f"  no records on both sides of the window: {', '.join(missing)}")
        if first == UNKNOWN_STAGE:
            miss = sorted({m for s in stages for m in tr.stages_missing(s["run"])})
            ev["first_stopped_unknown"] = "stage not traced"
            ev["stages_not_traced"] = miss
            out.append(f"  stopped first: {UNKNOWN_STAGE}; the {'selected stream' if tr.kind == 'file' else 'trace'} "
                       f"has no probe for {', '.join(miss)}, and that stage may be the one that stopped")
            occ = [(lbl, in_flight(tr, t)) for lbl, t in (("at the window's start", e["w0"]), ("mid-window", (e["w0"] + e["w1"]) // 2), ("at its end", e["w1"]))]
            if occ[0][1] is not None:
                ev["in_flight"] = {lbl: o for lbl, o in occ}
                out.append("  frames in flight (multiqueue / appsink): " + "; ".join(f"{lbl} {o['multiqueue']} / {o['appsink']}" for lbl, o in occ))
        elif isinstance(first, tuple) and first[0] == UNKNOWN_OBS:
            ev["first_stopped_unknown"] = "stage not observed around the event"
            ev["stages_not_observed"] = first[1]
            out.append(f"  stopped first: {UNKNOWN_OBS}; {', '.join(first[1])} had no record in the "
                       f"{LEAD_IN_NS // 1_000_000} ms before the window or none after it, so it may be the one that "
                       "stopped; the gaps above and the threads below are what was observed")
            occ = [(lbl, in_flight(tr, t)) for lbl, t in (("at the window's start", e["w0"]), ("mid-window", (e["w0"] + e["w1"]) // 2), ("at its end", e["w1"]))]
            if occ[0][1] is not None:
                ev["in_flight"] = {lbl: o for lbl, o in occ}
                out.append("  frames in flight (multiqueue / appsink): " + "; ".join(f"{lbl} {o['multiqueue']} / {o['appsink']}" for lbl, o in occ))
            ev["threads"] = {}
            for lf in tr.lives:
                st = thread_state(tr, lf, e["w0"], e["w1"])
                if st is None or not st["spans"]:
                    continue
                ev["threads"][lf.key] = state_json(st)
                out.append(f"  thread {lf.tid} {lf.name}: {state_line(st)}")
        elif first == UNKNOWN_SEL:
            ev["first_stopped_unknown"] = "selected stream unknown"
            out.append(f"  stopped first: {UNKNOWN_SEL}; the trace does not say which stream reached videoconvert, "
                       "so its stages cannot be told from the other streams'")
            ev["in_flight"] = {lbl: {"multiqueue": UNKNOWN_SEL, "appsink": UNKNOWN_SEL} for lbl in ("at its stop", "mid-gap", "at its restart")}
        elif first == UNKNOWN:
            ev["first_stopped_unknown"] = "records lost"
            out.append(f"  stopped first: {UNKNOWN}; records of one of these stages are missing across the window "
                       "(the queue dropped them), so which stopped first and how deep the queues were is not known")
            ev["in_flight"] = {lbl: {"multiqueue": UNKNOWN, "appsink": UNKNOWN} for lbl in ("at its stop", "mid-gap", "at its restart")}
        elif first:
            g0, g1, tid = first["last_before"], first["first_after"], first["tid"]
            life = tr.life_at(first["run"], tid, g0)
            st = thread_state(tr, life, g0, g1)
            name = life.name if life else "?"
            ev["first_stopped"] = {"stage": first["stage"], "tid": tid, "run": first["run"], "name": name,
                                   "gap_ns": g1 - g0, "state": state_json(st)}
            out.append(f"  stopped first: {first['stage']} on thread {tid} {name}, for {ms(g1 - g0)}")
            occ = [(lbl, in_flight(tr, t)) for lbl, t in (("at its stop", g0), ("mid-gap", (g0 + g1) // 2), ("at its restart", g1))]
            if occ[0][1] is not None:
                ev["in_flight"] = {lbl: o for lbl, o in occ}
                out.append("  frames in flight (demux - dec_out = multiqueue and decoder; conv - taken pulls = appsink): "
                           + "; ".join(f"{lbl} {o['multiqueue']} / {o['appsink']}" for lbl, o in occ))
            out.append(f"  its state through the gap: {state_line(st)}")
            if st and st["rows"]:
                for line in excerpt(st, args.excerpt):
                    out.append(f"    {line}")
            ev["threads"] = {}
            for other in tr.lives:
                if other is life:
                    continue
                ost = thread_state(tr, other, g0, g1)
                if ost is None or not ost["spans"]:
                    continue
                ev["threads"][other.key] = state_json(ost)
                out.append(f"  thread {other.tid} {other.name}: {state_line(ost)}")
        else:
            out.append("  no stage stopped for more than 3 periods across this window; the threads through it:")
            ev["threads"] = {}
            for lf in tr.lives:
                st = thread_state(tr, lf, e["w0"], e["w1"])
                if st is None or not st["spans"]:
                    continue  # not sampled here (another lifetime or run)
                ev["threads"][lf.key] = state_json(st)
                out.append(f"  thread {lf.tid} {lf.name}: {state_line(st)}")
        if pulls:
            oc = {}
            for (_, a, b) in pulls:
                oc[PULL_OUTCOME.get(b, str(b))] = oc.get(PULL_OUTCOME.get(b, str(b)), 0) + 1
            if tr.kind == "file":
                waits = sorted(a or 0 for (_, a, _) in pulls)
                out.append(f"  capture calls in the window: {len(pulls)} ("
                           + ", ".join(f"{v} {k}" for k, v in sorted(oc.items())) + f"), longest wait {ms(waits[-1])}")
            else:
                depth = sorted((a or 0) & 0xFFFFFFFF for (_, a, _) in pulls)
                out.append(f"  capture calls in the window: {len(pulls)} ("
                           + ", ".join(f"{v} {k}" for k, v in sorted(oc.items())) + f"), synchroniser depth {depth[0]}..{depth[-1]}")
        j["events"].append(ev)
    return "\n".join(out) + "\n", j


def main(argv):
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    ap.add_argument("trace")
    ap.add_argument("--frames")
    ap.add_argument("--out")
    ap.add_argument("--json")
    ap.add_argument("--gap-periods", type=float, default=3.0)
    ap.add_argument("--excerpt", type=int, default=40)
    args = ap.parse_args(argv)
    try:
        tr = Trace(args.trace)
        frames = read_frames(args.frames) if args.frames else None
    except Bad as e:
        print(f"input-trace-report: {e}", file=sys.stderr)
        return 2
    text, j = report(tr, frames, args)
    if args.out:
        with open(args.out, "w") as f:
            f.write(text)
    else:
        sys.stdout.write(text)
    if args.json:
        with open(args.json, "w") as f:
            json.dump(j, f, indent=1)
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
