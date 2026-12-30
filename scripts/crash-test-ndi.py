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
`input_no_signal` counter of the case's summary.json; and, with a trace
(<case>/input-trace.csv), the `sink` arrival gaps over 50 ms. Zero of all of
them is `clean`; anything else, or missing evidence, is `NOT clean`. It
writes <case>/input-signal.txt and .json and prints the line.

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


def sink_gaps(path, t0, t1):
    """`sink` arrival gaps over 50 ms inside [t0, t1], within one core run of
    an input trace; None without a trace."""
    if not os.path.isfile(path):
        return None
    run, last, gaps = 0, None, 0
    with open(path) as f:
        for line in f:
            if line.startswith("# notele input trace"):
                run, last = run + 1, None
                continue
            c = line.rstrip("\n").split(",")
            if len(c) < 15 or c[2] != "sink":
                continue
            try:
                t = int(c[0])
            except ValueError:
                continue
            if last is not None and last[0] == run and t0 <= t and last[1] <= t1 and t - last[1] > GAP_50_MS:
                gaps += 1
            last = (run, t)
    return gaps


def signals(cdir):
    name = os.path.basename(os.path.normpath(cdir))
    ev = {"case": name, "missing": []}
    span = frames_span(os.path.join(cdir, "report", "frames.csv"))
    if span is None:
        ev["missing"].append("frames.csv")
        t0 = t1 = None
    else:
        rows, t0, t1 = span
        codes = {}
        for r in rows:
            k = SIGNAL.get(int(r["signal"]), f"code {r['signal']}")
            codes[k] = codes.get(k, 0) + 1
        ev["frames"] = len(rows)
        ev["non_valid"] = {k: v for k, v in codes.items() if k != "valid"}
    try:
        with open(os.path.join(cdir, "report", "summary.json")) as f:
            sj = json.load(f)
        ev["repeated"] = sj.get("repeated")
        ev["dropped"] = sj.get("dropped")
        ev["input_no_signal"] = sj.get("counters", {}).get("input_no_signal")
        for k in ("repeated", "dropped", "input_no_signal"):
            if ev[k] is None:
                ev["missing"].append(f"summary.json {k}")
    except (OSError, ValueError):
        ev["missing"].append("summary.json")
    if t0 is not None:
        g = sink_gaps(os.path.join(cdir, "input-trace.csv"), t0, t1)
        if g is not None:
            ev["sink_gaps_over_50ms"] = g
    bad = {k: v for k, v in ev.get("non_valid", {}).items() if v}
    for k in ("repeated", "dropped", "input_no_signal", "sink_gaps_over_50ms"):
        if ev.get(k):
            bad[k] = ev[k]
    ev["clean"] = not bad and not ev["missing"]
    ev["counts"] = bad
    what = "clean" if ev["clean"] else "NOT clean (" + ", ".join(
        [f"{k} {v}" for k, v in bad.items()] + [f"no {m}" for m in ev["missing"]]) + ")"
    line = (f"case {name}: NDI receive evidence {what}; {ev.get('frames', 0)} frames.csv records, "
            f"non-valid {sum(ev.get('non_valid', {}).values())}, repeated {ev.get('repeated')}, "
            f"dropped {ev.get('dropped')}, input_no_signal {ev.get('input_no_signal')}"
            + (f", sink gaps over 50 ms {ev['sink_gaps_over_50ms']}" if "sink_gaps_over_50ms" in ev else ", no trace"))
    with open(os.path.join(cdir, "input-signal.txt"), "w") as f:
        f.write(line + "\n")
    with open(os.path.join(cdir, "input-signal.json"), "w") as f:
        json.dump(ev, f, indent=1)
    print(line)
    return 0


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
    # Receive side, over every case of the manifest.
    dirty, clean_n = [], 0
    for c in cases:
        try:
            with open(os.path.join(run, "cases", c, "input-signal.json")) as f:
                ev = json.load(f)
        except (OSError, ValueError):
            dirty.append(f"{c}: no receive evidence")
            continue
        if ev.get("clean"):
            clean_n += 1
        else:
            parts = [f"{k} {v}" for k, v in ev.get("counts", {}).items()] + [f"no {x}" for x in ev.get("missing", [])]
            dirty.append(f"{c}: {', '.join(parts)}")
    if cases and not dirty:
        lines.append(f"NDI receive evidence: clean ({clean_n} cases: no non-valid frame, repeat, drop, "
                     "no-signal or sink gap over 50 ms)")
    else:
        lines.append("NDI receive evidence: NOT clean (" + ("; ".join(dirty) if dirty else "no case in the manifest") + ")")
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
