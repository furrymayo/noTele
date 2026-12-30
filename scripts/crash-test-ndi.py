#!/usr/bin/env python3
"""scripts/crash-test-ndi.py: what an NDI crash run can claim
(crash-test.sh --input ndi; D-069 f as amended).

  crash-test-ndi.py check --pid <sender pid> --log <ndi-send.csv>
                          --record <ndi-source.csv> --label <text>
  crash-test-ndi.py signals <case dir>
  crash-test-ndi.py finalise <run dir> [--runner-failed 0|1]

`check` asks whether the run's own test sender still runs (`kill -0`) and
still feeds frames: its send log (one `n,send_ns` row per frame handed to
`ndisink`, send_ns the frame's scheduled timestamp `base + pts` on the
pipeline's realtime clock, not a measured transmission time) has grown since
the previous check (when that was at least MIN_GROWTH_S ago) and its newest
row is at most MAX_AGE_S old. It appends one row to the record and exits 0
valid, 1 not valid (gone or stalled), 3 when it could not write its record
(the runner treats any non-zero exit as a failure, sticky).

`signals` writes the receiving side's evidence for one case over the case's
measured span (its frames.csv, first to last tick): frames.csv's records
with a signal other than valid, by code; `repeated`, `dropped` and the
`input_no_signal` counter of the case's summary.json; and, when the run asked
for --trace (the manifest's input_trace), the `sink` arrival gaps over 50 ms
in <case>/input-trace.csv, which must cover the span (a sink record no later
than 50 ms after its first tick and one no earlier than 50 ms before its
last; second amendment f) and have a sink record inside it, each gap formed
with the records just outside the span and clipped to it (fifth amendment
f). Zero of all of them is `clean`; a nonzero count
or a missing frames.csv/summary.json is `NOT clean`; a requested trace that
is missing, empty, header-only or short is `unavailable`, never clean;
without --trace the sink gaps are `not measured`. A case whose target is the
video core (the manifest's case_targets, from crash-test.sh's case
definitions; third amendment f) is judged outside each round's fault window,
[t_event_ns, t_ref_ns + 500 ms] from its rounds-raw.csv (the same
CLOCK_MONOTONIC as frames.csv and the trace), validated and never stretched
(fifth amendment f): every row the case's and the run's attempt, rounds
1..N exactly as the manifest's, in order, t_event <= t_ref <= t_event + the
case's hold (the manifest's case_holds_ms) + 500 ms, no window reaching the
next round's t_event; a row that fails makes the case `unavailable` with
the reason. Non-valid runs that begin in
a window, and sink gaps that overlap one (fourth amendment f: the last sink
record lands just before t_event), are that round's own fault gap, listed
per round with their length, start offset and codes and never counted,
except a run's frames past its window's end, which count as non-valid
frames outside the windows (fifth amendment f); of a
sink gap that overlaps a window, its part before t_event and its part past
the window's end each count as a gap when over 50 ms. Its summary.json
counters cover the faults and are reported, not judged; its repeats and
drops are judged per tick outside the windows instead, from frames.csv by
the summary's own definitions (report.rs: a tick whose frame is not
tick - D repeats; an input frame 0..frames_in - 1 no tick presented is
dropped, placed at the tick that would have presented it, frame + D), with
D, the mode and frames_in from summary.json (without them, `unavailable`);
no rounds-raw.csv or no frames.csv makes it `unavailable`. It writes <case>/input-signal.txt (the
line, then one line per round) and .json and prints them.

`finalise` reads them after crash-test-report.py has written summary.txt,
for an NDI run: one line `NDI receive evidence: clean` or `NOT clean (...)`
over the manifest's cases (evidence, not a verdict: the report's rounds and
verdict stand), then what the sender checks found. The run is INCOMPLETE
(the summary's last line) when the runner saw a check fail
(--runner-failed 1), when the record lacks a passed end-of-case check
(`case <name>: end`) for any case of the manifest, or holds a failed check:
the sender check only attributes a receive-side failure to the sender; it
never makes a run clean. Exit 0 valid (or not an NDI run), 1 INCOMPLETE.

Standard library only.
"""
import csv
import json
import os
import sys
import time

