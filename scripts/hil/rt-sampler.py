#!/usr/bin/env python3
"""scripts/hil/rt-sampler.py: what the live path's real-time scheduling
looks like from outside while crash-test.sh --rt runs its idle window
(D-075 qualification). Measurement only: no round's rule or verdict reads
what it writes. No root.

  rt-sampler.py watch --dir <case dir> --port <n> --token-file <path>
                      [--uid <n>] [--parent <pid>] [--max-s <s>]
  rt-sampler.py sched --out <rt-sched.csv> --label <text> [--uid <n>]

`watch` runs until SIGTERM, its parent is gone or --max-s has passed:
  every 1 s   `ps -L -o tid=,cls=,rtprio=,comm= -p <pid>` of every
              notele-video and notele-render process of the account
              -> <dir>/rt-threads.csv
              (mono_ns,process,pid,tid,comm,cls,rtprio; rtprio "-" when
              the thread is not real-time)
  every 1 s   control's GET /api/v1/state, its channel.rt object
              -> <dir>/rt-state.jsonl
              ({"mono_ns", "http", "rt"}; rt null when there is none)
  every 100 ms  control's GET /health round trip
              -> <dir>/control-latency.csv (mono_ns,ms,status; status 0
              when no answer came within 2 s or the connection failed)
The control token is read from --token-file and sent as a header, never on
a command line. Two threads, so a slow /state never delays the /health
samples.

`sched` appends one row per thread of every notele-video and notele-render
process of the account to the CSV (header when new): mono_ns, label,
process, pid, tid, comm, and from /proc/<pid>/task/<tid>/sched
se.sum_exec_runtime (ms), nr_voluntary_switches, nr_involuntary_switches
and the longest single run, se.statistics.exec_max or exec_max (ms, empty
when the kernel does not keep schedstats).

Every time is CLOCK_MONOTONIC ns, the clock `notele-supervisor clock`
prints. Standard library only.
"""
import csv
import http.client
import json
import os
import signal
import subprocess
import sys
import threading
import time

PROCESSES = ("notele-video", "notele-render")
THREADS_HEAD = ["mono_ns", "process", "pid", "tid", "comm", "cls", "rtprio"]
LATENCY_HEAD = ["mono_ns", "ms", "status"]
SCHED_HEAD = ["mono_ns", "label", "process", "pid", "tid", "comm", "sum_exec_ms",
              "nr_voluntary_switches", "nr_involuntary_switches", "exec_max_ms"]
HEALTH_PERIOD_S = 0.1
SLOW_PERIOD_S = 1.0
TIMEOUT_S = 2.0


def mono_ns():
    return time.clock_gettime_ns(time.CLOCK_MONOTONIC)


def processes(uid=None, proc="/proc"):
    """[(name, pid)] of the account's notele-video and notele-render
    processes, by /proc/<pid>/comm."""
    out = []
    try:
        entries = os.listdir(proc)
    except OSError:
        return out
    for e in entries:
        if not e.isdigit():
            continue
        try:
            with open(os.path.join(proc, e, "comm")) as f:
                name = f.read().strip()
            if name not in PROCESSES:
                continue
            if uid is not None and os.stat(os.path.join(proc, e)).st_uid != uid:
                continue
        except OSError:
            continue
        out.append((name, int(e)))
    return sorted(out)


def parse_ps(text):
    """`ps -L -o tid=,cls=,rtprio=,comm=` lines -> [(tid, comm, cls,
    rtprio)]. comm is last so a name with spaces ("[vkps] Update") stays
    whole."""
    out = []
    for line in text.splitlines():
        parts = line.split(None, 3)
        if len(parts) < 4 or not parts[0].isdigit():
            continue
        out.append((int(parts[0]), parts[3].strip(), parts[1], parts[2]))
    return out


def ps_threads(pid):
    try:
        r = subprocess.run(["ps", "-L", "-o", "tid=,cls=,rtprio=,comm=", "-p", str(pid)],
                           capture_output=True, text=True, timeout=5)
    except (OSError, subprocess.SubprocessError):
        return []
    return parse_ps(r.stdout)


def parse_sched(text):
    """/proc/<pid>/task/<tid>/sched -> {sum_exec_ms, nr_voluntary_switches,
    nr_involuntary_switches, exec_max_ms}; a value the kernel does not show
    is None."""
    vals = {}
    for line in text.splitlines():
        if ":" not in line:
            continue
        k, _, v = line.partition(":")
        vals[k.strip()] = v.strip()

    def num(*keys):
        for k in keys:
            if k in vals:
                try:
                    return float(vals[k])
                except ValueError:
                    return None
        return None

    def whole(k):
        n = num(k)
        return None if n is None else int(n)

    return {
        "sum_exec_ms": num("se.sum_exec_runtime"),
        "nr_voluntary_switches": whole("nr_voluntary_switches"),
        "nr_involuntary_switches": whole("nr_involuntary_switches"),
        "exec_max_ms": num("se.statistics.exec_max", "exec_max", "stats.exec_max"),
    }


