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
    stopped first and on which thread, that thread's sampled state through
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
TRACE_HEAD = "mono_ns,tid,point,seq,a,b,state,minflt,majflt,utime,stime,cpu_ns,wait_ns,slices,text"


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


class Trace:
    def __init__(self, path):
        self.notes = []
        self.runs = []       # per run: {"head": first header line, "footer": text or None}
        self.stage = {}      # point -> list of (t, tid, seq, a, b), in file order
        self.sched = {}      # tid -> list of dict, in time order
        self.names = {}      # tid -> name
        self.gone = {}       # tid -> t
        self.dropped = 0
        self.bad_lines = 0
        try:
            f = open(path, newline="")
        except OSError as e:
            raise Bad(f"cannot read {path}: {e}")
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
                    if line != TRACE_HEAD:
                        raise Bad(f"{path}:{n}: not an input trace (header {line[:80]!r})")
                    head_seen = True
                    continue
                if line == TRACE_HEAD:
                    continue  # the next run's header
                c = line.split(",")
                if len(c) != 15:
                    self.bad_lines += 1
                    continue
                try:
                    t, tid, point = int(c[0]), int(c[1]), c[2]
                    if point in STAGES:
                        a = int(c[4]) if c[4] else None
                        self.stage.setdefault(point, []).append((t, tid, int(c[3]), a, int(c[5]), len(self.runs)))
                    elif point == "sched":
                        self.sched.setdefault(tid, []).append({
                            "t": t, "state": c[6], "minflt": int(c[7]), "majflt": int(c[8]),
                            "utime": int(c[9]), "stime": int(c[10]), "cpu_ns": int(c[11]),
                            "wait_ns": int(c[12]), "slices": int(c[13]), "wchan": c[14] or "0"})
                    elif point == "thread":
                        self.names[tid] = c[14]
                    elif point == "gone":
                        self.gone[tid] = t
                    elif point == "drops":
                        self.dropped = max(self.dropped, int(c[4]))
                    else:
                        self.bad_lines += 1
                except ValueError:
                    self.bad_lines += 1
            if not head_seen:
                raise Bad(f"{path}: no header line (an empty or truncated trace)")
        for v in self.stage.values():
            v.sort(key=lambda r: r[0])
        self.times = {p: [r[0] for r in v] for p, v in self.stage.items()}
        self.footer = self.runs[-1]["footer"] if self.runs else None
        for v in self.sched.values():
            v.sort(key=lambda r: r["t"])
        self.sched_t = {tid: [r["t"] for r in v] for tid, v in self.sched.items()}
        self.kind = "file" if "conv" in self.stage or "read" in self.stage else "ndi"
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

    def name(self, tid):
        return self.names.get(tid, "?")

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
                best = (a, b, self.stage[point][i][1])
        return best

    def sched_rows(self, tid, g0, g1):
        """The thread's sched rows from the last at or before g0 to the first
        at or after g1."""
        ts = self.sched_t.get(tid, [])
        rows = self.sched.get(tid, [])
        lo = max(0, bisect.bisect_right(ts, g0) - 1)
        hi = min(len(ts), bisect.bisect_left(ts, g1) + 1)
        return rows[lo:hi]


def in_flight(tr, t):
    """Frames between the stages at time t, within the core run that is
    running then: file `demux - dec_out` (in decodebin's multiqueue, and the
    decoder) and `conv - taken pulls` (in the appsink); NDI `sink - taken
    or repeated pulls` is not a depth (the synchroniser repeats), so only the
    file's two are given. None before the first record."""
    if tr.kind != "file":
        return None
    last = [tr.stage[p][bisect.bisect_right(tr.times[p], t) - 1]
            for p in ("demux", "dec_out", "conv", "pull")
            if p in tr.stage and bisect.bisect_right(tr.times[p], t) > 0]
    if not last:
        return None
    run = max(last, key=lambda r: r[0])[5]

    def count(point, pred=None):
        rs = tr.stage.get(point, [])
        i = bisect.bisect_right(tr.times.get(point, []), t)
        return sum(1 for r in rs[:i] if r[5] == run and (pred is None or pred(r)))
    d, o, c = count("demux"), count("dec_out"), count("conv")
    p = count("pull", lambda r: r[4] == 0)
    return {"multiqueue": d - o, "appsink": c - p}