MAX_AGE_S = 2.0
MIN_GROWTH_S = 1.0
PERIOD_MS = 1001 / 60  # one frame period, ms
GAP_50_MS = 50_000_000
RECORD_HEAD = ["realtime_s", "label", "pid", "alive", "rows", "newest_age_s", "grew", "ok", "why"]
SIGNAL = {0: "valid", 1: "no-signal", 2: "wrong-format", 3: "missing"}


def alive(pid):
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return False
    except PermissionError:
        return True
    return True


def send_log(path):
    """(rows, newest scheduled send_ns) of the sender's log; (0, None) if
    unreadable."""
    try:
        with open(path, "rb") as f:
            data = f.read()
    except OSError:
        return 0, None
    lines = [l for l in data.split(b"\n") if l and not l.startswith(b"n,")]
    newest = None
    for l in reversed(lines):
        parts = l.split(b",")
        if len(parts) == 2 and parts[1].strip().isdigit():
            newest = int(parts[1])
            break
    return len(lines), newest


def read_record(record):
    try:
        with open(record, newline="") as f:
            return list(csv.DictReader(f))
    except OSError:
        return []


def check(pid, log, record, label, now=None):
    now = time.time() if now is None else now
    is_alive = alive(pid)
    rows, newest = send_log(log)
    age = None if newest is None else now - newest / 1e9
    prev = (read_record(record) or [None])[-1]
    grew = None
    if prev is not None and now - float(prev["realtime_s"] or 0) >= MIN_GROWTH_S:
        grew = rows > int(prev["rows"] or 0)
    why = []
    if not is_alive:
        why.append(f"sender pid {pid} is not running")
    if newest is None:
        why.append("its send log has no frame")
    elif age > MAX_AGE_S:
        why.append(f"its newest frame was scheduled {age:.1f} s ago (more than {MAX_AGE_S:.0f} s: stalled)")
    if grew is False:
        why.append(f"its send log did not grow since the previous check ({rows} rows)")
    ok = not why
    line = (f"ndi source {label}: {'ok' if ok else 'INVALID: ' + '; '.join(why)} ({rows} frames handed over"
            + ("" if age is None else f", newest scheduled {age:.2f} s ago") + ")")
    try:
        new = not os.path.exists(record)
        with open(record, "a", newline="") as f:
            w = csv.writer(f)
            if new:
                w.writerow(RECORD_HEAD)
            w.writerow([f"{now:.3f}", label, pid, int(is_alive), rows, "" if age is None else f"{age:.3f}",
                        "" if grew is None else int(grew), int(ok), "; ".join(why)])
    except OSError as e:
        print(f"{line}; and the check could not be recorded ({e}): the run is INCOMPLETE")
        return 3
    print(line)
    return 0 if ok else 1


def frames_span(path):
    """(rows, first tick_ideal, last tick_ideal) of a frames.csv, or None."""
    try:
        with open(path, newline="") as f:
            rows = [r for r in csv.DictReader(f)]
    except OSError:
        return None
    if not rows:
        return None
    try:
        ts = [int(r["tick_ideal"]) for r in rows]
    except (KeyError, ValueError):
        return None
    return rows, min(ts), max(ts)


def sink_evidence(path, t0, t1):
    """What an input trace says about `sink` arrivals over [t0, t1] (second
    and fifth amendments f): ("measured", gaps over 50 ms as (start, end)
    pairs), or ("unavailable", why) when the trace is missing, has no sink
    record, has none inside the span, or does not cover it (no sink record
    within 50 ms after t0, or within 50 ms before t1). The gaps are formed
    from every pair of consecutive sink records, across core runs, whose
    interval meets the span, the records just outside it included, and
    clipped to the span: a gap across either edge counts like any other."""
    if not os.path.isfile(path):
        return "unavailable", "the requested trace is missing"
    ts = []
    with open(path) as f:
        for line in f:
            c = line.rstrip("\n").split(",")
            if len(c) in (15, 16) and c[2] == "sink":
                try:
                    ts.append(int(c[0]))
                except ValueError:
                    continue
    if not ts:
        return "unavailable", "the requested trace has no sink record (empty or header only)"
    ts.sort()
    if ts[0] > t0 + GAP_50_MS or ts[-1] < t1 - GAP_50_MS:
        return "unavailable", (f"the requested trace's sink records ({(ts[0] - t0) / 1e9:+.3f} s to "
                               f"{(ts[-1] - t1) / 1e9:+.3f} s from the span's ends) do not cover the case's span")
    if not any(t0 <= t <= t1 for t in ts):
        return "unavailable", "the requested trace has no sink record inside the case's span"
    gaps = []
    for a, b in zip(ts, ts[1:]):
        if b >= t0 and a <= t1:
            a, b = max(a, t0), min(b, t1)
            if b - a > GAP_50_MS:
                gaps.append((a, b))
    return "measured", gaps


