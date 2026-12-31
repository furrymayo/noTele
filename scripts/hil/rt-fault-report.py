#!/usr/bin/env python3
"""scripts/hil/rt-fault-report.py: what one D-075 RT fault-qualification
run (crash-test.sh --only idle --rt rtkit* [--rt-fault ...]
[--ndi-reconnect-at-s ...]) shows. Measurement only: no gate, threshold or
round's verdict reads it.

  rt-fault-report.py <run dir> [--json <out.json>]
  rt-fault-report.py --summary-note <run dir>

The first form reads the run's idle case (<run>/cases/idle) and prints a
short text summary (and writes the JSON with --json):
  - the fault (target, thread, mode, ms) and its trigger time (fault.txt);
  - the `rt: fault: armed` and `rt: fault: ran` lines, every `rt: SIGXCPU`
    line, each with its time after the trigger (journal-rt.json, the
    journal's own CLOCK_MONOTONIC stamp);
  - the target's death and who killed it: the core's from systemd's "Main
    process exited, code=killed, status=9/KILL" in the journal (the
    kernel's RLIMIT_RTTIME hard limit); a render's from any of the
    supervisor's events for its pid (supervisor-events.jsonl, else the same
    lines in journal-rt.json): `hung_kill` / `exit` reason `hung` (the
    supervisor's 250 ms heartbeat watchdog), or a signal 9 it did not send
    (`exit` reason `exited`, or `reaped`, without a `hung_kill`: the
    kernel's hard limit); a render spin over 200 ms matches with either
    killer; the gap from the first SIGXCPU to it;
  - recovery: a render's kill -> respawn (spawn, ready) -> its RT
    `complete` again (`notele-render: rt: state complete`) -> the first
    frame the core used the render's layer on again (frames.csv, graphics
    back), each in ms after the kill; the core's
    kill -> the new core's first heartbeat and first frame (sample.csv),
    labelled T-VCORE (reported, no threshold), never T-CRASH;
  - control's GET /health latency p50/p99/max before the fault, during it
    (the whole duty window for duty) and in the 5 s after it
    (control-latency.csv);
  - the supervisor unit's NRestarts over the window and any watchdog line
    of the journal (supervisor-watchdog.txt, journal-rt.json);
  - channel.rt's transitions with their times (rt-state.jsonl);
  - with a planned NDI reconnect (ndi-reconnect.txt): the receiver's
    eligible threads' tids before and after, the time from the sender's
    restart to a new thread of each name being SCHED_RR (rt-threads.csv)
    and granted (rt-state.jsonl), and any `refused`;
  - each thread's run time, switches and longest run over the window
    (rt-sched.csv);
  - `expected:` from the fault's spec and RLIMIT_RTTIME (soft 100 ms, hard
    200 ms of CPU without a blocking call): spin over 200 ms, SIGXCPU then
    a kill; spin over 100 up to 200 ms, SIGXCPU and no kill; sleep (it
    blocks), and spin or duty bursts of 100 ms or less, neither; no fault,
    neither. `matches: yes` only when what was seen is that and the
    evidence shows the fault happened (armed; and ran, when the process
    should survive it); missing evidence is `matches: no` with the reason,
    never yes. Every case's evidence is read before the verdict (PR #59
    re-review F2): journal-rt.json, the supervisor's events, the idle
    window, control-latency.csv with a /health sample in the window,
    supervisor-watchdog.txt with NRestarts at idle-start and idle-end,
    rt-state.jsonl and rt-threads.csv with a sample in the window, for a
    reconnect the manifest asked for ndi-reconnect.txt with its stop and
    start times, and for an expected kill its recovery (the render's
    respawn, ready, RT complete and graphics back; the new core's samples).
    Any of them missing or holding nothing is `matches: no`, named.
Exit 0 matches yes, 1 matches no, 2 usage, 3 no idle case to read.

`--summary-note` puts the run's RT options (the manifest's rt,
rt_required, rt_fault, ndi_reconnect) into summary.txt just above its last
line (crash-test-report.py's verdict), replacing an earlier note; a
manifest without `rt` (a run before them) is left alone. Exit 0.

Standard library only (and scripts/crash-test-report.py's readers).
"""
import csv
import importlib.util
import json
import os
import re
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
_spec = importlib.util.spec_from_file_location("crash_test_report", os.path.join(HERE, "..", "crash-test-report.py"))
ctr = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(ctr)

SOFT_MS, HARD_MS = 100, 200  # RLIMIT_RTTIME (the contract's constants)
# The supervisor's heartbeat watchdog for the render (SPEC §3.3, HUNG_FRAME_PROCESS_NS).
RENDER_HUNG_MS = 250
NDI_NAMES = ("ndir:video", "ndisrc:src", "ndir:conn")
PROC = {"core": "notele-video", "render": "notele-render"}
RT_CLASSES = ("RR", "FF")
AFTER_NS = 5_000_000_000
NOTE_PREFIXES = ("rt: ", "rt fault (", "planned NDI reconnect (")

RT_LINE = re.compile(r"(notele-video|notele-render): rt: (.*)")
RAN = re.compile(r"fault: ran (\w+) (\d+) ms on (.+?): start_ns (\d+) end_ns (\d+)")
STATE = re.compile(r"state (off|starting|complete|incomplete)\b")
THREAD = re.compile(r"thread (.+?) tid (\d+) (granted|refused|missing|lost|exited|pending|unverified)\b")
# The monitor repeats a persisting incomplete state every 60 s
# (`state incomplete - reminder, for 60 s: ...`): not a transition.
REMINDER = re.compile(r"state \w+ - reminder\b")
SYSTEMD_EXIT = re.compile(r"(notele-video@\d+)\.service: Main process exited, code=(\w+), status=(\d+)(?:/(\w+))?")