def thread_state(tr, tid, g0, g1):
    """Time in each (state, wchan) over [g0, g1], and the counter deltas."""
    rows = tr.sched_rows(tid, g0, g1)
    if not rows:
        return None
    spans = {}
    for i, r in enumerate(rows):
        s = max(r["t"], g0)
        e = min(rows[i + 1]["t"] if i + 1 < len(rows) else g1, g1)
        if e > s:
            k = (r["state"], r["wchan"])
            spans[k] = spans.get(k, 0) + (e - s)
    first, last = rows[0], rows[-1]
    d = {k: last[k] - first[k] for k in ("minflt", "majflt", "cpu_ns", "wait_ns", "slices", "utime", "stime")}
    covered = last["t"] >= g1 and first["t"] <= g0
    return {"spans": sorted(spans.items(), key=lambda kv: -kv[1]), "delta": d, "rows": rows,
            "from": first["t"], "to": last["t"], "covered": covered}


def state_line(st):
    if st is None:
        return "no sched rows (sampler off, or the thread was not sampled)"
    total = sum(v for _, v in st["spans"]) or 1
    sp = ", ".join(f"{s}{'/' + w if w not in ('0', '') else ''} {ms(v)} ({100 * v / total:.0f} %)" for (s, w), v in st["spans"][:4])
    d = st["delta"]
    cov = "" if st["covered"] else " (rows do not cover the whole gap)"
    return (f"{sp}; faults +{d['minflt']} minor +{d['majflt']} major; on CPU {ms(d['cpu_ns'])}, "
            f"runnable waiting {ms(d['wait_ns'])}, {d['slices']} slices{cov}")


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
            stages.append({"stage": p, "last_before": g[0], "first_after": g[1], "gap_ns": g[1] - g[0], "tid": g[2]})
    stopped = [s for s in stages if s["gap_ns"] > 3 * PERIOD_NS]
    first = None
    if stopped:
        # Earliest to stop; on a tie within 1 ms the upstream stage.
        t0 = min(s["last_before"] for s in stopped)
        first = next(s for s in sorted(stopped, key=lambda s: tr.order.index(s["stage"])) if s["last_before"] - t0 <= 1_000_000)
    pulls = []
    for (t, tid, seq, a, b, _run) in tr.stage.get("pull", []):
        if w0 <= t <= w1:
            pulls.append((t, a, b))
    return stages, first, pulls