def manifest_of(run):
    try:
        with open(os.path.join(run, "manifest.json")) as f:
            return json.load(f)
    except (OSError, ValueError):
        return {}


def trace_requested(run):
    """The manifest's input_trace (crash-test.sh --trace)."""
    return bool(manifest_of(run).get("input_trace"))


WINDOW_TAIL_NS = 500_000_000  # a fault window runs to t_ref + 500 ms (third amendment f)
HOLD_SLACK_NS = 500_000_000   # t_ref - t_event may exceed the programmed hold by this (fifth amendment f)


def fault_windows(cdir, name, m):
    """([(round, t_event_ns, t_ref_ns + 500 ms)], None) from the case's
    rounds-raw.csv (crash-test.sh), or (None, why). t_event and t_ref are
    `notele-supervisor clock`, the CLOCK_MONOTONIC of frames.csv's
    tick_ideal and the trace's mono_ns. Validated, never stretched or
    clamped (fifth amendment f): every row is this case's and the run's
    attempt, the rounds are 1..N exactly as the manifest's, in order,
    t_event <= t_ref <= t_event + the case's programmed hold (the
    manifest's case_holds_ms) + 500 ms, and no window reaches the next
    round's t_event."""
    try:
        with open(os.path.join(cdir, "rounds-raw.csv"), newline="") as f:
            rows = list(csv.DictReader(f))
    except OSError:
        return None, "rounds-raw.csv missing or unreadable, no fault windows"
    hold = m.get("case_holds_ms", {}).get(name)
    n = m.get("case_rounds", {}).get(name, m.get("rounds"))
    if not isinstance(hold, int) or isinstance(hold, bool) or hold < 0:
        return None, "no programmed hold for it in the manifest's case_holds_ms"
    if not isinstance(n, int) or isinstance(n, bool) or n < 1:
        return None, "the manifest gives no round count for it"
    out = []
    for k, r in enumerate(rows, 1):
        if r.get("case") != name:
            return None, f"rounds-raw.csv row {k} is case {r.get('case')}, not {name}"
        if r.get("attempt") != m.get("attempt"):
            return None, f"rounds-raw.csv row {k} is attempt {r.get('attempt')}, not the run's {m.get('attempt')}"
        try:
            ev, ref = int(r["t_event_ns"]), int(r["t_ref_ns"])
        except (KeyError, TypeError, ValueError):
            return None, f"rounds-raw.csv row {k} has no t_event_ns or t_ref_ns"
        out.append((r.get("round"), ev, ref))
    got = [w[0] for w in out]
    if got != [str(k) for k in range(1, n + 1)]:
        return None, (f"rounds-raw.csv holds rounds {', '.join(map(str, got)) or 'none'}; "
                      f"the manifest asks for 1..{n} in order")
    for k, (rd, ev, ref) in enumerate(out):
        if ev <= 0:
            return None, f"round {rd}: t_event_ns {ev} is not a clock reading"
        if ref < ev:
            return None, f"round {rd}: t_ref_ns is {(ev - ref) / 1e6:.1f} ms before its t_event"
        if ref - ev > hold * 1_000_000 + HOLD_SLACK_NS:
            return None, (f"round {rd}: t_ref_ns is {(ref - ev) / 1e6:.1f} ms after t_event, over its hold "
                          f"{hold} ms + {HOLD_SLACK_NS // 1_000_000} ms")
        if k + 1 < len(out) and ref + WINDOW_TAIL_NS >= out[k + 1][1]:
            return None, f"round {rd}: its window (to t_ref + 500 ms) reaches round {out[k + 1][0]}'s t_event"
    return [(rd, ev, ref + WINDOW_TAIL_NS) for rd, ev, ref in out], None