def sched_rows(label, uid=None, proc="/proc", now=None):
    now = mono_ns() if now is None else now
    rows = []
    for name, pid in processes(uid, proc):
        task = os.path.join(proc, str(pid), "task")
        try:
            tids = sorted(int(t) for t in os.listdir(task) if t.isdigit())
        except OSError:
            continue
        for tid in tids:
            try:
                with open(os.path.join(task, str(tid), "comm")) as f:
                    comm = f.read().strip()
                with open(os.path.join(task, str(tid), "sched")) as f:
                    s = parse_sched(f.read())
            except OSError:
                continue
            rows.append([now, label, name, pid, tid, comm] + ["" if s[k] is None else s[k] for k in SCHED_HEAD[6:]])
    return rows


def append_csv(path, head, rows):
    new = not os.path.exists(path) or os.path.getsize(path) == 0
    with open(path, "a", newline="") as f:
        w = csv.writer(f)
        if new:
            w.writerow(head)
        w.writerows(rows)


def get(port, path, token, timeout=TIMEOUT_S):
    """(HTTP status, body bytes); (0, b"") when no answer came."""
    c = http.client.HTTPConnection("127.0.0.1", port, timeout=timeout)
    try:
        c.request("GET", path, headers={"Authorization": f"Bearer {token}"})
        r = c.getresponse()
        return r.status, r.read()
    except (OSError, http.client.HTTPException):
        return 0, b""
    finally:
        c.close()


def rt_of_state(body):
    """channel.rt of a GET /state body, or None."""
    try:
        s = json.loads(body)
    except ValueError:
        return None
    ch = s.get("channel") if isinstance(s, dict) else None
    return ch.get("rt") if isinstance(ch, dict) else None


def alive(pid):
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return False
    except PermissionError:
        return True
    return True


def watch(a):
    d, port = a["--dir"], int(a["--port"])
    with open(a["--token-file"]) as f:
        token = f.readline().strip()
    uid = int(a["--uid"]) if "--uid" in a else os.getuid()
    parent = int(a.get("--parent", "0"))
    end = time.monotonic() + float(a.get("--max-s", "3600"))
    stop = threading.Event()
    signal.signal(signal.SIGTERM, lambda *_: stop.set())
    signal.signal(signal.SIGINT, lambda *_: stop.set())

    def running():
        return not stop.is_set() and time.monotonic() < end and (parent == 0 or alive(parent))

    def health():
        lat = open(os.path.join(d, "control-latency.csv"), "a", newline="", buffering=1)
        w = csv.writer(lat)
        if lat.tell() == 0:
            w.writerow(LATENCY_HEAD)
        nxt = time.monotonic()
        while running():
            t0 = mono_ns()
            status, _ = get(port, "/health", token)
            w.writerow([t0, f"{(mono_ns() - t0) / 1e6:.3f}", status])
            nxt += HEALTH_PERIOD_S
            stop.wait(max(0.0, nxt - time.monotonic()))
        lat.close()

    th = threading.Thread(target=health, daemon=True)
    th.start()
    nxt = time.monotonic()
    while running():
        t = mono_ns()
        rows = []
        for name, pid in processes(uid):
            rows += [[t, name, pid, tid, comm, cls, prio] for tid, comm, cls, prio in ps_threads(pid)]
        append_csv(os.path.join(d, "rt-threads.csv"), THREADS_HEAD, rows)
        t = mono_ns()
        status, body = get(port, "/api/v1/state", token)
        with open(os.path.join(d, "rt-state.jsonl"), "a") as f:
            f.write(json.dumps({"mono_ns": t, "http": status, "rt": rt_of_state(body) if status == 200 else None}) + "\n")
        nxt += SLOW_PERIOD_S
        stop.wait(max(0.0, nxt - time.monotonic()))
    stop.set()
    th.join(timeout=TIMEOUT_S + 1)
    return 0


def main(argv):
    if len(argv) >= 2 and argv[1] in ("watch", "sched"):
        a = dict(zip(argv[2::2], argv[3::2]))
        try:
            if argv[1] == "watch" and {"--dir", "--port", "--token-file"} <= a.keys():
                return watch(a)
            if argv[1] == "sched" and {"--out", "--label"} <= a.keys():
                uid = int(a["--uid"]) if "--uid" in a else os.getuid()
                append_csv(a["--out"], SCHED_HEAD, sched_rows(a["--label"], uid))
                return 0
        except (OSError, ValueError) as e:
            print(f"rt-sampler: {e}", file=sys.stderr)
            return 1
    print(__doc__.split("\n\n")[1], file=sys.stderr)
    return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv))