def read_kv(path):
    out = {}
    try:
        with open(path) as f:
            for line in f:
                k, sep, v = line.rstrip("\n").partition("=")
                if sep:
                    out[k.strip()] = v.strip()
    except OSError:
        return None
    return out


def to_int(v):
    try:
        return int(v)
    except (TypeError, ValueError):
        return None


def message(e):
    m = e.get("MESSAGE")
    if isinstance(m, list):
        try:
            return bytes(m).decode("utf-8", "replace")
        except (TypeError, ValueError):
            return ""
    return m if isinstance(m, str) else ""


def read_journal(path):
    """[(mono_ns, unit, message)] of `journalctl -o json`, by time; None
    when the file is missing."""
    if not os.path.isfile(path):
        return None
    out = []
    with open(path) as f:
        for line in f:
            try:
                e = json.loads(line)
                t = int(e["__MONOTONIC_TIMESTAMP"]) * 1000
            except (ValueError, KeyError, TypeError):
                continue
            unit = str(e.get("_SYSTEMD_USER_UNIT") or e.get("USER_UNIT") or e.get("UNIT") or "")
            out.append((t, unit, message(e)))
    out.sort(key=lambda x: x[0])
    return out


def read_csv(path):
    if not os.path.isfile(path):
        return None
    with open(path, newline="") as f:
        return list(csv.DictReader(f))


def read_jsonl(path):
    if not os.path.isfile(path):
        return None
    out = []
    with open(path) as f:
        for line in f:
            try:
                out.append(json.loads(line))
            except ValueError:
                continue
    return out