def report(tr, frames, args):
    out = []
    period = PERIOD_NS
    gap_limit = args.gap_periods * period
    j = {"kind": tr.kind, "arrival_stage": tr.arrival, "dropped": tr.dropped, "bad_lines": tr.bad_lines,
         "stages": {}, "threads": {}, "events": []}
    t_lo, t_hi = tr.span()
    out.append(f"input trace: {args.trace}")
    out.append(f"  {tr.kind} input; arrival stage {tr.arrival}; span {ms(t_hi - t_lo)}; "
               f"{sum(len(v) for v in tr.stage.values())} records, {tr.dropped} dropped (queue full), "
               f"{sum(len(v) for v in tr.sched.values())} sched rows, {tr.bad_lines} unreadable lines")
    if len(tr.runs) > 1:
        out.append(f"  {len(tr.runs)} core runs in this file (a core restarted on the same path):")
        for k, r in enumerate(tr.runs, 1):
            out.append(f"    run {k}: {r['head']}; {'footer: ' + r['footer'] if r['footer'] else 'no footer (killed, or stopped by a signal)'}")
    j["runs"] = [{"head": r["head"], "footer": r["footer"]} for r in tr.runs]
    if tr.footer:
        out.append(f"  footer: {tr.footer}")
    else:
        out.append("  no footer: the core did not end cleanly (killed?); the trace runs to its last drain")
    for n in tr.notes:
        out.append(f"  # {n}")
    for tid in sorted(set(tr.names) | set(tr.sched)):
        out.append(f"  thread {tid} {tr.name(tid)}{' (gone)' if tid in tr.gone else ''}")

    out.append("")
    out.append("whole run, per stage (inter-arrival of consecutive records):")
    out.append(f"  {'stage':8} {'records':>8} {'p50':>9} {'p99':>9} {'max':>10} {'gaps>50ms':>10}  threads")
    for p in tr.order:
        ts = tr.times.get(p, [])
        rs = tr.stage.get(p, [])
        # Within one core run only.
        d = sorted(b[0] - a[0] for a, b in zip(rs, rs[1:]) if a[5] == b[5])
        tids = sorted({r[1] for r in tr.stage.get(p, [])})
        g50 = sum(1 for x in d if x > GAP_50_MS)
        row = {"records": len(ts), "p50_ns": pct(d, 0.5), "p99_ns": pct(d, 0.99), "max_ns": d[-1] if d else None,
               "gaps_over_50ms": g50, "tids": tids}
        j["stages"][p] = row
        if not ts:
            out.append(f"  {p:8} {0:>8} (no records)")
            continue
        f = lambda v: "-" if v is None else f"{v / 1e6:.2f}"
        out.append(f"  {p:8} {len(ts):>8} {f(row['p50_ns']):>9} {f(row['p99_ns']):>9} {f(row['max_ns']):>10} {g50:>10}  "
                   + ", ".join(f"{t} {tr.name(t)}" for t in tids))
    out.append("  (milliseconds)")
    for tid, rows in sorted(tr.sched.items()):
        if len(rows) < 2:
            continue
        a, b = rows[0], rows[-1]
        states = {}
        for i, r in enumerate(rows[:-1]):
            states[r["state"]] = states.get(r["state"], 0) + rows[i + 1]["t"] - r["t"]
        tot = sum(states.values()) or 1
        th = {"name": tr.name(tid), "minflt": b["minflt"] - a["minflt"], "majflt": b["majflt"] - a["majflt"],
              "wait_ns": b["wait_ns"] - a["wait_ns"], "cpu_ns": b["cpu_ns"] - a["cpu_ns"],
              "states": {k: v / tot for k, v in states.items()}}
        j["threads"][str(tid)] = th
        out.append(f"  thread {tid} {tr.name(tid)}: faults +{th['minflt']} minor +{th['majflt']} major, on CPU "
                   f"{ms(th['cpu_ns'])}, runnable waiting {ms(th['wait_ns'])}; time in state "
                   + ", ".join(f"{k} {100 * v:.1f} %" for k, v in sorted(th["states"].items(), key=lambda kv: -kv[1])))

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
            mark = " <- stopped first" if first and s is first else ""
            out.append(f"  {s['stage']:8} last before {s['last_before']} first after {s['first_after']} gap {ms(s['gap_ns'])} "
                       f"(tid {s['tid']} {tr.name(s['tid'])}){mark}")
        missing = [p for p in tr.order if p in tr.stage and not any(s["stage"] == p for s in stages)]
        if missing:
            out.append(f"  no records on both sides of the window: {', '.join(missing)}")
        if first:
            g0, g1, tid = first["last_before"], first["first_after"], first["tid"]
            st = thread_state(tr, tid, g0, g1)
            ev["first_stopped"] = {"stage": first["stage"], "tid": tid, "name": tr.name(tid), "gap_ns": g1 - g0,
                                   "state": None if st is None else {"spans": [[s, w, v] for (s, w), v in st["spans"]],
                                                                     "delta": st["delta"], "covered": st["covered"]}}
            out.append(f"  stopped first: {first['stage']} on thread {tid} {tr.name(tid)}, for {ms(g1 - g0)}")
            occ = [(lbl, in_flight(tr, t)) for lbl, t in (("at its stop", g0), ("mid-gap", (g0 + g1) // 2), ("at its restart", g1))]
            if occ[0][1] is not None:
                ev["in_flight"] = {lbl: o for lbl, o in occ}
                out.append("  frames in flight (demux - dec_out = multiqueue and decoder; conv - taken pulls = appsink): "
                           + "; ".join(f"{lbl} {o['multiqueue']} / {o['appsink']}" for lbl, o in occ))
            out.append(f"  its state through the gap: {state_line(st)}")
            if st:
                for line in excerpt(st, args.excerpt):
                    out.append(f"    {line}")
            for other in sorted(tr.sched):
                ost = thread_state(tr, other, g0, g1)
                if other == tid or ost is None or not ost["spans"]:
                    continue
                out.append(f"  thread {other} {tr.name(other)}: {state_line(ost)}")
        else:
            out.append("  no stage stopped for more than 3 periods across this window; the threads through it:")
            ev["threads"] = {}
            for tid in sorted(tr.sched):
                st = thread_state(tr, tid, e["w0"], e["w1"])
                if st is None or not st["spans"]:
                    continue  # not sampled here (another core run's thread)
                ev["threads"][str(tid)] = {"spans": [[s, w, v] for (s, w), v in st["spans"]], "delta": st["delta"]}
                out.append(f"  thread {tid} {tr.name(tid)}: {state_line(st)}")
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