def non_valid_runs(rows):
    """Runs of consecutive ticks whose signal is not valid: [(first tick
    time, last tick time, frames, codes in order of appearance, and each
    frame's (tick time, code))]."""
    runs, cur = [], None
    for r in sorted(rows, key=lambda r: int(r["tick"])):
        sig, tick, t = int(r["signal"]), int(r["tick"]), int(r["tick_ideal"])
        if sig == 0:
            cur = None
            continue
        code = SIGNAL.get(sig, f"code {sig}")
        if cur is not None and tick == cur["tick"] + 1:
            cur.update(tick=tick, t1=t, frames=cur["frames"] + 1)
            if code not in cur["codes"]:
                cur["codes"].append(code)
            cur["by_code"][code] = cur["by_code"].get(code, 0) + 1
            cur["items"].append((t, code))
        else:
            cur = {"tick": tick, "t0": t, "t1": t, "frames": 1, "codes": [code], "by_code": {code: 1}, "items": [(t, code)]}
            runs.append(cur)
    return runs


def repeats_and_drops(rows, sj):
    """Per tick, by the definitions of the core's summary
    (crates/engine/src/video/report.rs, summarize): ([tick_ideal of each
    tick that presented a frame other than the expected one], [tick_ideal of
    each input frame no tick presented], None), or (None, None, why) when
    frames.csv or summary.json lacks what they need. Expected is `tick - D`
    (`tick` in offline mode), D summary.json's handoff_ticks; the input
    frames are 0..frames_in - 1. A dropped frame is placed at the tick that
    would have presented it, `frame + D` (offline `frame`): that tick's
    tick_ideal from its frames.csv record, or, for a tick frames.csv has no
    record of, on the line through its first and last records (tick_ideal
    is the host clock's origin plus tick times one period)."""
    if sj is None:
        return None, None, "no summary.json (handoff_ticks, mode, frames_in)"
    try:
        d, mode, n_in = int(sj["handoff_ticks"]), sj["mode"], int(sj["frames_in"])
    except (KeyError, TypeError, ValueError):
        return None, None, "summary.json has no handoff_ticks, mode or frames_in"
    if mode not in ("realtime", "offline"):
        return None, None, f"summary.json mode {mode!r}"
    try:
        recs = sorted((int(r["tick"]), int(r["frame"]), int(r["tick_ideal"])) for r in rows)
    except (KeyError, TypeError, ValueError):
        return None, None, "frames.csv has no frame, tick or tick_ideal"
    offline = mode == "offline"
    repeats = [t for k, f, t in recs if f != (k if offline else max(k - d, 0))]
    at = {k: t for k, _f, t in recs}
    presented = {f for _k, f, _t in recs}
    (k0, _f0, t0), (k1, _f1, t1) = recs[0], recs[-1]
    drops = []
    for n in range(n_in):
        if n in presented:
            continue
        k = n if offline else n + d
        if k in at:
            drops.append(at[k])
        elif k1 > k0:
            drops.append(t0 + (k - k0) * (t1 - t0) // (k1 - k0))
        else:
            return None, None, "frames.csv has too few records to place a dropped frame"
    return repeats, drops, None


def signals(cdir):
    name = os.path.basename(os.path.normpath(cdir))
    ev = {"case": name, "missing": []}
    run = os.path.dirname(os.path.dirname(os.path.normpath(cdir)))
    m = manifest_of(run)
    requested = bool(m.get("input_trace"))
    # Third amendment (f): a case whose target is the core (the manifest's
    # case_targets, written by crash-test.sh from its case definitions) is
    # judged outside its fault windows.
    core = m.get("case_targets", {}).get(name) == "core"
    ev["core_targeted"] = core
    unavailable = []
    span = frames_span(os.path.join(cdir, "report", "frames.csv"))
    windows, why = fault_windows(cdir, name, m) if core else (None, None)
    if core and windows is None:
        unavailable.append(f"case {name}: {why}")
    if span is None:
        if core:
            unavailable.append(f"case {name}: no frames.csv")
        else:
            ev["missing"].append("frames.csv")
        rows, t0, t1 = [], None, None
    else:
        rows, t0, t1 = span
        ev["frames"] = len(rows)
    in_window = lambda t: next((w for w in (windows or []) if w[1] <= t <= w[2]), None)
    codes, rounds = {}, {w[0]: {"window": w, "runs": [], "sink_gaps": [], "repeated": 0, "dropped": 0} for w in (windows or [])}
    for r in non_valid_runs(rows):
        w = in_window(r["t0"]) if core else None
        if w is not None:
            # Fifth amendment (f): a run that begins inside a window owns
            # only the window; its frames past the window's end count.
            rounds[w[0]]["runs"].append(r)
            tail = [c for t, c in r["items"] if t > w[2]]
            r["tail"] = len(tail)
            for c in tail:
                codes[c] = codes.get(c, 0) + 1
            continue
        for k, v in r["by_code"].items():
            codes[k] = codes.get(k, 0) + v
    ev["non_valid"] = codes
    sj = None
    try:
        with open(os.path.join(cdir, "report", "summary.json")) as f:
            sj = json.load(f)
        ev["repeated"] = sj.get("repeated")
        ev["dropped"] = sj.get("dropped")
        ev["input_no_signal"] = sj.get("counters", {}).get("input_no_signal")
        for k in ("repeated", "dropped", "input_no_signal"):
            if ev[k] is None and not core:
                ev["missing"].append(f"summary.json {k}")
    except (OSError, ValueError, AttributeError):
        sj = None
        if not core:
            ev["missing"].append("summary.json")
    if core and span is not None:
        # Fifth amendment (f): in a core-targeted case the summary's
        # counters hold the faults, so repeats and drops are judged per tick
        # outside the windows, by the summary's own definitions.
        reps, drops, why = repeats_and_drops(rows, sj)
        if why:
            unavailable.append(f"case {name}: repeats and drops not judged: {why}")
        else:
            out_rep = out_drop = 0
            for t in reps:
                w = in_window(t)
                if w is None:
                    out_rep += 1
                else:
                    rounds[w[0]]["repeated"] += 1
            for t in drops:
                w = in_window(t)
                if w is None:
                    out_drop += 1
                else:
                    rounds[w[0]]["dropped"] += 1
            ev["repeated_outside_windows"], ev["dropped_outside_windows"] = out_rep, out_drop
    gaps = []
    if not requested:
        ev["sink"] = "not measured"
    elif t0 is None:
        ev["sink"], ev["sink_unavailable"] = "unavailable", "no frames.csv span to cover"
    else:
        kind, val = sink_evidence(os.path.join(cdir, "input-trace.csv"), t0, t1)
        ev["sink"] = kind
        if kind == "measured":
            for a, b in val:
                # Fourth amendment (f): a gap that overlaps a window is that
                # round's own (its last record can land just before
                # t_event, which is stamped before the signal is sent); only
                # its part before t_event and its part after the window's
                # end count, each as a gap when over 50 ms.
                w = next((w for w in (windows or []) if a < w[2] and b > w[1]), None) if core else None
                if w is None:
                    gaps.append((a, b))
                    continue
                rounds[w[0]]["sink_gaps"].append((a, b))
                if w[1] - a > GAP_50_MS:
                    gaps.append((a, w[1]))
                if b - w[2] > GAP_50_MS:
                    gaps.append((w[2], b))
            ev["sink_gaps_over_50ms"] = len(gaps)
        else:
            ev["sink_unavailable"] = val
    if core:
        ev["windows"] = [{"round": k, "t_event_ns": v["window"][1], "window_end_ns": v["window"][2],
                          "runs": [{"frames": r["frames"], "codes": r["codes"], "from_event_ms": (r["t0"] - v["window"][1]) / 1e6,
                                    "past_window_end": r["tail"]}
                                   for r in v["runs"]],
                          "sink_gaps_ms": [(b - a) / 1e6 for a, b in v["sink_gaps"]],
                          "repeated": v["repeated"], "dropped": v["dropped"]} for k, v in rounds.items()]
    bad = {k: v for k, v in codes.items() if v}
    # The counters cover the whole case: in a core-targeted case they hold
    # the faults and cannot be split by window, so they are reported there,
    # not judged; frames.csv judges every tick.
    for k in ("repeated", "dropped", "input_no_signal") if not core else ("repeated_outside_windows", "dropped_outside_windows"):
        if ev.get(k):
            bad[k] = ev[k]
    if ev.get("sink_gaps_over_50ms"):
        bad["sink_gaps_over_50ms"] = ev["sink_gaps_over_50ms"]
    if ev["sink"] == "unavailable":
        unavailable.append(f"case {name}: {ev.get('sink_unavailable')}")
    ev["counts"] = bad
    if core and (windows is None or span is None):
        # Without its windows (or its frames) a core-targeted case cannot be
        # told apart from its own faults: no evidence, never clean.
        ev["status"], ev["why"] = "unavailable", "; ".join(unavailable)
        what = f"unavailable ({ev['why']})"
    elif bad or ev["missing"]:
        ev["status"] = "NOT clean"
        what = "NOT clean (" + ", ".join([f"{k} {v}" for k, v in bad.items()] + [f"no {x}" for x in ev["missing"]]) + ")"
    elif unavailable:
        ev["status"], ev["why"] = "unavailable", "; ".join(unavailable)
        what = f"unavailable ({ev['why']})"
    else:
        ev["status"] = "clean"
        what = "clean"
    ev["clean"] = ev["status"] == "clean"
    line = (f"case {name}: NDI receive evidence {what}; {ev.get('frames', 0)} frames.csv records, "
            + (f"judged outside {len(windows or [])} fault windows (target: the core), " if core else "")
            + f"non-valid {sum(codes.values())}, repeated {ev.get('repeated')}, "
            f"dropped {ev.get('dropped')}, input_no_signal {ev.get('input_no_signal')}"
            + (" (whole case, faults included: reported, not judged); outside the windows, per tick: repeated "
               f"{ev.get('repeated_outside_windows', 'unavailable')}, dropped {ev.get('dropped_outside_windows', 'unavailable')}"
               if core else "")
            + {"measured": f", sink gaps over 50 ms {ev.get('sink_gaps_over_50ms')}",
               "unavailable": f", sink gaps unavailable ({ev.get('sink_unavailable')})",
               "not measured": ", sink gaps not measured (no --trace)"}[ev["sink"]])
    lines = [line]
    for k, v in rounds.items():
        w0, w1 = v["window"][1], v["window"][2]
        parts = [f"{r['frames']} frames from {(r['t0'] - w0) / 1e6:+.1f} ms "
                 f"({(r['t1'] - r['t0']) / 1e6 + PERIOD_MS:.1f} ms), codes {', '.join(r['codes'])}"
                 + (f", {r['tail']} past the window's end, counted" if r["tail"] else "") for r in v["runs"]]
        parts += [f"sink gap {(b - a) / 1e6:.1f} ms from {(a - w0) / 1e6:+.1f} ms" for a, b in v["sink_gaps"]]
        if v["repeated"] or v["dropped"]:
            parts.append(f"{v['repeated']} repeated, {v['dropped']} dropped")
        sep = f" ({len(v['runs'])} separate non-valid runs)" if len(v["runs"]) > 1 else ""
        lines.append(f"  round {k}: fault window {(w1 - w0) / 1e6:.1f} ms from t_event{sep}: "
                     + ("; ".join(parts) if parts else "no non-valid frame and no sink gap"))
    with open(os.path.join(cdir, "input-signal.txt"), "w") as f:
        f.write("\n".join(lines) + "\n")
    with open(os.path.join(cdir, "input-signal.json"), "w") as f:
        json.dump(ev, f, indent=1)
    print("\n".join(lines))
    return 0


def core_note(core_cases):
    if not core_cases:
        return ""
    return ("; outside each round's fault window for the core-targeted " + ", ".join(core_cases)
            + ", repeats and drops per tick from frames.csv; their summary.json counters include the faults"
            " and are reported, not judged")


def finalise(run, runner_failed=0):
    try:
        with open(os.path.join(run, "manifest.json")) as f:
            m = json.load(f)
    except (OSError, ValueError):
        m = {}
    if m.get("input_kind", "file") != "ndi":
        return 0
    cases = [c for c in m.get("cases", []) if c != "baseline"]
    lines = []
    # Receive side, over every case of the manifest (second amendment f: a
    # requested trace must be there and cover each case's span).
    requested = bool(m.get("input_trace"))
    dirty, unavailable, core_cases, clean_n = [], [], [], 0
    for c in cases:
        try:
            with open(os.path.join(run, "cases", c, "input-signal.json")) as f:
                ev = json.load(f)
        except (OSError, ValueError):
            dirty.append(f"{c}: no receive evidence")
            continue
        parts = [f"{k} {v}" for k, v in ev.get("counts", {}).items()] + [f"no {x}" for x in ev.get("missing", [])]
        sink = ev.get("sink", "unavailable" if requested else "not measured")
        if ev.get("core_targeted"):
            core_cases.append(f"{c} ({len(ev.get('windows', []))} fault windows)")
        if ev.get("status") == "unavailable" and ev.get("core_targeted"):
            # Its faults cannot be told apart from the rest: no evidence.
            unavailable.append(ev.get("why", f"{c}: unavailable"))
        elif parts:
            dirty.append(f"{c}: {', '.join(parts)}")
        elif ev.get("status") == "unavailable":
            unavailable.append(ev.get("why", f"{c}: unavailable"))
        elif requested and sink != "measured":
            unavailable.append(f"{c}: {ev.get('sink_unavailable', 'no sink evidence')}")
        elif ev.get("clean"):
            clean_n += 1
        else:
            dirty.append(f"{c}: not clean")
    if dirty:
        lines.append("NDI receive evidence: NOT clean (" + "; ".join(dirty + unavailable) + ")")
    elif unavailable:
        lines.append("NDI receive evidence: unavailable (" + "; ".join(unavailable) + ")")
    elif not cases:
        lines.append("NDI receive evidence: NOT clean (no case in the manifest)")
    elif requested:
        lines.append(f"NDI receive evidence: clean ({clean_n} cases: no non-valid frame, repeat, drop, "
                     "no-signal or sink gap over 50 ms" + core_note(core_cases) + ")")
    else:
        lines.append(f"NDI receive evidence: clean ({clean_n} cases: no non-valid frame, repeat, drop or "
                     "no-signal; sink gaps not measured: the run had no --trace" + core_note(core_cases) + ")")
    # The sender's checks.
    rows = read_record(os.path.join(run, "ndi-source.csv"))
    bad = [r for r in rows if r.get("ok") != "1"]
    ended = {r["label"] for r in rows if r.get("ok") == "1"}
    no_end = [c for c in cases if f"case {c}: end" not in ended]
    lines.append(f"NDI source: {len(rows)} checks of the run's test sender, {len(bad)} failed, "
                 f"{len(no_end)} cases without a passed end-of-case check")
    for r in bad[:12]:
        lines.append(f"  {r['label']}: {r['why']}")
    why = []
    if runner_failed:
        why.append("the runner saw a sender check fail (some may not have been recorded)")
    if not rows:
        why.append("no sender check was recorded")
    if bad:
        why.append(f"{len(bad)} sender checks failed")
    if no_end:
        why.append("no passed end-of-case check for " + ", ".join(no_end))
    if why:
        lines.append("INCOMPLETE: the NDI test sender was not shown alive and sending at every checkpoint "
                     f"(D-069 f, as amended): {'; '.join(why)}; its rounds are listed above")
    try:
        with open(os.path.join(run, "summary.txt"), "a") as f:
            f.write("\n".join(lines) + "\n")
    except OSError as e:
        print(f"crash-test-ndi: cannot append to summary.txt: {e}", file=sys.stderr)
        why.append("summary.txt not writable")
    print("\n".join(lines))
    return 1 if why else 0


def main(argv):
    if len(argv) >= 2 and argv[1] == "check":
        a = dict(zip(argv[2::2], argv[3::2]))
        try:
            return check(int(a["--pid"]), a["--log"], a["--record"], a["--label"])
        except (KeyError, ValueError):
            pass
    elif len(argv) in (3, 5) and argv[1] == "finalise":
        flag = 0
        if len(argv) == 5 and argv[3] == "--runner-failed":
            flag = 1 if argv[4] not in ("0", "") else 0
        return finalise(argv[2], flag)
    elif len(argv) == 3 and argv[1] == "signals":
        return signals(argv[2])
    print(__doc__.split("\n\n")[1], file=sys.stderr)
    return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv))
