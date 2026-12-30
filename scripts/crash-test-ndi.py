#!/usr/bin/env python3
"""scripts/crash-test-ndi.py: the NDI source's validity in a crash run
(crash-test.sh --input ndi; review B2, D-069 f as amended).

  crash-test-ndi.py check --pid <sender pid> --log <ndi-send.csv>
                          --record <ndi-source.csv> --label <text>
  crash-test-ndi.py finalise <run dir>
  crash-test-ndi.py signals <case dir>

`check` asks whether the run's own test sender still runs (`kill -0`) and
still sends: its send log (one `n,send_ns` row per frame, send_ns its
CLOCK_REALTIME send time) has grown since the previous check and its newest
frame is at most MAX_AGE_S old. It appends one row to the record and exits
0 when the sender is valid, 1 when it is not (gone or stalled).

`finalise` reads the record after crash-test-report.py has written
summary.txt and, for an NDI run, appends what the checks found. A sender
that was gone or stalled at any check, or a run with no check recorded,
makes the run INCOMPLETE: the evidence does not show NDI was being sent, so
its rounds cannot say NDI was clean. That is a validity rule on the
run's evidence, like D-068 (j)'s incomplete runs, not a threshold; the
report's own rows and rules are left as they are, the rounds stay listed,
and the INCOMPLETE line becomes summary.txt's last (the run's verdict).
Exit 0 valid (or not an NDI run), 1 invalid.

`signals` writes <case>/input-signal.txt: the core's `input_no_signal`
counter (report/summary.json) and frames.csv's records by signal code
(valid, no-signal, wrong-format, missing), so a clean claim reads every
non-valid frame, not only ring misses; it prints the same line.

Standard library only.
"""
import csv
import json
import os
import sys
import time

MAX_AGE_S = 2.0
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
    """(rows, newest send_ns) of the sender's log; (0, None) if unreadable."""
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


def previous(record):
    try:
        with open(record, newline="") as f:
            rows = list(csv.DictReader(f))
    except OSError:
        return None
    return rows[-1] if rows else None


def check(pid, log, record, label, now=None):
    now = time.time() if now is None else now
    is_alive = alive(pid)
    rows, newest = send_log(log)
    age = None if newest is None else now - newest / 1e9
    prev = previous(record)
    grew = None if prev is None else rows > int(prev["rows"] or 0)
    why = []
    if not is_alive:
        why.append(f"sender pid {pid} is not running")
    if newest is None:
        why.append("its send log has no frame")
    elif age > MAX_AGE_S:
        why.append(f"its newest frame was sent {age:.1f} s ago (more than {MAX_AGE_S:.0f} s: stalled)")
    if grew is False:
        why.append(f"its send log did not grow since the previous check ({rows} rows)")
    ok = not why
    new = not os.path.exists(record)
    with open(record, "a", newline="") as f:
        w = csv.writer(f)
        if new:
            w.writerow(RECORD_HEAD)
        w.writerow([f"{now:.3f}", label, pid, int(is_alive), rows, "" if age is None else f"{age:.3f}",
                    "" if grew is None else int(grew), int(ok), "; ".join(why)])
    print(f"ndi source {label}: {'ok' if ok else 'INVALID: ' + '; '.join(why)} ({rows} frames sent"
          + ("" if age is None else f", newest {age:.2f} s ago") + ")")
    return 0 if ok else 1


def finalise(run):
    try:
        with open(os.path.join(run, "manifest.json")) as f:
            kind = json.load(f).get("input_kind", "file")
    except (OSError, ValueError):
        kind = "file"
    if kind != "ndi":
        return 0
    record = os.path.join(run, "ndi-source.csv")
    try:
        with open(record, newline="") as f:
            rows = list(csv.DictReader(f))
    except OSError:
        rows = []
    bad = [r for r in rows if r.get("ok") != "1"]
    ages = [float(r["newest_age_s"]) for r in rows if r.get("newest_age_s")]
    lines = []
    if not rows:
        lines.append("NDI source: no sender check was recorded (ndi-source.csv missing or empty)")
    else:
        lines.append(f"NDI source: {len(rows)} checks of the run's test sender, {len(bad)} failed"
                     + (f"; newest frame at most {max(ages):.2f} s old when it was checked" if ages else ""))
        for r in bad[:12]:
            lines.append(f"  {r['label']}: {r['why']}")
    invalid = not rows or bad
    if invalid:
        lines.append("INCOMPLETE: the NDI test sender was not shown alive and sending through the run "
                     "(D-069 f, as amended): its rounds are listed above but are not evidence that NDI was clean")
    with open(os.path.join(run, "summary.txt"), "a") as f:
        f.write("\n".join(lines) + "\n")
    print("\n".join(lines))
    return 1 if invalid else 0


def signals(cdir):
    counts, total = {}, 0
    fp = os.path.join(cdir, "report", "frames.csv")
    try:
        with open(fp, newline="") as f:
            for r in csv.DictReader(f):
                k = SIGNAL.get(int(r["signal"]), f"code {r['signal']}")
                counts[k] = counts.get(k, 0) + 1
                total += 1
    except (OSError, ValueError, KeyError):
        counts = None
    try:
        with open(os.path.join(cdir, "report", "summary.json")) as f:
            nosig = json.load(f).get("counters", {}).get("input_no_signal")
    except (OSError, ValueError):
        nosig = None
    name = os.path.basename(os.path.normpath(cdir))
    if counts is None:
        frames = "no frames.csv"
    else:
        nv = total - counts.get("valid", 0)
        frames = (f"{nv} of {total} frames.csv records not valid ("
                  + ", ".join(f"{k} {counts.get(k, 0)}" for k in ("no-signal", "wrong-format", "missing"))
                  + "".join(f", {k} {v}" for k, v in counts.items() if k not in SIGNAL.values()) + ")")
    line = f"case {name}: input_no_signal counter {'unknown (no summary.json)' if nosig is None else nosig}; {frames}"
    with open(os.path.join(cdir, "input-signal.txt"), "w") as f:
        f.write(line + "\n")
    print(line)
    return 0


def main(argv):
    if len(argv) >= 2 and argv[1] == "check":
        a = dict(zip(argv[2::2], argv[3::2]))
        try:
            return check(int(a["--pid"]), a["--log"], a["--record"], a["--label"])
        except (KeyError, ValueError):
            pass
    elif len(argv) == 3 and argv[1] == "finalise":
        return finalise(argv[2])
    elif len(argv) == 3 and argv[1] == "signals":
        return signals(argv[2])
    print(__doc__.split("\n\n")[1], file=sys.stderr)
    return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv))