def pct(values, p):
    v = sorted(values)
    if not v:
        return None
    k = max(0, min(len(v) - 1, -(-p * len(v) // 100) - 1))
    return v[k]


def rel_ms(t, ref):
    return None if t is None or ref is None else round((t - ref) / 1e6, 3)


def fmt_ms(v):
    return "-" if v is None else f"{v:.1f}"


def parse_fault(fault, manifest):
    """The fault from fault.txt, else from the manifest's spec (no trigger
    time then); None when the run had none."""
    spec = (fault or {}).get("spec") or ((manifest.get("rt_fault") or {}).get("spec") if manifest else None)
    if not spec:
        return None
    m = re.fullmatch(r"(core):(cap|mix|out):(spin|sleep|duty):(\d+)(?::(\d+))?|(render):(spin|sleep|duty):(\d+)(?::(\d+))?", spec)
    if not m:
        return {"spec": spec, "error": "not a fault spec"}
    if m.group(1):
        target, thread, mode, ms, for_ms = m.group(1), m.group(2), m.group(3), int(m.group(4)), to_int(m.group(5))
    else:
        target, thread, mode, ms, for_ms = m.group(6), "frame", m.group(7), int(m.group(8)), to_int(m.group(9))
    return {"spec": spec, "target": target, "process": PROC[target], "thread": thread, "mode": mode, "ms": ms,
            "for_ms": for_ms, "trigger_ns": to_int((fault or {}).get("trigger_ns")),
            "idle_start_ns": to_int((fault or {}).get("idle_start_ns")),
            "trigger_left_at_end": (fault or {}).get("trigger_left_at_end")}


def expected(f):
    """{sigxcpu, kill, text} from the fault's mode and ms."""
    if f is None:
        return {"sigxcpu": False, "kill": False, "text": "no fault: neither SIGXCPU nor a kill"}
    mode, ms = f["mode"], f["ms"]
    if mode == "sleep":
        return {"sigxcpu": False, "kill": False,
                "text": f"sleep {ms} ms blocks, and RLIMIT_RTTIME counts CPU time without a blocking call: neither SIGXCPU nor a kill"}
    what = "spin" if mode == "spin" else f"duty bursts of {ms} ms (1 ms sleep between)"
    edge = " (at the limit: borderline)" if ms in (SOFT_MS, HARD_MS) else ""
    if ms > HARD_MS and f.get("process") == "notele-render":
        # The render has two watchdogs; whichever comes first kills it.
        return {"sigxcpu": True, "kill": True,
                "text": f"{what} over {HARD_MS} ms: SIGXCPU at the {SOFT_MS} ms soft limit, then a kill by whichever comes first: "
                        f"the supervisor's {RENDER_HUNG_MS} ms heartbeat watchdog or the kernel's {HARD_MS} ms hard limit"}
    if ms > HARD_MS:
        return {"sigxcpu": True, "kill": True, "text": f"{what} over {HARD_MS} ms: SIGXCPU at the {SOFT_MS} ms soft limit, then the kill at the {HARD_MS} ms hard limit"}
    if ms > SOFT_MS:
        return {"sigxcpu": True, "kill": False, "text": f"{what} over {SOFT_MS} ms, at most {HARD_MS} ms: SIGXCPU, no kill{edge}"}
    return {"sigxcpu": False, "kill": False, "text": f"{what} of at most {SOFT_MS} ms: neither SIGXCPU nor a kill{edge}"}


def rt_lines(journal, after=None):
    """The `rt:` lines of the journal: [{t_ns, process, text}]."""
    out = []
    for t, _unit, msg in journal or []:
        m = RT_LINE.search(msg)
        if m and (after is None or t >= after):
            out.append({"t_ns": t, "process": m.group(1), "text": m.group(2)})
    return out


KERNEL_KILL = "kernel RLIMIT_RTTIME hard limit (SIGKILL)"


def events_from_journal(journal):
    """The supervisor's event lines as it also writes them to stderr (its
    unit's journal): [event dict], by time."""
    out = []
    for _t, _unit, msg in journal or []:
        if not msg.startswith("{"):
            continue
        try:
            e = json.loads(msg)
        except ValueError:
            continue
        if isinstance(e, dict) and "event" in e and "t_ns" in e:
            out.append(e)
    out.sort(key=lambda e: e.get("t_ns", 0))
    return out


def signal_of(e):
    m = re.match(r"signal (\d+)", str(e.get("exit", "")))
    return m.group(1) if m else None


def render_deaths(events, after, until, source):
    """One death per render pid from the supervisor's events in
    [after, until]: its `hung_kill` (the supervisor's heartbeat watchdog),
    `grace_kill`, an `exit` with reason `hung` or a signal, or a `reaped`
    with a signal. Who killed it: the watchdog when a hung_kill (or
    grace_kill) came first; else a signal 9 the supervisor did not send is
    the kernel's RLIMIT_RTTIME hard limit (run.rs logs it as an `exit` with
    reason `exited`, exit `signal 9`, reaped by its try_wait; a `reaped`
    signal 9 without a hung_kill is read the same)."""
    by = {}
    for e in events or []:
        if e.get("role") != "render" or not (after <= e.get("t_ns", 0) <= until):
            continue
        if e.get("event") in ("hung_kill", "grace_kill", "exit", "reaped"):
            by.setdefault(e.get("pid"), []).append(e)
    out = []
    for pid, evs in by.items():
        evs.sort(key=lambda e: e.get("t_ns", 0))
        hk = first(evs, lambda e: e["event"] == "hung_kill")
        gk = first(evs, lambda e: e["event"] == "grace_kill")
        sig_e = first(evs, lambda e: e["event"] in ("exit", "reaped") and signal_of(e))
        hung_exit = first(evs, lambda e: e["event"] == "exit" and e.get("reason") in ("hung", "no_first_beat"))
        sig = signal_of(sig_e) if sig_e else None
        if hk or (hung_exit and hung_exit.get("reason") == "hung"):
            at = hk or hung_exit
            age = (hk or {}).get("age_ms")
            if age is None:
                m = re.search(r"heartbeat (\d+) ms", str((hung_exit or {}).get("exit", "")))
                age = float(m.group(1)) if m else None
            killer = f"supervisor hung watchdog (heartbeat {age:.0f} ms)" if age is not None else "supervisor hung watchdog"
            sig = sig or "9"
        elif gk or hung_exit:
            at = gk or hung_exit
            killer = "supervisor start grace (no first heartbeat)"
            sig = sig or "9"
        elif sig:
            at = sig_e
            killer = KERNEL_KILL if sig == "9" else f"signal {sig}"
        else:
            continue
        out.append({"process": "notele-render", "signal": sig, "t_ns": at["t_ns"], "killer": killer,
                    "source": source, "text": json.dumps(at), "pid": pid})
    return out


def deaths(journal, events, after, until=None, events_source="supervisor-events.jsonl"):
    """Every death by a signal of a core (journal) or a render (supervisor
    events) from `after` to `until` (the window's end: the target's stop
    after it kills everything): [{process, signal, t_ns, killer, source,
    text}]."""
    out = []
    until = float("inf") if until is None else until
    for t, _unit, msg in journal or []:
        m = SYSTEMD_EXIT.search(msg)
        if m and after <= t <= until and m.group(2) in ("killed", "dumped"):
            sig = m.group(4) or m.group(3)
            out.append({"process": "notele-video", "signal": sig, "t_ns": t,
                        "killer": KERNEL_KILL if m.group(3) == "9" else f"signal {sig}",
                        "source": "journal (systemd)", "text": msg})
    out += render_deaths(events, after, until, events_source)
    out.sort(key=lambda d: d["t_ns"])
    return out


def first(seq, pred):
    for x in seq:
        if pred(x):
            return x
    return None


def render_recovery(cdir, events, death, journal=None):
    """From the kill: the respawn (supervisor spawn, ready), the render's RT
    complete again (its journal `rt: state complete` after the spawn), and
    the first frame the core used the render's layer again; ms after the
    kill each."""
    t = death["t_ns"]
    ev = events or []
    spawn = first(ev, lambda e: e.get("event") == "spawn" and e.get("role") == "render" and e.get("t_ns", 0) >= t)
    ready = first(ev, lambda e: e.get("event") == "ready" and e.get("role") == "render" and e.get("t_ns", 0) >= (spawn or {}).get("t_ns", t))
    since = (spawn or {}).get("t_ns", t)
    rt_ok = first(rt_lines(journal, since), lambda ln: ln["process"] == "notele-render" and ln["text"].startswith("state complete"))
    frames = ctr.read_frames(os.path.join(cdir, "report", "frames.csv"))
    back = first(frames, lambda r: r["tick_ideal"] > t and r["layer_result"] == ctr.LAYER_USED) if frames else None
    out = {"label": "render restart (the supervisor's, SPEC §3.3)", "exit_ns": t, "killer": death.get("killer"),
           "spawn_ms": rel_ms(spawn["t_ns"], t) if spawn else None,
           "ready_ms": rel_ms(ready["t_ns"], t) if ready else None,
           "rt_complete_ms": rel_ms(rt_ok["t_ns"], t) if rt_ok else None,
           "graphics_back_ms": rel_ms(back["tick_ideal"], t) if back else None, "unavailable": []}
    if not spawn:
        out["unavailable"].append("no render spawn after the kill in the supervisor's events")
    if not ready:
        out["unavailable"].append("no render ready after the spawn in the supervisor's events")
    if not rt_ok:
        out["unavailable"].append("no `notele-render: rt: state complete` after the respawn in journal-rt.json")
    if not frames:
        out["unavailable"].append("no frames.csv: graphics back not measured")
    elif not back:
        out["unavailable"].append("frames.csv has no frame with the render's layer used after the exit")
    return out


def core_recovery(cdir, death, old_pid):
    t = death["t_ns"]
    sample = ctr.read_sample(os.path.join(cdir, "sample.csv"))
    vid = [v for v in sample.get("vid", []) if v["pid"] is not None]
    if old_pid is None:
        before = [v for v in vid if v["mono"] < t]
        old_pid = before[-1]["pid"] if before else None
    new = [v for v in vid if v["mono"] >= t and v["pid"] != old_pid]
    beat = first(new, lambda v: v["at"] is not None)
    frame = first(new, lambda v: v["last_frame"] is not None and v["at"] is not None)
    out = {"label": "T-VCORE (reported, no threshold; never T-CRASH): systemd's Restart=always", "kill_ns": t,
           "old_pid": old_pid, "new_pid": new[0]["pid"] if new else None,
           "first_heartbeat_ms": rel_ms(beat["at"], t) if beat else None,
           "first_frame_ms": rel_ms(frame["at"], t) if frame else None, "unavailable": []}
    if not vid:
        out["unavailable"].append("no sample.csv core rows")
    elif not new:
        out["unavailable"].append("no new core in sample.csv after the kill")
    return out


def latency(rows, t0, t1):
    if rows is None or t0 is None or t1 is None:
        return None
    sel = []
    for r in rows:
        t, ms = to_int(r.get("mono_ns")), r.get("ms")
        if t is None or not (t0 <= t < t1):
            continue
        try:
            sel.append((float(ms), r.get("status")))
        except (TypeError, ValueError):
            continue
    v = [m for m, _ in sel]
    return {"n": len(v), "failed": sum(1 for _, s in sel if s != "200"),
            "p50": pct(v, 50), "p99": pct(v, 99), "max": max(v) if v else None,
            "from_ns": t0, "to_ns": t1}


def fmt_lat(name, s):
    if s is None:
        return f"{name} unavailable"
    if not s["n"]:
        return f"{name} no sample"
    return f"{name} {fmt_ms(s['p50'])}/{fmt_ms(s['p99'])}/{fmt_ms(s['max'])} (n {s['n']}, failed {s['failed']})"


def read_watchdog(path):
    """supervisor-watchdog.txt -> {label: {key: value}}."""
    blocks, cur = {}, None
    try:
        with open(path) as f:
            for line in f:
                k, sep, v = line.strip().partition("=")
                if not sep:
                    continue
                if k == "label":
                    cur = blocks.setdefault(v, {})
                elif cur is not None:
                    cur[k] = v
    except OSError:
        return None
    return blocks


def rt_summary(state):
    """channel.rt's transitions: [{t_ns, state, take_block, core, render,
    http}] where any of them changed, and the refusals seen."""
    trans, refused, prev, xcpu = [], [], None, {"core": 0, "render": 0}
    for s in state or []:
        rt = s.get("rt") if isinstance(s.get("rt"), dict) else None
        key = {"http": s.get("http"), "state": (rt or {}).get("state", "absent"), "take_block": (rt or {}).get("take_block"),
               "core": ((rt or {}).get("core") or {}).get("state"), "render": ((rt or {}).get("render") or {}).get("state")}
        if key != prev:
            trans.append({"t_ns": s.get("mono_ns"), **key})
            prev = key
        for who in ("core", "render"):
            rep = (rt or {}).get(who) or {}
            if isinstance(rep.get("xcpu"), int):
                xcpu[who] = max(xcpu[who], rep["xcpu"])
            for th in rep.get("threads") or []:
                if th.get("outcome") == "refused":
                    refused.append({"t_ns": s.get("mono_ns"), "who": who, "name": th.get("name"), "tid": th.get("tid"),
                                    "detail": th.get("detail")})
    first_refused = {}
    for r in refused:
        first_refused.setdefault((r["who"], r["name"], r["tid"]), r)
    return trans, list(first_refused.values()), xcpu


def thread_samples(rows, process):
    """rt-threads.csv rows of one process -> [(mono, {name: {tid: cls}})]."""
    by = {}
    for r in rows or []:
        if r.get("process") != process:
            continue
        t, tid = to_int(r.get("mono_ns")), to_int(r.get("tid"))
        if t is None or tid is None:
            continue
        by.setdefault(t, {}).setdefault(r.get("comm", ""), {})[tid] = r.get("cls", "")
    return sorted(by.items())


def ndi_reconnect(rc, threads, state, journal):
    stop, start = to_int(rc.get("stop_ns")), to_int(rc.get("start_ns"))
    out = {"at_s": to_int(rc.get("at_s")), "gap_s": to_int(rc.get("gap_s")), "stop_ns": stop, "start_ns": start,
           "sending_ms": rel_ms(to_int(rc.get("sending_ns")), start), "names": {}, "refused": [], "unavailable": []}
    if stop is None or start is None:
        out["unavailable"].append("ndi-reconnect.txt has no stop or start time")
        return out
    samples = thread_samples(threads, "notele-video")
    if threads is None:
        out["unavailable"].append("no rt-threads.csv")
    before = [m for t, m in samples if t < stop]
    before = before[-1] if before else {}
    last = samples[-1][1] if samples else {}
    st_before = [s for s in state or [] if (s.get("mono_ns") or 0) < stop]
    rep0 = ((st_before[-1].get("rt") or {}).get("core") or {}) if st_before and isinstance(st_before[-1].get("rt"), dict) else {}
    for name in NDI_NAMES:
        tb = sorted(before.get(name, {}))
        ta = sorted(last.get(name, {}))
        hit = first(samples, lambda x: x[0] >= start and any(tid not in tb and cls in RT_CLASSES for tid, cls in x[1].get(name, {}).items()))
        old_state = {th.get("tid") for th in rep0.get("threads") or [] if th.get("name") == name}
        g = None
        for s in state or []:
            if (s.get("mono_ns") or 0) < start or not isinstance(s.get("rt"), dict):
                continue
            ths = ((s["rt"].get("core") or {}).get("threads")) or []
            if any(th.get("name") == name and th.get("outcome") == "granted" and th.get("tid") not in old_state | set(tb) for th in ths):
                g = s
                break
        kept = [t for t in tb if t in ta and last.get(name, {}).get(t) in RT_CLASSES]
        out["names"][name] = {"tids_before": tb, "tids_after": ta, "new_tids": [t for t in ta if t not in tb], "kept_rt": kept,
                              "rr_after_restart_ms": rel_ms(hit[0], start) if hit else None,
                              "granted_after_restart_ms": rel_ms(g["mono_ns"], start) if g else None}
    for s in state or []:
        rt = s.get("rt") if isinstance(s.get("rt"), dict) else None
        for th in ((rt or {}).get("core") or {}).get("threads") or []:
            if th.get("outcome") == "refused" and (s.get("mono_ns") or 0) >= stop:
                out["refused"].append({"t_ns": s.get("mono_ns"), "name": th.get("name"), "tid": th.get("tid"), "source": "rt-state.jsonl"})
    for line in rt_lines(journal, stop):
        m = THREAD.search(line["text"])
        if m and m.group(3) == "refused":
            out["refused"].append({"t_ns": line["t_ns"], "name": m.group(1), "tid": int(m.group(2)), "source": "journal"})
    return out


def sched_summary(rows):
    by = {}
    for r in rows or []:
        key = (r.get("process"), r.get("pid"), r.get("tid"))
        by.setdefault(key, {})[r.get("label")] = r
    out = []
    for (proc, pid, tid), lab in by.items():
        a, b = lab.get("start"), lab.get("end")
        r = b or a

        def f(row, k):
            try:
                return float(row[k]) if row and row.get(k) not in (None, "") else None
            except ValueError:
                return None

        def d(k):
            return None if a is None or b is None or f(a, k) is None or f(b, k) is None else round(f(b, k) - f(a, k), 3)

        out.append({"process": proc, "pid": to_int(pid), "tid": to_int(tid), "comm": r.get("comm"),
                    "in": "both" if a and b else ("start only" if a else "end only"),
                    "run_ms": d("sum_exec_ms"), "voluntary": d("nr_voluntary_switches"), "involuntary": d("nr_involuntary_switches"),
                    "exec_max_ms": f(r, "exec_max_ms")})
    out.sort(key=lambda x: -(x["exec_max_ms"] or 0))
    return out


def analyse(run):
    cdir = os.path.join(run, "cases", "idle")
    if not os.path.isdir(cdir):
        return None
    try:
        with open(os.path.join(run, "manifest.json")) as f:
            manifest = json.load(f)
    except (OSError, ValueError):
        manifest = {}
    missing = []
    fault_kv = read_kv(os.path.join(cdir, "fault.txt"))
    f = parse_fault(fault_kv, manifest)
    journal = read_journal(os.path.join(cdir, "journal-rt.json"))
    events = ctr.read_events(os.path.join(cdir, "supervisor-events.jsonl")) if os.path.isfile(os.path.join(cdir, "supervisor-events.jsonl")) else None
    events_source = "supervisor-events.jsonl"
    if events is None and journal is not None:
        # The supervisor writes the same event lines to its stderr.
        jev = events_from_journal(journal)
        if jev:
            events, events_source = jev, "journal-rt.json (the supervisor's events)"
    raw = read_csv(os.path.join(cdir, "rounds-raw.csv")) or []
    idle = first(raw, lambda r: r.get("case") == "idle") or {}
    w0, w1 = to_int(idle.get("t_event_ns")), to_int(idle.get("t_ref_ns"))
    if journal is None:
        missing.append("journal-rt.json")
    if events is None:
        missing.append("supervisor-events.jsonl")
    if w0 is None:
        missing.append("the idle window (rounds-raw.csv)")
    rep = {"run": run, "rt": manifest.get("rt"), "rt_required": manifest.get("rt_required"), "fault": f,
           "window": {"start_ns": w0, "end_ns": w1}, "unavailable": missing}
    trig = f.get("trigger_ns") if f else None
    if f and f.get("error"):
        missing.append(f"fault spec {f['spec']!r}: {f['error']}")
        f = None
        rep["fault"] = {"spec": rep["fault"]["spec"], "error": "not a fault spec"}
    if f and trig is None:
        missing.append("the trigger time (fault.txt)")
    ref = trig if trig is not None else w0
    rep["expected"] = expected(f)
    lines = rt_lines(journal, None)
    after = ref if ref is not None else 0
    fl = []
    for ln in lines:
        if "fault: armed" in ln["text"] or "fault: ran" in ln["text"]:
            m = RAN.search(ln["text"])
            fl.append({"t_ns": ln["t_ns"], "after_trigger_ms": rel_ms(ln["t_ns"], trig), "process": ln["process"],
                       "kind": "ran" if m else "armed", "text": ln["text"],
                       "start_ns": int(m.group(4)) if m else None, "end_ns": int(m.group(5)) if m else None})
    rep["fault_lines"] = fl
    xc = [{"t_ns": ln["t_ns"], "after_trigger_ms": rel_ms(ln["t_ns"], trig), "process": ln["process"], "text": ln["text"]}
          for ln in lines if ln["text"].startswith("SIGXCPU") and after <= ln["t_ns"] <= (w1 if w1 is not None else float("inf"))]
    rep["sigxcpu"] = xc
    ds = deaths(journal, events, after, w1, events_source)
    for d in ds:
        d["after_trigger_ms"] = rel_ms(d["t_ns"], trig)
    rep["deaths"] = ds
    target = f["process"] if f else None
    death = first(ds, lambda d: d["process"] == target) if target else None
    xc_t = [x for x in xc if x["process"] == target] if target else xc
    rep["death"] = death
    rep["warning_to_kill_ms"] = rel_ms(death["t_ns"], xc_t[0]["t_ns"]) if death and xc_t else None
    # Recovery.
    if death and target == "notele-render":
        rep["recovery"] = render_recovery(cdir, events, death, journal)
    elif death and target == "notele-video":
        rep["recovery"] = core_recovery(cdir, death, to_int(idle.get("core_pid_before")))
    else:
        rep["recovery"] = None
    # What was seen; the verdict comes last, once every piece of evidence
    # has been read (PR #59 re-review F2).
    observed = {"sigxcpu": bool(xc_t), "kill": death is not None}
    rep["observed"] = observed
    # Control's responsiveness.
    lat = read_csv(os.path.join(cdir, "control-latency.csv"))
    if lat is None:
        missing.append("control-latency.csv")
    ran_t = first(fl, lambda x: x["kind"] == "ran" and x["process"] == target) if f else None
    if f and trig is not None:
        fs = ran_t["start_ns"] if ran_t else trig
        dur = (f["for_ms"] if f["mode"] == "duty" and f["for_ms"] else f["ms"]) * 1_000_000
        fe = ran_t["end_ns"] if ran_t else (death["t_ns"] if death else fs + dur)
        rep["control_latency"] = {"before": latency(lat, w0, trig), "during": latency(lat, fs, fe + 1),
                                  "after_5s": latency(lat, fe + 1, fe + 1 + AFTER_NS),
                                  "during_source": "the `ran` line's start/end" if ran_t else ("trigger to death" if death else "trigger plus the spec's length")}
    else:
        rep["control_latency"] = {"window": latency(lat, w0, w1)}
    # Supervisor and watchdog.
    wd = read_watchdog(os.path.join(cdir, "supervisor-watchdog.txt"))
    if wd is None:
        missing.append("supervisor-watchdog.txt")
    nr = {k: to_int(v.get("NRestarts")) for k, v in (wd or {}).items()}
    rep["supervisor"] = {
        "nrestarts": nr,
        "nrestarts_delta_window": (nr["idle-end"] - nr["idle-start"]) if nr.get("idle-end") is not None and nr.get("idle-start") is not None else None,
        "watchdog_usec": ((wd or {}).get("idle-start") or {}).get("WatchdogUSec"),
        "watchdog_lines": [{"t_ns": t, "after_trigger_ms": rel_ms(t, trig), "text": m} for t, _u, m in journal or [] if "atchdog" in m],
    }
    # channel.rt.
    state = read_jsonl(os.path.join(cdir, "rt-state.jsonl"))
    if state is None:
        missing.append("rt-state.jsonl")
    trans, refused, xcpu = rt_summary(state)
    for t in trans:
        t["after_trigger_ms"] = rel_ms(t["t_ns"], ref)
    rep["rt_state"] = {"samples": len(state or []), "transitions": trans, "refused": refused, "xcpu_max": xcpu,
                       "log_states": [{"t_ns": ln["t_ns"], "process": ln["process"], "state": STATE.search(ln["text"]).group(1)}
                                      for ln in lines if STATE.search(ln["text"]) and ln["text"].startswith("state")
                                      and not REMINDER.match(ln["text"])]}
    threads = read_csv(os.path.join(cdir, "rt-threads.csv"))
    if threads is None:
        missing.append("rt-threads.csv")
    rc = read_kv(os.path.join(cdir, "ndi-reconnect.txt"))
    rep["ndi_reconnect"] = ndi_reconnect(rc, threads, state, journal) if rc is not None else None
    if rc is None and manifest.get("ndi_reconnect"):
        missing.append("ndi-reconnect.txt (the manifest asked for a reconnect)")
    rep["sched"] = sched_summary(read_csv(os.path.join(cdir, "rt-sched.csv")))
    # Evidence that is there but holds nothing usable is as missing as an
    # absent file: every case needs control's latency, the supervisor's
    # watchdog snapshot, channel.rt and the thread classes over the window,
    # a requested reconnect its record, an expected kill its recovery.
    in_window = lambda t: t is not None and w0 is not None and w1 is not None and w0 <= t <= w1  # noqa: E731
    if lat is not None and w0 is not None and w1 is not None and not (latency(lat, w0, w1) or {}).get("n"):
        missing.append("control-latency.csv has no /health sample in the idle window")
    if wd is not None and rep["supervisor"]["nrestarts_delta_window"] is None:
        missing.append("supervisor-watchdog.txt has no NRestarts at idle-start and idle-end")
    if state is not None and w0 is not None and not any(in_window(to_int(s.get("mono_ns"))) for s in state if isinstance(s, dict)):
        missing.append("rt-state.jsonl has no channel.rt sample in the idle window")
    if threads is not None and w0 is not None and not any(in_window(to_int(r.get("mono_ns"))) for r in threads):
        missing.append("rt-threads.csv has no row in the idle window")
    if rep["ndi_reconnect"]:
        missing.extend(f"ndi-reconnect: {x}" for x in rep["ndi_reconnect"]["unavailable"])
    if rep["expected"]["kill"] and rep["recovery"]:
        missing.extend(f"recovery: {x}" for x in rep["recovery"]["unavailable"])
    # The verdict: what was seen against what was expected, on evidence
    # only, and never with required evidence missing.
    why = list(missing)
    if f:
        mine = [x for x in fl if x["process"] == target]
        armed = [x for x in mine if x["kind"] == "armed"]
        ran = [x for x in mine if x["kind"] == "ran"]
        if fault_kv and fault_kv.get("trigger_left_at_end") == "1":
            why.append("the trigger file was still there at the window's end: the fault was never armed")
        if not armed:
            why.append(f"no `rt: fault: armed` line of {target}")
        if not rep["expected"]["kill"] and not ran:
            why.append(f"no `rt: fault: ran` line of {target}: the fault is not shown to have run")
    for k in ("sigxcpu", "kill"):
        if observed[k] != rep["expected"][k]:
            why.append(f"{k}: expected {'yes' if rep['expected'][k] else 'no'}, seen {'yes' if observed[k] else 'no'}")
    if death and rep["expected"]["kill"]:
        ok = [KERNEL_KILL] + (["supervisor hung watchdog"] if target == "notele-render" else [])
        if not any(death["killer"].startswith(k) for k in ok):
            why.append(f"killed by {death['killer']}, not by " + (
                "the supervisor's hung watchdog or the kernel's hard limit" if target == "notele-render" else "the kernel's hard limit"))
    others = [d for d in ds if d["process"] != target]
    if others:
        why.append("other deaths in the window: " + ", ".join(f"{d['process']} signal {d['signal']}" for d in others))
    rep["matches"] = not why
    rep["why_not"] = why
    return rep


def text(rep):
    f = rep["fault"]
    trig = f.get("trigger_ns") if f else None
    out = [f"rt-fault-report: {rep['run']} (measurement only: no gate or verdict reads it)",
           f"rt: {rep['rt']}{'' if rep['rt_required'] is None else (', required' if rep['rt_required'] else ', not required')}"]
    if f and not f.get("error"):
        w0 = rep["window"]["start_ns"]
        at = f" at +{(trig - w0) / 1e9:.3f} s into the idle window" if trig is not None and w0 is not None else ""
        out.append(f"fault: {f['target']} {f['thread']} {f['mode']} {f['ms']} ms{'' if f['for_ms'] is None else ' for ' + str(f['for_ms']) + ' ms'} "
                   f"({f['spec']}); trigger {'mono ' + str(trig) if trig is not None else 'time unknown'}{at}")
    else:
        out.append("fault: none" + (f" ({f['spec']}: not a fault spec)" if f else ""))
    out.append(f"expected: {rep['expected']['text']}")
    xc, d = rep["sigxcpu"], rep["death"]
    out.append(f"observed: SIGXCPU {len(xc)}" + (f" (first {fmt_ms(xc[0]['after_trigger_ms'])} ms after the trigger, {xc[0]['process']})" if xc else "")
               + (f"; death {d['process']} signal {d['signal']} {fmt_ms(d['after_trigger_ms'])} ms after the trigger, killed by {d['killer']} ({d['source']})" if d else "; no death of the target"))
    out.append("matches: " + ("yes" if rep["matches"] else "no (" + "; ".join(rep["why_not"]) + ")"))
    for x in rep["fault_lines"]:
        out.append(f"  {x['process']} rt: {x['text']} ({fmt_ms(x['after_trigger_ms'])} ms after the trigger)")
    if rep["warning_to_kill_ms"] is not None:
        out.append(f"SIGXCPU to kill: {rep['warning_to_kill_ms']:.1f} ms")
    r = rep["recovery"]
    if r and "spawn_ms" in r:
        out.append(f"recovery, {r['label']}: kill ({r.get('killer')}) -> respawn {fmt_ms(r['spawn_ms'])} ms -> ready {fmt_ms(r['ready_ms'])} ms "
                   f"-> RT complete {fmt_ms(r.get('rt_complete_ms'))} ms -> graphics back {fmt_ms(r['graphics_back_ms'])} ms (all from the kill)")
    elif r:
        out.append(f"recovery, {r['label']}: kill -> first heartbeat {fmt_ms(r['first_heartbeat_ms'])} ms, first frame {fmt_ms(r['first_frame_ms'])} ms (core pid {r['old_pid']} -> {r['new_pid']})")
    if r and r["unavailable"]:
        out.append("  recovery unavailable: " + "; ".join(r["unavailable"]))
    cl = rep["control_latency"]
    out.append("control GET /health ms p50/p99/max: " + ", ".join(fmt_lat(k, v) for k, v in cl.items() if k != "during_source")
               + (f" (during: {cl['during_source']})" if "during_source" in cl else ""))
    s = rep["supervisor"]
    out.append(f"supervisor: NRestarts {s['nrestarts']} (window delta {s['nrestarts_delta_window']}), WatchdogUSec {s['watchdog_usec']}; "
               f"watchdog journal lines: {len(s['watchdog_lines'])}")
    for w in s["watchdog_lines"][:5]:
        out.append(f"  {fmt_ms(w['after_trigger_ms'])} ms: {w['text']}")
    st = rep["rt_state"]
    out.append(f"channel.rt: {st['samples']} samples, {len(st['transitions'])} states, xcpu max core {st['xcpu_max']['core']} render {st['xcpu_max']['render']}, {len(st['refused'])} refused threads")
    for t in st["transitions"][:20]:
        out.append(f"  {fmt_ms(t['after_trigger_ms'])} ms: {t['state']} take_block {t['take_block']} core {t['core']} render {t['render']} (http {t['http']})")
    for t in st["refused"][:10]:
        out.append(f"  refused: {t['who']} {t['name']} tid {t['tid']} {t['detail'] or ''}")
    n = rep["ndi_reconnect"]
    if n:
        out.append(f"ndi reconnect: stopped {n['at_s']} s into the window for {n['gap_s']} s; sending {fmt_ms(n['sending_ms'])} ms after the restart; {len(n['refused'])} refused")
        for name, v in n["names"].items():
            out.append(f"  {name}: tids {v['tids_before']} -> {v['tids_after']} (new {v['new_tids']}, kept RT {v['kept_rt']}); "
                       f"new RT thread {fmt_ms(v['rr_after_restart_ms'])} ms, granted {fmt_ms(v['granted_after_restart_ms'])} ms after the restart")
        for x in n["refused"][:10]:
            out.append(f"  refused: {x['name']} tid {x['tid']} ({x['source']})")
        if n["unavailable"]:
            out.append("  unavailable: " + "; ".join(n["unavailable"]))
    sch = [x for x in rep["sched"] if x["exec_max_ms"] is not None][:8]
    if sch:
        out.append("longest single runs (exec_max ms; run ms over the window): "
                   + ", ".join(f"{x['process']}/{x['comm']} {x['exec_max_ms']:.1f} ({fmt_ms(x['run_ms'])})" for x in sch))
    if rep["unavailable"]:
        out.append("unavailable: " + "; ".join(rep["unavailable"]))
    return "\n".join(out)


def summary_note(run):
    try:
        with open(os.path.join(run, "manifest.json")) as f:
            m = json.load(f)
    except (OSError, ValueError):
        return 0
    if "rt" not in m:
        return 0
    rt = m.get("rt")
    if rt == "none":
        note = ["rt: none (no real-time request, the default)"]
    elif m.get("rt_required"):
        note = [f"rt: {rt}, required (core [rt] require = true, render --rt-require: the first-use shipped settings, D-075)"]
    else:
        note = [f"rt: {rt}, not required (core [rt] require = false, no --rt-require)"]
    fa = m.get("rt_fault")
    if fa:
        note.append(f"rt fault (measurement only, no verdict reads it): {fa.get('spec')} triggered {fa.get('at_s')} s into the idle window; "
                    f"read it with python3 scripts/hil/rt-fault-report.py <run dir>")
    rc = m.get("ndi_reconnect")
    if rc:
        note.append(f"planned NDI reconnect (measurement only): the test sender stopped {rc.get('at_s')} s into the idle window for "
                    f"{rc.get('gap_s')} s (cases/idle/ndi-reconnect.txt); no sender check inside the gap, the checks just before and "
                    "after it are ordinary ones; the idle case's NDI receive evidence includes the gap")
    p = os.path.join(run, "summary.txt")
    try:
        with open(p) as f:
            lines = f.read().split("\n")
    except OSError:
        return 0
    if lines and lines[-1] == "":
        lines.pop()
    lines = [ln for ln in lines if not ln.startswith(NOTE_PREFIXES)]
    k = len(lines) - 1 if lines else 0
    lines[k:k] = note
    with open(p + ".tmp", "w") as f:
        f.write("\n".join(lines) + "\n")
    os.replace(p + ".tmp", p)
    print("\n".join(note))
    return 0


def main(argv):
    if len(argv) == 3 and argv[1] == "--summary-note":
        return summary_note(argv[2])
    if len(argv) in (2, 4) and not argv[1].startswith("--") and (len(argv) == 2 or argv[2] == "--json"):
        rep = analyse(argv[1])
        if rep is None:
            print(f"rt-fault-report: {argv[1]} has no cases/idle", file=sys.stderr)
            return 3
        if len(argv) == 4:
            with open(argv[3], "w") as f:
                json.dump(rep, f, indent=1)
        print(text(rep))
        return 0 if rep["matches"] else 1
    print(__doc__.split("\n\n")[1], file=sys.stderr)
    return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv))
