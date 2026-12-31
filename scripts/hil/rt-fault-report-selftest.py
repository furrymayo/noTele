#!/usr/bin/env python3
"""scripts/hil/rt-fault-report-selftest.py: rt-fault-report.py, rt-sampler.py
and fault-inject-probe.sh on synthetic run directories, a stand-in control
API and stand-in binaries (D-075 qualification). Standard library only; any
host (`python3 scripts/hil/rt-fault-report-selftest.py`).

expected: spin over 200 ms SIGXCPU then a kill; over 100 up to 200 SIGXCPU
only; 100 or less, sleep of any length and duty bursts of 90 ms neither;
borderline values said so; no fault neither.

Runs: a render spin (SIGXCPU, the supervisor's exit signal 9, spawn, ready,
graphics back from frames.csv; SIGXCPU-to-kill gap); a core spin (systemd's
"Main process exited, code=killed, status=9/KILL", T-VCORE first heartbeat
and frame from sample.csv, never T-CRASH); a core sleep (armed and ran, no
SIGXCPU: yes; control latency before and during from the ran line); a sleep
with a SIGXCPU, a sleep without its ran line, a never-armed trigger, a
missing journal, a 150 ms spin that killed, another process dying: each
`matches: no` with the reason; a 150 ms spin with SIGXCPU and ran: yes; a
duty run's latency over its whole window; deaths after the window's end
(the target's stop) not counted; channel.rt transitions, xcpu and refusals;
the supervisor's NRestarts delta and a watchdog line; a planned NDI
reconnect (new tids, RR and granted times, kept threads, refusals from the
state and the journal); rt-sched.csv deltas; the CLI's exit codes and JSON;
--summary-note above the verdict, idempotent, a run before `rt` untouched.

Evidence (PR #59 round-3 re-review F2a/F2b, D-075 (q)): each required source
damaged alone on an intact run (empty, garbled, cut short, lines without
their fields, timestamp-only rt-state/rt-threads, untyped thread classes,
a journal of one unit or not spanning the window, events without the
render's lifecycle, an empty or garbled manifest): `matches: no`, exit 1,
the source named; recorded HTTP failures still observations; the
supervisor's events from a usable journal when their file is missing,
unusable or lacking an event (noted, and a death only the journal holds
counts), both named when neither is usable; an expected core kill without
the new core's heartbeat, its frame, or both, each named, still T-VCORE.
The same damage through rt-fault-qual.sh.

rt-sampler.py: ps lines with spaces in comm, sched files of both kernel
spellings and without schedstats, a stand-in /proc tree, and `watch` against
a stand-in control (the token sent as a header, /health latency rows,
channel.rt per second, a SIGTERM end).

fault-inject-probe.sh: a refusing core or render, a core or render from
before the settings, accepting binaries and a missing one (stand-in
binaries; a stand-in `timeout` where the host has none).

rt-fault-qual.sh against a stand-in crash-test.sh (RT_FAULT_QUAL_CRASH_TEST)
and stand-in `uname`, `pgrep` and binaries: matching cases (exit 0, each
one crash-test.sh with the matrix's arguments, the summary's numbers), a
case that does not match (1), a case NOT RUN for fault-inject stopping the
matrix and binaries refused by the probe before any case (3), a harness
failure (4), crash-test's exit 1 kept apart from the match, a non-empty
--out and an unknown case (2).
"""
import csv
import http.server
import importlib.util
import json
import os
import shutil
import signal
import subprocess
import sys
import tempfile
import threading
import time

HERE = os.path.dirname(os.path.abspath(__file__))
TOOL = os.path.join(HERE, "rt-fault-report.py")
SAMPLER = os.path.join(HERE, "rt-sampler.py")
PROBE = os.path.join(HERE, "fault-inject-probe.sh")
failures = 0


def load(name, path):
    spec = importlib.util.spec_from_file_location(name, path)
    m = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(m)
    return m


R = load("rt_fault_report", TOOL)
S = load("rt_sampler", SAMPLER)


def check(cond, what, detail=""):
    global failures
    if cond:
        print(f"rt-fault-report-selftest: ok: {what}")
    else:
        failures += 1
        print(f"rt-fault-report-selftest: FAIL: {what}" + (f"\n{detail}" if detail else ""))


MS = 1_000_000
W0 = 500_000 * MS             # the idle window's start
TRIG = W0 + 20_000 * MS       # the trigger, 20 s in
W1 = W0 + 60_000 * MS         # the window's end
P = 1001 * 1_000_000_000 // 60000
SAMPLE_HEAD = ["mono_ns", "role", "pid", "run", "state", "count", "last_frame", "at"] + [f"c{k}" for k in range(16)]


# The binaries' own SIGXCPU lines (the handler's fixed text, D-075).
XCPU_CORE = "SIGXCPU: a real-time thread ran 100 ms without blocking (soft RLIMIT_RTTIME); at 200 ms the kernel kills the core"
XCPU_RENDER = "SIGXCPU: a real-time thread ran 100 ms without blocking (soft RLIMIT_RTTIME); at 200 ms the kernel kills the render"


def armed(spec, thread):
    """The monitor's `fault: armed` line, as notele-ipc's rtmon writes it."""
    return f"fault: armed {spec} on {thread} (trigger /run/user/1000/notele-fault removed)"


def jline(t_ns, unit, msg):
    return {"__MONOTONIC_TIMESTAMP": str(t_ns // 1000), "_SYSTEMD_USER_UNIT": unit, "MESSAGE": msg}


def core(t, msg):
    return jline(t, "notele-video@1.service", f"notele-video: rt: {msg}")


def ren(t, msg):
    return jline(t, "notele-supervisor.service", f"notele-render: rt: {msg}")


def frame_events(events):
    """A run's supervisor events with the render's spawn and ready before
    the idle window added when the caller's lack them (a real record always
    has them: the render ran into the window)."""
    events = list(events)
    for what, dt in (("spawn", 10_000), ("ready", 9_000)):
        if not any(e.get("event") == what and e.get("role") == "render" and e["t_ns"] <= W0 for e in events):
            events.append({"t_ns": W0 - dt * MS, "event": what, "role": "render", "channel": 1, "pid": 300})
    return sorted(events, key=lambda e: e["t_ns"])


# journal-rt.json spans the window with entries of both units (a real
# export runs from before the window to after it), no event in them.
JOURNAL_FRAME = [jline(W0 - 30_000 * MS, "notele-video@1.service", "notele-video: selftest journal bracket"),
                 jline(W0 - 30_000 * MS, "notele-supervisor.service", "notele-supervisor: selftest journal bracket"),
                 jline(W1 + 30_000 * MS, "notele-video@1.service", "notele-video: selftest journal bracket"),
                 jline(W1 + 30_000 * MS, "notele-supervisor.service", "notele-supervisor: selftest journal bracket")]


def build(d, fault="core:mix:spin:300", rt="rtkit", journal=(), events=(), frames=None, sample=None, latency=None,
          state=None, threads=None, sched=None, watchdog=None, reconnect=None, trigger_left="0", omit=(), manifest_extra=None):
    """A run directory. Every case's required evidence the caller does not
    give (control-latency.csv, rt-state.jsonl, rt-threads.csv,
    supervisor-watchdog.txt) is written valid and uneventful, unless its
    name is in `omit` (F2: a report never matches without it). The
    journal gets its bracketing entries and the events the render's
    lifecycle before the window (round-3 re-review F2a: the report checks
    for them), unless "frame" is in `omit`."""
    if "frame" not in omit:
        journal = sorted(list(journal) + JOURNAL_FRAME, key=lambda e: int(e["__MONOTONIC_TIMESTAMP"]))
        events = frame_events(events)
    if latency is None and "latency" not in omit:
        latency = latency_rows()
    if state is None and "state" not in omit:
        state = [rt_state(W0 + k * 1000 * MS) for k in range(60)]
    if threads is None and "threads" not in omit:
        threads = [r for k in range(60) for r in ([W0 + k * 1000 * MS, "notele-video", 100, 100, "notele-video", "RR", 20],
                                                   [W0 + k * 1000 * MS, "notele-render", 300, 300, "notele-render", "RR", 9])]
    if watchdog is None and "watchdog" not in omit:
        watchdog = "label=idle-start\nNRestarts=0\nWatchdogUSec=3s\n\nlabel=idle-end\nNRestarts=0\nWatchdogUSec=3s\n"
    cdir = os.path.join(d, "cases", "idle")
    os.makedirs(os.path.join(cdir, "report"), exist_ok=True)
    m = {"cases": ["idle"], "rounds": 1, "rt": rt, "rt_required": rt == "rtkit",
         "rt_fault": {"spec": fault, "target": fault.split(":")[0], "at_s": 20} if fault else None,
         "ndi_reconnect": {"at_s": 20, "gap_s": 5} if reconnect else None}
    m.update(manifest_extra or {})
    with open(os.path.join(d, "manifest.json"), "w") as f:
        json.dump(m, f)
    with open(os.path.join(d, "summary.txt"), "w") as f:
        f.write("T-CRASH\nidle  1  0\n\nPASS: all 1 rounds\n")
    with open(os.path.join(cdir, "rounds-raw.csv"), "w") as f:
        f.write("case,round,t_event_ns,t_ref_ns,target_pid,render_pid,control_pid,core_pid_before,core_nrestarts_before,core_pid_after,core_nrestarts_after,recovered,attempt,note\n")
        f.write(f"idle,1,{W0},{W1},,300,400,100,0,200,1,1,x,\n")
    if fault and "fault.txt" not in omit:
        tgt = fault.split(":")
        with open(os.path.join(cdir, "fault.txt"), "w") as f:
            f.write(f"target={tgt[0]}\nspec={fault}\nat_s=20\nidle_start_ns={W0}\ntrigger_ns={TRIG}\ntrigger_left_at_end={trigger_left}\n")
    if "journal" not in omit:
        with open(os.path.join(cdir, "journal-rt.json"), "w") as f:
            for e in journal:
                f.write(json.dumps(e) + "\n")
    if "events" not in omit:
        with open(os.path.join(cdir, "supervisor-events.jsonl"), "w") as f:
            for e in events:
                f.write(json.dumps(e) + "\n")
    if frames is not None:
        with open(os.path.join(cdir, "report", "frames.csv"), "w") as f:
            f.write("frame,tick,captured_at,layer_deadline,layer_result,mix_start,mix_end,tick_ideal,tick_actual,present_end,flags,signal\n")
            for k, (t, lr) in enumerate(frames):
                f.write(f"{k},{k + 4},0,0,{lr},0,0,{t},{t},{t},0,0\n")
    if sample is not None:
        with open(os.path.join(cdir, "sample.csv"), "w", newline="") as f:
            w = csv.writer(f)
            w.writerow(SAMPLE_HEAD)
            for row in sample:
                w.writerow(row)
    if latency is not None:
        with open(os.path.join(cdir, "control-latency.csv"), "w", newline="") as f:
            w = csv.writer(f)
            w.writerow(["mono_ns", "ms", "status"])
            w.writerows(latency)
    if state is not None:
        with open(os.path.join(cdir, "rt-state.jsonl"), "w") as f:
            for s in state:
                f.write(json.dumps(s) + "\n")
    if threads is not None:
        with open(os.path.join(cdir, "rt-threads.csv"), "w", newline="") as f:
            w = csv.writer(f)
            w.writerow(["mono_ns", "process", "pid", "tid", "comm", "cls", "rtprio"])
            w.writerows(threads)
    if sched is not None:
        with open(os.path.join(cdir, "rt-sched.csv"), "w", newline="") as f:
            w = csv.writer(f)
            w.writerow(S.SCHED_HEAD)
            w.writerows(sched)
    if watchdog is not None:
        with open(os.path.join(cdir, "supervisor-watchdog.txt"), "w") as f:
            f.write(watchdog)
    if reconnect is not None:
        with open(os.path.join(cdir, "ndi-reconnect.txt"), "w") as f:
            f.write("".join(f"{k}={v}\n" for k, v in reconnect.items()))
    return d


def run(*args):
    p = subprocess.run([sys.executable, TOOL, *args], capture_output=True, text=True)
    return p.returncode, p.stdout + p.stderr


def latency_rows(slow=None):
    """/health every 100 ms over the window, 2 ms each, `slow` = {(t0, t1): ms}."""
    rows = []
    for k in range(600):
        t = W0 + k * 100 * MS
        ms = 2.0
        for (a, b), v in (slow or {}).items():
            if a <= t < b:
                ms = v
        rows.append([t, f"{ms:.3f}", 200 if ms < 2000 else 0])
    return rows


def rt_state(t, state="complete", take_block=None, core_threads=(), xcpu=0):
    return {"mono_ns": t, "http": 200, "rt": {"state": state, "required": True, "take_block": take_block,
                                              "core": {"policy": "rtkit", "required": True, "state": state, "threads": list(core_threads),
                                                       "xcpu": xcpu, "transitions": 1},
                                              "render": {"policy": "rtkit", "required": True, "state": "complete", "threads": [],
                                                         "xcpu": 0, "transitions": 1}}}


def test_expected():
    E = R.expected
    f = lambda mode, ms, for_ms=None: {"mode": mode, "ms": ms, "for_ms": for_ms}  # noqa: E731
    cases = [
        (f("spin", 300), True, True, ""), (f("spin", 201), True, True, ""), (f("spin", 200), True, False, "borderline"),
        (f("spin", 150), True, False, ""), (f("spin", 100), False, False, "borderline"), (f("spin", 50), False, False, ""),
        (f("sleep", 500), False, False, "blocks"), (f("sleep", 150), False, False, "blocks"),
        (f("duty", 90, 30000), False, False, "duty bursts"), (f("duty", 250, 5000), True, True, "duty bursts"),
    ]
    for spec, x, k, word in cases:
        e = E(spec)
        check(e["sigxcpu"] == x and e["kill"] == k and word in e["text"],
              f"expected {spec['mode']} {spec['ms']}: sigxcpu {x}, kill {k} ({e['text']})")
    e = E(None)
    check(not e["sigxcpu"] and not e["kill"] and "no fault" in e["text"], "expected with no fault: neither")
    pf = R.parse_fault({"spec": "render:duty:90:30000", "trigger_ns": "5"}, {})
    check(pf["target"] == "render" and pf["thread"] == "frame" and pf["for_ms"] == 30000 and pf["trigger_ns"] == 5, f"parse_fault render duty ({pf})")
    pf = R.parse_fault(None, {"rt_fault": {"spec": "core:out:spin:300"}})
    check(pf["thread"] == "out" and pf["trigger_ns"] is None, "parse_fault from the manifest alone: no trigger time")
    check(R.parse_fault(None, {})is None and R.parse_fault({"spec": "core:x:spin:1"}, {}).get("error"), "parse_fault: none, and a bad spec")


def render_spin(d, **kw):
    journal = [ren(TRIG + 5 * MS, armed("spin:300", "notele-render")), ren(TRIG + 105 * MS, XCPU_RENDER),
               ren(TRIG + 1000 * MS, "state complete - policy rtkit, required; 3 granted"),
               jline(W1 + 2000 * MS, "notele-video@1.service", "notele-video@1.service: Main process exited, code=killed, status=15/TERM")]
    events = [{"t_ns": W0 - 10_000 * MS, "event": "spawn", "role": "render", "pid": 300},
              {"t_ns": TRIG + 205 * MS, "event": "exit", "role": "render", "pid": 300, "reason": "exited", "exit": "signal 9"},
              {"t_ns": TRIG + 215 * MS, "event": "spawn", "role": "render", "pid": 301},
              {"t_ns": TRIG + 900 * MS, "event": "ready", "role": "render", "pid": 301},
              {"t_ns": W1 + 1000 * MS, "event": "exit", "role": "render", "pid": 301, "exit": "signal 15"}]
    frames = []
    t = TRIG - 1000 * MS
    while t < TRIG + 3000 * MS:
        frames.append((t, 0 if t < TRIG + 205 * MS or t >= TRIG + 1500 * MS else 2))
        t += P
    return build(d, fault="render:spin:300", journal=kw.pop("journal", journal), events=events, frames=frames,
                 latency=latency_rows({(TRIG, TRIG + 300 * MS): 40.0}),
                 watchdog="label=idle-start\nmono_ns=1\nNRestarts=0\nWatchdogUSec=3s\nWatchdogTimestampMonotonic=5\n\n"
                          "label=idle-end\nmono_ns=2\nNRestarts=0\nWatchdogUSec=3s\n", **kw)


def render_spin_hung(d, events_in_journal=False, **kw):
    """The box's render spin (review round 3): SIGXCPU 110 ms after armed,
    then the supervisor's hung watchdog kills the render first (heartbeat
    253 ms old: hung_kill, exit reason hung, reaped signal 9), it is
    respawned, its RT is complete again 240 ms after the kill."""
    kill = TRIG + 253 * MS
    events = [{"t_ns": W0 - 10_000 * MS, "event": "spawn", "role": "render", "channel": 1, "pid": 300},
              {"t_ns": kill, "event": "hung_kill", "role": "render", "channel": 1, "pid": 300, "age_ms": 253.0},
              {"t_ns": kill, "event": "exit", "role": "render", "channel": 1, "pid": 300, "reason": "hung",
               "exit": "heartbeat 253 ms old", "run_ms": 30000.0, "next_start_ms": 0.0},
              {"t_ns": kill + 1 * MS, "event": "reaped", "role": "render", "channel": 1, "pid": 300, "exit": "signal 9"},
              {"t_ns": kill + 10 * MS, "event": "spawn", "role": "render", "channel": 1, "pid": 301},
              {"t_ns": kill + 160 * MS, "event": "ready", "role": "render", "channel": 1, "pid": 301, "start_ms": 150.0},
              {"t_ns": W1 + 1000 * MS, "event": "exit", "role": "render", "pid": 301, "reason": "exited", "exit": "signal 15"}]
    journal = [ren(TRIG + 3 * MS, armed("spin:300", "notele-render")), ren(TRIG + 113 * MS, XCPU_RENDER),
               ren(kill + 240 * MS, "state complete - policy rtkit, required; 3 granted")]
    if events_in_journal:
        journal += [jline(e["t_ns"], "notele-supervisor.service", json.dumps(e)) for e in frame_events(events)]
        events = ()
    frames = []
    t = TRIG - 1000 * MS
    while t < TRIG + 3000 * MS:
        frames.append((t, 0 if t < kill or t >= kill + 900 * MS else 2))
        t += P
    return build(d, fault="render:spin:300", journal=journal, events=events, frames=frames,
                 latency=latency_rows({(TRIG, kill): 4.0}), **kw)


def test_render_killers(d):
    # The supervisor's hung watchdog first (the box, review round 3).
    p = render_spin_hung(os.path.join(d, "render-hung"))
    rc, out = run(p, "--json", os.path.join(d, "rh.json"))
    rep = json.load(open(os.path.join(d, "rh.json")))
    check(rc == 0 and rep["matches"], f"render spin, hung watchdog first: matches yes (rc {rc})", out)
    dth = rep["death"] or {}
    check(dth.get("process") == "notele-render" and dth.get("killer") == "supervisor hung watchdog (heartbeat 253 ms)"
          and dth.get("t_ns") == TRIG + 253 * MS and dth.get("signal") == "9",
          f"render spin: killed by the supervisor's hung watchdog at the hung_kill, signal 9 reaped ({dth})")
    r = rep["recovery"] or {}
    check(r.get("spawn_ms") == 10.0 and r.get("ready_ms") == 160.0 and r.get("rt_complete_ms") == 240.0
          and r.get("graphics_back_ms") is not None and 900 <= r["graphics_back_ms"] <= 920,
          f"render spin: kill -> respawn 10, ready 160, RT complete 240, graphics back about 900 ms ({r})")
    check("killed by supervisor hung watchdog (heartbeat 253 ms)" in out and "RT complete 240.0 ms" in out,
          "render spin: the text names the killer and the RT step", out)
    check(len(rep["deaths"]) == 1, "render spin: one death for the pid's hung_kill, exit and reaped")
    # The same with the supervisor's events only in the journal.
    p = render_spin_hung(os.path.join(d, "render-hung-journal"), events_in_journal=True, omit=("events",))
    rc, out = run(p, "--json", os.path.join(d, "rhj.json"))
    rep = json.load(open(os.path.join(d, "rhj.json")))
    check(rep["matches"] and (rep["death"] or {}).get("killer", "").startswith("supervisor hung watchdog")
          and (rep["recovery"] or {}).get("rt_complete_ms") == 240.0,
          f"render spin: the supervisor's events read from journal-rt.json when the events file is missing ({rep['death']})", out)
    # The kernel's hard limit first: the supervisor reaps a signal 9 it did
    # not send (an exit, or a reaped line), with no hung_kill before it.
    for shape in ("exit", "reaped"):
        kill = TRIG + 205 * MS
        ev = [{"t_ns": W0 - 10_000 * MS, "event": "spawn", "role": "render", "pid": 300},
              ({"t_ns": kill, "event": "exit", "role": "render", "pid": 300, "reason": "exited", "exit": "signal 9"} if shape == "exit"
               else {"t_ns": kill, "event": "reaped", "role": "render", "pid": 300, "exit": "signal 9"}),
              {"t_ns": kill + 10 * MS, "event": "spawn", "role": "render", "pid": 301},
              {"t_ns": kill + 300 * MS, "event": "ready", "role": "render", "pid": 301}]
        jr = [ren(TRIG + 5 * MS, armed("spin:300", "notele-render")), ren(TRIG + 105 * MS, XCPU_RENDER),
              ren(kill + 400 * MS, "state complete - policy rtkit, required; 3 granted")]
        fr = [(TRIG - 1000 * MS + k * P, 0 if TRIG - 1000 * MS + k * P < kill or TRIG - 1000 * MS + k * P >= kill + 900 * MS else 2)
              for k in range(240)]
        p = build(os.path.join(d, f"render-kernel-{shape}"), fault="render:spin:300", journal=jr, events=ev, frames=fr)
        rc, out = run(p, "--json", os.path.join(d, f"rk{shape}.json"))
        rep = json.load(open(os.path.join(d, f"rk{shape}.json")))
        check(rep["matches"] and (rep["death"] or {}).get("killer") == "kernel RLIMIT_RTTIME hard limit (SIGKILL)"
              and (rep["recovery"] or {}).get("rt_complete_ms") == 400.0,
              f"render spin, kernel hard limit first ({shape}): matches, killer named, RT complete 400 ms ({rep['death']})", out)
    # A render killed by something else (a TERM) is not what a spin expects.
    ev = [{"t_ns": TRIG + 205 * MS, "event": "exit", "role": "render", "pid": 300, "reason": "exited", "exit": "signal 15"}]
    p = build(os.path.join(d, "render-term"), fault="render:spin:300",
              journal=[ren(TRIG + 5 * MS, armed("spin:300", "notele-render")), ren(TRIG + 105 * MS, XCPU_RENDER)], events=ev)
    rc, out = run(p, "--json", os.path.join(d, "rterm.json"))
    rep = json.load(open(os.path.join(d, "rterm.json")))
    check(not rep["matches"] and any("signal 15" in w for w in rep["why_not"]),
          f"render spin killed by a TERM: matches no, said so ({rep['why_not']})")


def core_spin(d, at=True, last_frame=True, **kw):
    """Core spin 300 (as in test_runs): systemd's kill at +205 ms, a new
    core (pid 200) from +400 ms; `at`/`last_frame` False blank that field
    on every new-core row (round-3 re-review F2b)."""
    vid = []
    for k in range(40):
        t = TRIG - 1000 * MS + k * 100 * MS
        if t < TRIG + 205 * MS:
            vid.append([t, "vid", 100, 7, 1, k, 1000 + k, t - MS] + [0] * 16)
        elif t >= TRIG + 400 * MS:
            lf = "" if t < TRIG + 600 * MS or not last_frame else 5
            vid.append([t, "vid", 200, 8, 1, k, lf, t - MS if at else ""] + [0] * 16)
    journal = [core(TRIG + 3 * MS, armed("spin:300", "notele-mix")), core(TRIG + 104 * MS, XCPU_CORE),
               jline(TRIG + 205 * MS, "notele-video@1.service", "notele-video@1.service: Main process exited, code=killed, status=9/KILL"),
               jline(TRIG + 206 * MS, "notele-video@1.service", "notele-video@1.service: Failed with result 'signal'.")]
    return build(d, journal=journal, sample=vid, **kw)


def sleep_run(d, **kw):
    """Core sleep 500 with every piece of evidence (the F2 positive control)."""
    j = [core(TRIG + 5 * MS, armed("sleep:500", "notele-mix")),
         core(TRIG + 520 * MS, f"fault: ran sleep 500 ms on notele-mix: start_ns {TRIG + 10 * MS} end_ns {TRIG + 510 * MS}")]
    return build(d, fault="core:mix:sleep:500", journal=j, **kw)


def rewrite(path, fn):
    """Replace a file's text by fn(text)."""
    with open(path, newline="") as f:
        text = f.read()
    with open(path, "w", newline="") as f:
        f.write(fn(text))


def cut_last(text):
    """The text with its last line cut in half (a writer stopped mid-line)."""
    body = text.rstrip("\n")
    last = body.rsplit("\n", 1)[-1]
    return body[:len(body) - len(last) // 2]


def keep_lines(pred):
    return lambda text: "".join(ln + "\n" for ln in text.split("\n") if ln and pred(ln))


def sup_event_line(ln):
    """A journal-rt.json line that carries one of the supervisor's events."""
    try:
        return R.is_event(json.loads(json.loads(ln).get("MESSAGE", "")))
    except (ValueError, AttributeError):
        return False


# Damage to one required source of an intact run (round-3 re-review F2a):
# tag -> (its file, relative to cases/idle; its rewrite; the reason the
# report must name).
F2A = {
    "journal-empty": ("journal-rt.json", lambda t: "", "journal-rt.json: empty"),
    "journal-garbled": ("journal-rt.json", lambda t: "not-json\n", "journal-rt.json: 1 of 1 lines unusable (line 1 is not JSON)"),
    "journal-truncated": ("journal-rt.json", cut_last, "journal-rt.json: truncated"),
    "journal-no-timestamp": ("journal-rt.json", lambda t: t + json.dumps({"MESSAGE": "x"}) + "\n",
                             "is not a journal entry with its __MONOTONIC_TIMESTAMP"),
    "journal-one-unit": ("journal-rt.json", keep_lines(lambda ln: "notele-supervisor.service" not in ln),
                         "journal-rt.json: no entry of notele-supervisor.service"),
    "journal-short": ("journal-rt.json", keep_lines(lambda ln: "bracket" not in ln),
                      "its first entry is after the idle window's start"),
    "events-empty": ("supervisor-events.jsonl", lambda t: "", "supervisor-events.jsonl: empty"),
    "events-garbled": ("supervisor-events.jsonl", lambda t: "not-json\n", "supervisor-events.jsonl: 1 of 1 lines unusable"),
    "events-truncated": ("supervisor-events.jsonl", cut_last, "supervisor-events.jsonl: truncated"),
    "events-no-t_ns": ("supervisor-events.jsonl", lambda t: t + json.dumps({"event": "spawn", "role": "render"}) + "\n",
                       "is not a supervisor event (event, t_ns)"),
    "events-no-render-ready": ("supervisor-events.jsonl", keep_lines(lambda ln: '"ready"' not in ln),
                               "no render ready before the idle window"),
    "state-timestamp-only": ("rt-state.jsonl", lambda t: "".join(json.dumps({"mono_ns": json.loads(ln)["mono_ns"]}) + "\n"
                                                                   for ln in t.split("\n") if ln),
                             "rt-state.jsonl: 60 of 60 lines unusable (line 1 has no http status or rt"),
    "state-no-observation": ("rt-state.jsonl", lambda t: "".join(json.dumps({"mono_ns": json.loads(ln)["mono_ns"], "http": 0, "rt": None}) + "\n"
                                                                   for ln in t.split("\n") if ln),
                             "rt-state.jsonl: no channel.rt observation (http 200 with channel.rt) in the idle window"),
    "state-bad-rt": ("rt-state.jsonl", lambda t: t + json.dumps({"mono_ns": W0, "http": 200, "rt": {"state": "fine"}}) + "\n",
                     "rt is not a channel.rt with a known state"),
    "state-garbled": ("rt-state.jsonl", lambda t: "not-json\n", "rt-state.jsonl: 1 of 1 lines unusable (line 1 is not JSON)"),
    "threads-timestamp-only": ("rt-threads.csv", lambda t: f"mono_ns\n{W0 + 1000 * MS}\n", "rt-threads.csv: its header is not rt-sampler.py's"),
    "threads-untyped": ("rt-threads.csv", lambda t: t.replace(",RR,", ",-,"),
                        "rt-threads.csv: no typed thread class sample of notele-video in the idle window"),
    "threads-no-render": ("rt-threads.csv", keep_lines(lambda ln: "notele-render" not in ln),
                          "rt-threads.csv: no typed thread class sample of notele-render in the idle window"),
    "threads-truncated": ("rt-threads.csv", cut_last, "rt-threads.csv: truncated"),
    "latency-truncated": ("control-latency.csv", cut_last, "control-latency.csv: truncated"),
    "manifest-empty": ("../../manifest.json", lambda t: "", "manifest.json: empty"),
    "manifest-garbled": ("../../manifest.json", lambda t: "{", "manifest.json: not JSON"),
}


def damage(run, tag):
    name, fn, _reason = F2A[tag]
    p = os.path.normpath(os.path.join(run, "cases", "idle", name))
    rewrite(p, fn)


def test_evidence(d):
    """Round-3 re-review F2a/F2b through the real CLI: each required source
    damaged alone on an intact run, never `matches: yes`, its reason named;
    the intact run and the legitimate shapes (a journal fallback, recorded
    request failures) still match."""
    ok = sleep_run(os.path.join(d, "ok"))
    rc, out = run(ok, "--json", os.path.join(d, "ok.json"))
    rep = json.load(open(os.path.join(d, "ok.json")))
    check(rc == 0 and rep["matches"] and rep["unavailable"] == [] and "evidence_notes" not in rep,
          f"F2a positive control: intact evidence matches, nothing unavailable ({rep['why_not']})", out)
    for tag, (_n, _f, reason) in F2A.items():
        p = sleep_run(os.path.join(d, tag))
        damage(p, tag)
        rc, out = run(p, "--json", os.path.join(d, f"{tag}.json"))
        rep = json.load(open(os.path.join(d, f"{tag}.json")))
        check(rc == 1 and not rep["matches"] and any(reason in w for w in rep["why_not"]) and "matches: no" in out,
              f"F2a: {tag}: matches no, exit 1, `{reason}` named ({rc}, {rep['why_not']})", out)
    # Recorded request failures are observations: a run whose sampler saw
    # failed requests among good ones still matches.
    p = sleep_run(os.path.join(d, "state-failures"))
    rewrite(os.path.join(p, "cases", "idle", "rt-state.jsonl"),
            lambda t: t + "".join(json.dumps({"mono_ns": W0 + k * 1500 * MS, "http": 0, "rt": None}) + "\n" for k in range(5))
            + json.dumps({"mono_ns": W0 + 7 * MS, "http": 503, "rt": None}) + "\n")
    rewrite(os.path.join(p, "cases", "idle", "control-latency.csv"),
            lambda t: t + f"{W0 + 3 * MS},2000.000,0\n")
    rc, out = run(p, "--json", os.path.join(d, "sf.json"))
    rep = json.load(open(os.path.join(d, "sf.json")))
    check(rc == 0 and rep["matches"] and rep["unavailable"] == [],
          f"F2a: recorded HTTP failures in rt-state.jsonl and control-latency.csv stay observations, matches yes ({rep['why_not']})", out)
    # The journal fallback, done and said: the events file missing or
    # unusable, the same events from a usable journal.
    def in_journal(dd, events_file):
        p = sleep_run(dd)
        cdir = os.path.join(p, "cases", "idle")
        ev = [ln for ln in open(os.path.join(cdir, "supervisor-events.jsonl")).read().split("\n") if ln]
        rewrite(os.path.join(cdir, "journal-rt.json"),
                lambda t: t + "".join(json.dumps(jline(json.loads(e)["t_ns"], "notele-supervisor.service", e)) + "\n" for e in ev))
        if events_file is None:
            os.remove(os.path.join(cdir, "supervisor-events.jsonl"))
        else:
            rewrite(os.path.join(cdir, "supervisor-events.jsonl"), lambda t: events_file)
        return p
    for tag, body in (("missing", None), ("empty", ""), ("garbled", "not-json\n")):
        p = in_journal(os.path.join(d, f"fallback-{tag}"), body)
        rc, out = run(p, "--json", os.path.join(d, f"fb-{tag}.json"))
        rep = json.load(open(os.path.join(d, f"fb-{tag}.json")))
        notes = rep.get("evidence_notes") or []
        check(rc == 0 and rep["matches"] and len(notes) == 1 and "read from journal-rt.json" in notes[0]
              and "evidence note: supervisor-events.jsonl" in out,
              f"F2a: events file {tag}, the journal's events usable: the fallback done and noted, matches ({rep['why_not']}, {notes})", out)
    p = in_journal(os.path.join(d, "fallback-bad-journal"), "not-json\n")
    rewrite(os.path.join(p, "cases", "idle", "journal-rt.json"), cut_last)
    rc, out = run(p, "--json", os.path.join(d, "fb-bad.json"))
    rep = json.load(open(os.path.join(d, "fb-bad.json")))
    check(rc == 1 and any("journal-rt.json: truncated" in w for w in rep["why_not"])
          and any(w.startswith("the supervisor's events: supervisor-events.jsonl: 1 of 1") and "journal-rt.json is unusable too" in w
                  for w in rep["why_not"]),
          f"F2a: events garbled and the journal cut short: both named, matches no ({rep['why_not']})", out)
    p = sleep_run(os.path.join(d, "fallback-no-events"))
    cdir = os.path.join(p, "cases", "idle")
    os.remove(os.path.join(cdir, "supervisor-events.jsonl"))
    rc, out = run(p, "--json", os.path.join(d, "fb-none.json"))
    rep = json.load(open(os.path.join(d, "fb-none.json")))
    check(rc == 1 and any("supervisor-events.jsonl: missing" in w and "journal-rt.json's copy: no supervisor event" in w for w in rep["why_not"]),
          f"F2a: no events file, the journal without the supervisor's events: matches no, named ({rep['why_not']})", out)
    # The events file lacking an event the journal has for the window: the
    # journal's complete record is used, said so, and what the file missed
    # counts (here a render death: not a match).
    for tag, extra, ok_want in (("alarm", {"event": "alarm", "role": "render", "pid": 300}, True),
                                ("death", {"event": "exit", "role": "render", "pid": 300, "reason": "exited", "exit": "signal 9"}, False)):
        p = in_journal(os.path.join(d, f"events-lacking-{tag}"), None)
        cdir = os.path.join(p, "cases", "idle")
        ev = [ln for ln in open(os.path.join(cdir, "journal-rt.json")).read().split("\n") if ln and sup_event_line(ln)]
        with open(os.path.join(cdir, "supervisor-events.jsonl"), "w") as f:
            for ln in ev:
                f.write(json.loads(ln)["MESSAGE"] + "\n")
        e = dict(extra, t_ns=TRIG + 50 * MS)
        rewrite(os.path.join(cdir, "journal-rt.json"),
                lambda t, e=e: t + json.dumps(jline(e["t_ns"], "notele-supervisor.service", json.dumps(e))) + "\n")
        rc, out = run(p, "--json", os.path.join(d, f"ev-lack-{tag}.json"))
        rep = json.load(open(os.path.join(d, f"ev-lack-{tag}.json")))
        notes = rep.get("evidence_notes") or []
        noted = len(notes) == 1 and f"lacks 1 of the journal's supervisor events in the idle window (the first: {e['event']}" in notes[0]
        if ok_want:
            check(rc == 0 and rep["matches"] and noted,
                  f"F2a: supervisor-events.jsonl lacking a journal event: the journal's record used and noted, matches ({notes})", out)
        else:
            check(rc == 1 and noted and any("other deaths in the window: notele-render signal 9" in w for w in rep["why_not"]),
                  f"F2a: a render death only the journal holds: the journal's record used, the death counts, matches no ({rep['why_not']})", out)

    # F2b: an expected core kill, the new core's heartbeat and frame.
    p = core_spin(os.path.join(d, "cs-ok"))
    rc, out = run(p, "--json", os.path.join(d, "cs-ok.json"))
    rep = json.load(open(os.path.join(d, "cs-ok.json")))
    check(rc == 0 and rep["matches"] and rep["recovery"]["unavailable"] == [] and rep["recovery"]["first_heartbeat_ms"] == 194.0,
          f"F2b positive control: core kill with the new core's heartbeat and frame matches ({rep['why_not']})", out)
    beat = "recovery: no heartbeat of the new core after the kill"
    frame = "recovery: no frame of the new core after the kill"
    for tag, kw, want in (("no-frame", {"last_frame": False}, [frame]),
                          ("no-beat", {"at": False}, [beat, frame]),
                          ("neither", {"at": False, "last_frame": False}, [beat, frame])):
        p = core_spin(os.path.join(d, f"cs-{tag}"), **kw)
        rc, out = run(p, "--json", os.path.join(d, f"cs-{tag}.json"))
        rep = json.load(open(os.path.join(d, f"cs-{tag}.json")))
        got = [w for w in rep["why_not"] if w.startswith("recovery: ")]
        check(rc == 1 and not rep["matches"] and [g.split(" in sample.csv")[0] for g in got] == want
              and rep["recovery"]["new_pid"] == 200 and "T-VCORE" in rep["recovery"]["label"],
              f"F2b: {tag}: matches no, exactly {len(want)} recovery reason(s) named, still T-VCORE reported-only ({rc}, {got})", out)
    # The reviewer's own shape: `at` and `last_frame` blank on every core
    # row, old and new (round-3 re-review, sample.csv core-recovery probe).
    p = core_spin(os.path.join(d, "cs-blank-all"))
    rewrite(os.path.join(p, "cases", "idle", "sample.csv"),
            lambda t: "".join(",".join(r[:6] + ["", ""] + r[8:]) + "\n" if r[1] == "vid" else ",".join(r) + "\n"
                              for r in csv.reader(t.splitlines())))
    rc, out = run(p, "--json", os.path.join(d, "cs-blank.json"))
    rep = json.load(open(os.path.join(d, "cs-blank.json")))
    check(rc == 1 and not rep["matches"] and any(w.startswith(beat) for w in rep["why_not"]) and any(w.startswith(frame) for w in rep["why_not"]),
          f"F2b: the reviewer's blank sample.csv: matches no, heartbeat and frame named ({rep['why_not']})", out)


def test_runs(d):
    # Render spin 300: SIGXCPU, killed by the hard limit, restarted.
    p = render_spin(os.path.join(d, "render-spin"))
    rc, out = run(p, "--json", os.path.join(d, "rs.json"))
    rep = json.load(open(os.path.join(d, "rs.json")))
    check(rc == 0 and "matches: yes" in out and rep["matches"], f"render spin 300: matches yes (rc {rc})", out)
    check(rep["death"]["process"] == "notele-render" and rep["death"]["signal"] == "9" and rep["death"]["source"] == "supervisor-events.jsonl",
          "render spin: the death is the supervisor's exit, signal 9")
    check(abs(rep["warning_to_kill_ms"] - 100.0) < 0.01, f"render spin: SIGXCPU to kill 100 ms ({rep['warning_to_kill_ms']})")
    r = rep["recovery"]
    check(r["spawn_ms"] == 10.0 and r["ready_ms"] == 695.0 and r["graphics_back_ms"] is not None and 1290 <= r["graphics_back_ms"] <= 1310,
          f"render spin: exit -> spawn 10, ready 695, graphics back about 1295 ms ({r})")
    check(len(rep["deaths"]) == 1, "render spin: the stop's TERMs after the window's end are not deaths of the window")
    cl = rep["control_latency"]
    check(cl["before"]["n"] == 200 and cl["before"]["max"] == 2.0 and cl["during"]["max"] == 40.0 and cl["during_source"] == "trigger to death",
          f"render spin: control latency before 2 ms, during (trigger to death) 40 ms ({cl['before']}, {cl['during']})")
    check(rep["supervisor"]["nrestarts_delta_window"] == 0 and rep["supervisor"]["watchdog_usec"] == "3s", "render spin: NRestarts delta 0, WatchdogUSec 3s")
    check("graphics back" in out and "SIGXCPU to kill: 100.0 ms" in out and "expected: spin over 200 ms" in out, "render spin: the text says it")

    # The same without frames.csv: graphics back unavailable, said so, and
    # an expected kill without its recovery's evidence never matches (F2).
    p = render_spin(os.path.join(d, "render-spin-noframes"))
    os.remove(os.path.join(p, "cases", "idle", "report", "frames.csv"))
    rc, out = run(p)
    check(rc == 1 and "graphics back not measured" in out and "matches: no" in out,
          f"render spin without frames.csv: graphics back unavailable, matches no (rc {rc})", out)

    # Core spin 300: systemd's kill, T-VCORE.
    vid = []
    for k in range(40):
        t = TRIG - 1000 * MS + k * 100 * MS
        if t < TRIG + 205 * MS:
            vid.append([t, "vid", 100, 7, 1, k, 1000 + k, t - MS] + [0] * 16)
        elif t >= TRIG + 400 * MS:
            lf = "" if t < TRIG + 600 * MS else 5
            vid.append([t, "vid", 200, 8, 1, k, lf, t - MS] + [0] * 16)
    journal = [core(TRIG + 3 * MS, armed("spin:300", "notele-mix")), core(TRIG + 104 * MS, XCPU_CORE),
               jline(TRIG + 205 * MS, "notele-video@1.service", "notele-video@1.service: Main process exited, code=killed, status=9/KILL"),
               jline(TRIG + 206 * MS, "notele-video@1.service", "notele-video@1.service: Failed with result 'signal'.")]
    p = build(os.path.join(d, "core-spin"), journal=journal, sample=vid, latency=latency_rows())
    rc, out = run(p, "--json", os.path.join(d, "cs.json"))
    rep = json.load(open(os.path.join(d, "cs.json")))
    r = rep["recovery"]
    check(rc == 0 and rep["death"]["source"] == "journal (systemd)" and rep["death"]["signal"] == "KILL", f"core spin: systemd's kill (rc {rc})", out)
    check("T-VCORE" in r["label"] and "never T-CRASH" in r["label"] and r["old_pid"] == 100 and r["new_pid"] == 200,
          f"core spin: recovery labelled T-VCORE, never T-CRASH ({r['label']})")
    check(r["first_heartbeat_ms"] == 194.0 and r["first_frame_ms"] == 394.0, f"core spin: first heartbeat 194 ms, first frame 394 ms ({r})")
    check("T-VCORE" in out and "T-CRASH" in out and "first heartbeat 194.0 ms" in out, "core spin: the text labels it")

    # Core sleep 500: neither; latency during from the ran line.
    ran = core(TRIG + 520 * MS, f"fault: ran sleep 500 ms on notele-mix: start_ns {TRIG + 10 * MS} end_ns {TRIG + 510 * MS}")
    sleep_j = [core(TRIG + 5 * MS, armed("sleep:500", "notele-mix")), ran]
    p = build(os.path.join(d, "core-sleep"), fault="core:mix:sleep:500", journal=sleep_j,
              latency=latency_rows({(TRIG + 100 * MS, TRIG + 300 * MS): 9.0}))
    rc, out = run(p, "--json", os.path.join(d, "sl.json"))
    rep = json.load(open(os.path.join(d, "sl.json")))
    check(rc == 0 and rep["matches"] and not rep["sigxcpu"] and rep["death"] is None, f"core sleep 500: no SIGXCPU, no death, matches yes", out)
    cl = rep["control_latency"]
    check(cl["during_source"].startswith("the `ran`") and cl["during"]["n"] == 5 and cl["during"]["max"] == 9.0 and cl["after_5s"]["max"] == 2.0,
          f"core sleep: latency during from the ran line's start/end ({cl['during']})")
    check(rep["fault_lines"][1]["kind"] == "ran" and rep["fault_lines"][1]["start_ns"] == TRIG + 10 * MS, "core sleep: the ran line parsed")

    # A sleep with a SIGXCPU: no.
    p = build(os.path.join(d, "sleep-xcpu"), fault="core:mix:sleep:500", journal=sleep_j + [core(TRIG + 200 * MS, XCPU_CORE)])
    rc, out = run(p)
    check(rc == 1 and "sigxcpu: expected no, seen yes" in out, f"core sleep with a SIGXCPU: matches no (rc {rc})")
    # A sleep without its ran line: not shown to have run.
    p = build(os.path.join(d, "sleep-noran"), fault="core:mix:sleep:500", journal=sleep_j[:1])
    rc, out = run(p)
    check(rc == 1 and "not shown to have run" in out, "core sleep without `ran`: matches no")
    # The trigger was never taken.
    p = build(os.path.join(d, "never-armed"), fault="core:mix:sleep:500", journal=[], trigger_left="1")
    rc, out = run(p)
    check(rc == 1 and "never armed" in out and "no `rt: fault: armed`" in out, "a trigger left at the end: matches no, never armed")
    # No journal: never yes.
    p = build(os.path.join(d, "no-journal"), fault="core:mix:sleep:500", omit=("journal",))
    rc, out = run(p)
    check(rc == 1 and "journal-rt.json" in out and "matches: no" in out, "no journal-rt.json: matches no, named")
    # No fault.txt: no trigger time.
    p = build(os.path.join(d, "no-fault-txt"), fault="core:mix:sleep:500", journal=sleep_j, omit=("fault.txt",))
    rc, out = run(p)
    check(rc == 1 and "the trigger time (fault.txt)" in out, "no fault.txt: the trigger time unavailable, matches no")
    # Spin 150: SIGXCPU, ran, no kill: yes; with a kill: no.
    j150 = [core(TRIG + 5 * MS, armed("spin:150", "notele-cap")), core(TRIG + 106 * MS, XCPU_CORE),
            core(TRIG + 400 * MS, f"fault: ran spin 150 ms on notele-cap: start_ns {TRIG + 6 * MS} end_ns {TRIG + 156 * MS}")]
    p = build(os.path.join(d, "spin150"), fault="core:cap:spin:150", journal=j150)
    rc, out = run(p)
    check(rc == 0 and "SIGXCPU, no kill" in out and "matches: yes" in out, f"spin 150 with SIGXCPU and ran: yes", out)
    p = build(os.path.join(d, "spin150-kill"), fault="core:cap:spin:150", journal=j150[:2] + [
        jline(TRIG + 210 * MS, "notele-video@1.service", "notele-video@1.service: Main process exited, code=killed, status=9/KILL")])
    rc, out = run(p)
    check(rc == 1 and "kill: expected no, seen yes" in out, "spin 150 that killed: matches no")
    # Another process dying in the window: no.
    p = build(os.path.join(d, "other-death"), fault="core:mix:sleep:500", journal=sleep_j,
              events=[{"t_ns": TRIG + 50 * MS, "event": "exit", "role": "render", "pid": 300, "exit": "signal 9"}])
    rc, out = run(p)
    check(rc == 1 and "other deaths in the window: notele-render signal 9" in out, "a render killed during a core fault: matches no, named")

    # Duty 90 for 30 s: latency over the whole duty window.
    jd = [core(TRIG + 5 * MS, armed("duty:90:30000", "notele-mix")),
          core(TRIG + 30_020 * MS, f"fault: ran duty 90 ms on notele-mix: start_ns {TRIG + 10 * MS} end_ns {TRIG + 30_010 * MS}")]
    p = build(os.path.join(d, "duty"), fault="core:mix:duty:90:30000", journal=jd,
              latency=latency_rows({(TRIG + 1000 * MS, TRIG + 29_000 * MS): 15.0}))
    rc, out = run(p, "--json", os.path.join(d, "du.json"))
    rep = json.load(open(os.path.join(d, "du.json")))
    cl = rep["control_latency"]
    check(rc == 0 and cl["during"]["n"] == 300 and cl["during"]["p50"] == 15.0 and cl["before"]["p99"] == 2.0,
          f"duty 90 for 30 s: during covers the whole duty window, 300 samples at 15 ms ({cl['during']})", out)
    check(R.parse_fault({"spec": "core:mix:duty:90:30000"}, {})["for_ms"] == 30000 and "duty bursts" in out, "duty: for_ms parsed, the text says bursts")

    # channel.rt transitions, xcpu and refusals; a watchdog line; NRestarts delta.
    st = [rt_state(W0 + k * 1000 * MS) for k in range(20)]
    st += [rt_state(TRIG + 300 * MS, "incomplete", "rt_incomplete", xcpu=1,
                    core_threads=[{"name": "ndir:video", "tid": 0, "want": 19, "outcome": "missing", "detail": ""}])]
    st += [rt_state(TRIG + 1300 * MS, "starting", "rt_starting"), {"mono_ns": TRIG + 2300 * MS, "http": 0, "rt": None},
           rt_state(TRIG + 3300 * MS, core_threads=[{"name": "ndir:conn", "tid": 77, "want": 19, "outcome": "refused", "detail": "rate"}]),
           rt_state(TRIG + 4300 * MS, core_threads=[{"name": "ndir:conn", "tid": 77, "want": 19, "outcome": "refused", "detail": "rate"}])]
    jw = journal + [jline(TRIG + 900 * MS, "notele-supervisor.service", "notele-supervisor.service: Watchdog timeout (limit 3s)!"),
                    core(TRIG + 1000 * MS, "state starting - policy rtkit, required; 0 granted, 3 pending"),
                    core(TRIG + 1500 * MS, "state incomplete - policy rtkit, required; 3 granted, 1 refused (ndir:conn tid 77 refused)"),
                    core(TRIG + 61_500 * MS, "state incomplete - reminder, for 60 s: policy rtkit, required; 3 granted, 1 refused (ndir:conn tid 77 refused)"),
                    ren(TRIG + 1600 * MS, "state complete - policy rtkit, required; 3 granted")]
    p = build(os.path.join(d, "states"), journal=jw, sample=vid, state=st,
              watchdog="label=idle-start\nNRestarts=2\nWatchdogUSec=3s\n\nlabel=idle-end\nNRestarts=3\nWatchdogUSec=3s\n")
    rc, out = run(p, "--json", os.path.join(d, "st.json"))
    rep = json.load(open(os.path.join(d, "st.json")))
    tr = [(t["state"], t["take_block"]) for t in rep["rt_state"]["transitions"]]
    check(tr == [("complete", None), ("incomplete", "rt_incomplete"), ("starting", "rt_starting"), ("absent", None), ("complete", None)],
          f"channel.rt: one entry per change ({tr})")
    check(rep["rt_state"]["xcpu_max"]["core"] == 1 and len(rep["rt_state"]["refused"]) == 1 and rep["rt_state"]["refused"][0]["name"] == "ndir:conn",
          "channel.rt: xcpu max and one refused thread (repeats folded)")
    ls = [(x["process"], x["state"]) for x in rep["rt_state"]["log_states"]]
    check(ls == [("notele-video", "starting"), ("notele-video", "incomplete"), ("notele-render", "complete")],
          f"the journal's `rt: state` lines listed, the render's through the supervisor's unit, the 60 s reminder not a transition ({ls})")
    check(rep["supervisor"]["nrestarts_delta_window"] == 1 and len(rep["supervisor"]["watchdog_lines"]) == 1 and "Watchdog timeout" in out,
          "supervisor: NRestarts delta 1 and the watchdog line")

    # A planned NDI reconnect, no fault.
    stop, start = W0 + 20_000 * MS, W0 + 25_000 * MS
    th = []
    for k in range(40):
        t = W0 + 15_000 * MS + k * 1000 * MS
        th.append([t, "notele-video", 100, 100, "notele-video", "RR", 20])
        if t < stop:
            th += [[t, "notele-video", 100, 11, "ndir:video", "RR", 19], [t, "notele-video", 100, 12, "ndisrc:src", "RR", 19],
                   [t, "notele-video", 100, 13, "ndir:conn", "RR", 19]]
        elif t >= start + 2000 * MS:
            th += [[t, "notele-video", 100, 21, "ndir:video", "TS" if t < start + 3000 * MS else "RR", "-" if t < start + 3000 * MS else 19],
                   [t, "notele-video", 100, 13, "ndir:conn", "RR", 19]]
        th.append([t, "notele-render", 300, 301, "[vkps] Update", "RR", 9])
    granted = [{"name": "ndir:video", "tid": 11, "want": 19, "outcome": "granted", "detail": ""}]
    st = [rt_state(stop - 1000 * MS, core_threads=granted)]
    st += [rt_state(start + 3000 * MS, core_threads=granted),
           rt_state(start + 4000 * MS, core_threads=[{"name": "ndir:video", "tid": 21, "want": 19, "outcome": "granted", "detail": ""},
                                                     {"name": "ndisrc:src", "tid": 22, "want": 19, "outcome": "refused", "detail": "rate"}])]
    jr = [core(start + 3500 * MS, "thread ndisrc:src tid 22 refused - rtkit: MakeThreadRealtimeWithPID: org.freedesktop.DBus.Error.AccessDenied: rate limit")]
    p = build(os.path.join(d, "reconnect"), fault=None, journal=jr, threads=th, state=st, latency=latency_rows(),
              reconnect={"at_s": 20, "gap_s": 5, "stop_ns": stop, "gone_ns": stop + 100 * MS, "start_ns": start,
                         "sending_ns": start + 1500 * MS})
    rc, out = run(p, "--json", os.path.join(d, "rc.json"))
    rep = json.load(open(os.path.join(d, "rc.json")))
    n = rep["ndi_reconnect"]
    v = n["names"]["ndir:video"]
    check(rc == 0 and "no fault" in out and rep["matches"], f"reconnect, no fault: expected neither, matches yes (rc {rc})", out)
    check(v["tids_before"] == [11] and v["tids_after"] == [21] and v["new_tids"] == [21] and v["rr_after_restart_ms"] == 3000.0
          and v["granted_after_restart_ms"] == 4000.0, f"reconnect: ndir:video 11 -> 21, RR after 3 s, granted after 4 s ({v})")
    c = n["names"]["ndir:conn"]
    check(c["kept_rt"] == [13] and c["new_tids"] == [] and c["rr_after_restart_ms"] is None, f"reconnect: ndir:conn kept its RR thread ({c})")
    check(n["names"]["ndisrc:src"]["tids_after"] == [] and n["sending_ms"] == 1500.0, "reconnect: ndisrc:src gone, sending 1.5 s after the restart")
    check({x["source"] for x in n["refused"]} == {"rt-state.jsonl", "journal"} and "refused: ndisrc:src tid 22" in out,
          "reconnect: refusals from the state and the journal")
    check("window" in rep["control_latency"] and rep["control_latency"]["window"]["n"] == 600, "no fault: control latency over the whole window")
    p = build(os.path.join(d, "reconnect-bad"), fault=None, reconnect={"at_s": 20})
    rc, out = run(p)
    check(rc == 1 and "no stop or start time" in out and "matches: no" in out,
          f"reconnect without times: malformed evidence, matches no (rc {rc})", out)
    # The reviewer's reproduction (F2): a reconnect the manifest asked for
    # without its record never matches, through the real CLI.
    p = build(os.path.join(d, "reconnect-missing"), fault=None, manifest_extra={"ndi_reconnect": {"at_s": 20, "gap_s": 5}})
    rc, out = run(p, "--json", os.path.join(d, "rcm.json"))
    rep = json.load(open(os.path.join(d, "rcm.json")))
    check(rc == 1 and not rep["matches"] and rep["ndi_reconnect"] is None
          and "ndi-reconnect.txt (the manifest asked for a reconnect)" in rep["why_not"]
          and "ndi-reconnect.txt (the manifest asked" in out and "matches: no" in out,
          f"a reconnect the manifest asked for without its record: matches no, exit 1, why named (rc {rc}, {rep['why_not']})", out)

    # F2: every case's required evidence, missing or holding nothing, makes
    # the report non-matching with the reason; the same run with it all
    # there (positive control) matches.
    sleep_ok = dict(fault="core:mix:sleep:500", journal=sleep_j)
    p = build(os.path.join(d, "ev-ok"), **sleep_ok)
    rc, out = run(p, "--json", os.path.join(d, "evok.json"))
    rep = json.load(open(os.path.join(d, "evok.json")))
    check(rc == 0 and rep["matches"] and rep["why_not"] == [] and rep["unavailable"] == [],
          f"F2 positive control: every piece of evidence there, matches yes ({rep['why_not']})", out)
    for key, kw, reason in (
            ("latency", {"omit": ("latency",)}, "control-latency.csv"),
            ("watchdog", {"omit": ("watchdog",)}, "supervisor-watchdog.txt"),
            ("state", {"omit": ("state",)}, "rt-state.jsonl"),
            ("threads", {"omit": ("threads",)}, "rt-threads.csv"),
            ("latency-empty", {"latency": []}, "control-latency.csv: no /health sample in the idle window"),
            ("latency-outside", {"latency": [[W1 + 5000 * MS, "2.0", 200]]}, "control-latency.csv: no /health sample"),
            ("latency-garbled", {"latency": [[W0 + MS, "x", 200]]}, "control-latency.csv: 1 of 1 lines unusable"),
            ("watchdog-garbled", {"watchdog": "label=idle-start\nWatchdogUSec=3s\n"}, "supervisor-watchdog.txt has no NRestarts"),
            ("state-empty", {"state": []}, "rt-state.jsonl: empty"),
            ("threads-empty", {"threads": []}, "rt-threads.csv: no typed thread class sample of notele-video in the idle window")):
        p = build(os.path.join(d, f"ev-{key}"), **sleep_ok, **kw)
        rc, out = run(p, "--json", os.path.join(d, f"ev-{key}.json"))
        rep = json.load(open(os.path.join(d, f"ev-{key}.json")))
        check(rc == 1 and not rep["matches"] and any(reason in w for w in rep["why_not"]) and "matches: no" in out,
              f"F2: {key}: matches no, exit 1, the reason named ({rc}, {rep['why_not']})", out)
    # A core kill without the new core's samples: no recovery evidence, no.
    p = build(os.path.join(d, "ev-core-norec"), journal=journal)
    rc, out = run(p, "--json", os.path.join(d, "ev-core-norec.json"))
    rep = json.load(open(os.path.join(d, "ev-core-norec.json")))
    check(rc == 1 and any(w.startswith("recovery: no sample.csv") for w in rep["why_not"]),
          f"F2: a core kill without its recovery evidence: matches no ({rep['why_not']})", out)

    # rt-sched.csv deltas.
    sched = [[W0, "start", "notele-video", 100, 101, "notele-vcap", 1000.0, 10, 2, 3.5],
             [W1, "end", "notele-video", 100, 101, "notele-vcap", 1600.5, 70, 3, 4.25],
             [W0, "start", "notele-render", 300, 300, "notele-render", 50.0, 5, 1, ""],
             [W1, "end", "notele-render", 301, 301, "notele-render", 9.0, 2, 0, 1.0]]
    p = build(os.path.join(d, "sched"), fault=None, sched=sched)
    rc, out = run(p, "--json", os.path.join(d, "sc.json"))
    sc = json.load(open(os.path.join(d, "sc.json")))["sched"]
    a = next(x for x in sc if x["tid"] == 101)
    check(a["run_ms"] == 600.5 and a["voluntary"] == 60 and a["exec_max_ms"] == 4.25 and a["in"] == "both", f"rt-sched: deltas of a thread in both ({a})")
    check({x["in"] for x in sc if x["process"] == "notele-render"} == {"start only", "end only"}, "rt-sched: a restarted process's threads in one snapshot each")
    check("longest single runs" in out and sc[0]["tid"] == 101, "rt-sched: longest runs first, in the text")

    # The CLI.
    rc, _ = run(os.path.join(d, "nowhere"))
    check(rc == 3, f"a run without cases/idle: exit 3 ({rc})")
    p = subprocess.run([sys.executable, TOOL], capture_output=True, text=True)
    check(p.returncode == 2, "no argument: exit 2")
    p = subprocess.run([sys.executable, TOOL, d, "--jsn", "x"], capture_output=True, text=True)
    check(p.returncode == 2, "a bad flag: exit 2")
    p = build(os.path.join(d, "badspec"), fault="core:zz:spin:1", journal=[])
    rc, out = run(p)
    check(rc == 1 and "not a fault spec" in out, "a bad spec in fault.txt: said so, matches no")


def test_summary_note(d):
    p = render_spin(os.path.join(d, "note"))
    rc, out = run("--summary-note", p)
    lines = open(os.path.join(p, "summary.txt")).read().split("\n")
    check(rc == 0 and lines[-2] == "PASS: all 1 rounds" and lines[-4].startswith("rt: rtkit, required") and lines[-3].startswith("rt fault (measurement only")
          and lines[-5] == "", f"--summary-note: above the verdict ({lines})")
    run("--summary-note", p)
    again = open(os.path.join(p, "summary.txt")).read().split("\n")
    check(again == lines, "--summary-note twice: the same file")
    q = build(os.path.join(d, "note-opt"), fault=None, rt="rtkit-optional", reconnect={"at_s": 20},
              manifest_extra={"rt_required": False})
    run("--summary-note", q)
    txt = open(os.path.join(q, "summary.txt")).read()
    check("rt: rtkit-optional, not required" in txt and "planned NDI reconnect (measurement only)" in txt and txt.rstrip().endswith("PASS: all 1 rounds"),
          "--summary-note: rtkit-optional and the planned gap")
    r = build(os.path.join(d, "note-none"), fault=None, rt="none")
    run("--summary-note", r)
    check("rt: none" in open(os.path.join(r, "summary.txt")).read(), "--summary-note: rt none said")
    old = build(os.path.join(d, "note-old"), fault=None)
    m = json.load(open(os.path.join(old, "manifest.json")))
    del m["rt"]
    json.dump(m, open(os.path.join(old, "manifest.json"), "w"))
    before = open(os.path.join(old, "summary.txt")).read()
    rc, _ = run("--summary-note", old)
    check(rc == 0 and open(os.path.join(old, "summary.txt")).read() == before, "--summary-note: a run before `rt` left alone")


def test_sampler(d):
    ps = "  100 TS       - notele-video\n  101 RR      20 notele-vcap\n  105 RR      19 [vkps] Update\nnot a row\n"
    got = S.parse_ps(ps)
    check(got == [(100, "notele-video", "TS", "-"), (101, "notele-vcap", "RR", "20"), (105, "[vkps] Update", "RR", "19")], f"parse_ps: comm last, spaces kept ({got})")
    old = "notele-vcap (101, #threads: 9)\n----\nse.sum_exec_runtime  :  1234.567890\nse.statistics.exec_max  :  4.000001\nnr_voluntary_switches  :  42\nnr_involuntary_switches  :  3\n"
    new = "x (1, #threads: 1)\nse.sum_exec_runtime : 10.5\nexec_max : 2.5\nnr_voluntary_switches : 1\nnr_involuntary_switches : 0\n"
    bare = "x (1, #threads: 1)\nse.sum_exec_runtime : 10.5\nnr_voluntary_switches : 1\nnr_involuntary_switches : 0\n"
    a, b, c = S.parse_sched(old), S.parse_sched(new), S.parse_sched(bare)
    check(a["sum_exec_ms"] == 1234.56789 and a["exec_max_ms"] == 4.000001 and a["nr_voluntary_switches"] == 42, f"parse_sched: se.statistics.exec_max ({a})")
    check(b["exec_max_ms"] == 2.5 and c["exec_max_ms"] is None and c["nr_involuntary_switches"] == 0, "parse_sched: exec_max, and none without schedstats")
    proc = os.path.join(d, "proc")
    for pid, comm, tids in ((100, "notele-video", {100: "notele-video", 101: "ndir:video"}), (300, "notele-render", {300: "notele-render"}),
                            (500, "bash", {500: "bash"})):
        os.makedirs(os.path.join(proc, str(pid)), exist_ok=True)
        open(os.path.join(proc, str(pid), "comm"), "w").write(comm + "\n")
        for tid, tc in tids.items():
            td = os.path.join(proc, str(pid), "task", str(tid))
            os.makedirs(td, exist_ok=True)
            open(os.path.join(td, "comm"), "w").write(tc + "\n")
            open(os.path.join(td, "sched"), "w").write(old)
    os.makedirs(os.path.join(proc, "self"), exist_ok=True)
    check(S.processes(None, proc) == [("notele-render", 300), ("notele-video", 100)], "processes: only notele-video and notele-render")
    check(S.processes(os.getuid() + 1, proc) == [], "processes: another account's are left out")
    rows = S.sched_rows("start", None, proc, now=7)
    check(len(rows) == 3 and rows[0][:6] == [7, "start", "notele-render", 300, 300, "notele-render"] and rows[1][5] == "notele-video"
          and rows[2][5] == "ndir:video" and rows[2][6] == 1234.56789, f"sched_rows: one row per thread ({rows})")
    out = os.path.join(d, "sched.csv")
    S.append_csv(out, S.SCHED_HEAD, rows)
    S.append_csv(out, S.SCHED_HEAD, rows)
    check(open(out).read().count("mono_ns,label") == 1, "append_csv: one header")
    check(S.rt_of_state(b'{"channel": {"rt": {"state": "complete"}}}') == {"state": "complete"} and S.rt_of_state(b"x") is None
          and S.rt_of_state(b'{"channel": {}}') is None, "rt_of_state: channel.rt, or None")

    # watch against a stand-in control.
    seen = []

    class H(http.server.BaseHTTPRequestHandler):
        def do_GET(self):
            seen.append((self.path, self.headers.get("Authorization")))
            if self.path == "/api/v1/state":
                body = json.dumps({"channel": {"rt": {"state": "starting", "take_block": "rt_starting"}}}).encode()
            else:
                body = b'{"state": "ok"}'
            self.send_response(200)
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def log_message(self, *a):
            pass

    srv = http.server.ThreadingHTTPServer(("127.0.0.1", 0), H)
    threading.Thread(target=srv.serve_forever, daemon=True).start()
    wdir = os.path.join(d, "watch")
    os.makedirs(wdir)
    tok = os.path.join(d, "token")
    open(tok, "w").write("sekrit\n")
    p = subprocess.Popen([sys.executable, SAMPLER, "watch", "--dir", wdir, "--port", str(srv.server_address[1]), "--token-file", tok,
                          "--max-s", "30"])
    time.sleep(1.6)
    p.send_signal(signal.SIGTERM)
    rc = p.wait(timeout=10)
    srv.shutdown()
    lat = list(csv.reader(open(os.path.join(wdir, "control-latency.csv"))))
    st = [json.loads(x) for x in open(os.path.join(wdir, "rt-state.jsonl"))]
    check(rc == 0 and lat[0] == ["mono_ns", "ms", "status"] and len(lat) >= 10 and all(r[2] == "200" for r in lat[1:]),
          f"watch: /health every 100 ms ({len(lat) - 1} rows, rc {rc})")
    check(len(st) >= 2 and st[0]["rt"] == {"state": "starting", "take_block": "rt_starting"} and st[0]["http"] == 200, f"watch: channel.rt every 1 s ({len(st)})")
    check(all(a == "Bearer sekrit" for _, a in seen) and {"/health", "/api/v1/state"} <= {x for x, _ in seen},
          "watch: the token as a header on both routes")
    check(os.path.isfile(os.path.join(wdir, "rt-threads.csv")), "watch: rt-threads.csv written (header at least)")
    wdir2 = os.path.join(d, "watch2")
    os.makedirs(wdir2)
    p = subprocess.run([sys.executable, SAMPLER, "watch", "--dir", wdir2, "--port", "1", "--token-file", tok, "--max-s", "0.5"],
                       capture_output=True, text=True, timeout=20)
    lat = list(csv.reader(open(os.path.join(wdir2, "control-latency.csv"))))
    check(p.returncode == 0 and len(lat) >= 2 and lat[1][2] == "0", "watch: no control answering is status 0, and --max-s ends it")
    p = subprocess.run([sys.executable, SAMPLER, "watch", "--dir", wdir2], capture_output=True, text=True)
    check(p.returncode == 2, "rt-sampler: missing arguments, exit 2")


def stub(path, body):
    with open(path, "w") as f:
        f.write("#!/bin/sh\n" + body + "\n")
    os.chmod(path, 0o755)


def test_probe(d):
    tbin = os.path.join(d, "tbin")
    os.makedirs(tbin)
    env = dict(os.environ)
    if shutil.which("timeout") is None:
        stub(os.path.join(tbin, "timeout"), 'shift\nexec "$@"')
        env["PATH"] = tbin + os.pathsep + env["PATH"]
    refuse = 'echo "x: fault: needs a build with --features fault-inject (qualification only, never a show build)" >&2; exit 1'
    variants = {
        "accepts": ('echo "$2: fault_inject_probe_never_valid: unknown key \'fault_inject_probe_never_valid\'" >&2; exit 1',
                    'echo "notele-render: no-venue.toml: No such file" >&2; exit 1', 0, "took [fault]"),
        "core-refuses": (refuse, 'exit 1', 3, "notele-video: refused"),
        "render-refuses": ('echo "fault_inject_probe_never_valid: unknown key" >&2; exit 1', refuse, 3, "notele-render: refused"),
        "core-old": ('echo "c.toml:5:1: fault: unknown key \'fault\'" >&2; echo "c.toml:1:1: fault_inject_probe_never_valid: unknown key" >&2; exit 1',
                     'exit 1', 3, "before the fault settings"),
        "render-old": ('echo "fault_inject_probe_never_valid: unknown key" >&2; exit 1', 'echo "unknown argument --fault-rt" >&2; exit 1', 3,
                       "does not know --fault-rt"),
        "core-odd": ('echo "something else" >&2; exit 1', 'exit 1', 0, "not the answer the probe expects"),
    }
    for name, (v, r, want, word) in variants.items():
        bd = os.path.join(d, "bin-" + name)
        os.makedirs(bd)
        stub(os.path.join(bd, "notele-video"), v)
        stub(os.path.join(bd, "notele-render"), r)
        p = subprocess.run(["bash", PROBE, "--bin-dir", bd], capture_output=True, text=True, env=env)
        check(p.returncode == want and word in p.stdout, f"fault-inject-probe {name}: exit {want}, says {word!r} (exit {p.returncode}: {' | '.join(p.stdout.split(chr(10))).strip(' |')})")
    bd = os.path.join(d, "bin-missing")
    os.makedirs(bd)
    p = subprocess.run(["bash", PROBE, "--bin-dir", bd], capture_output=True, text=True, env=env)
    check(p.returncode == 4 and "missing" in p.stdout, "fault-inject-probe: a missing binary, exit 4")
    p = subprocess.run(["bash", PROBE], capture_output=True, text=True, env=env)
    check(p.returncode == 2, "fault-inject-probe: no --bin-dir, exit 2")


FAKE_CRASH_TEST = r"""#!/usr/bin/env bash
# A stand-in for crash-test.sh: the fixture run its fault names, its output and exit.
echo "$*" >> "$FIXTURES/calls.log"
out="" key=""
while [ $# -gt 0 ]; do
  case "$1" in
    --out) out=$2; shift 2 ;;
    --rt-fault) key=${2//:/_}; shift 2 ;;
    --ndi-reconnect-at-s) key=reconnect; shift 2 ;;
    --rounds|--input|--only|--idle-s|--output-kind|--rt|--bin-dir|--port|--prefix|--clip) shift 2 ;;
    *) shift ;;
  esac
done
fx="$FIXTURES/$key"
mkdir -p "$out"
[ ! -d "$fx/run" ] || cp -R "$fx/run/." "$out/"
cat "$fx/stdout" 2> /dev/null || true
exit "$(cat "$fx/exit" 2> /dev/null || echo 0)"
"""


def test_qual(d):
    tbin = os.path.join(d, "tbin")
    os.makedirs(tbin)
    stub(os.path.join(tbin, "uname"), "echo Linux")
    stub(os.path.join(tbin, "pgrep"), "exit 1")
    if shutil.which("timeout") is None:
        stub(os.path.join(tbin, "timeout"), 'shift\nexec "$@"')
    good, bad = os.path.join(d, "bin-good"), os.path.join(d, "bin-bad")
    for bd, v in ((good, 'echo "fault_inject_probe_never_valid: unknown key" >&2; exit 1'),
                  (bad, 'echo "fault: needs a build with --features fault-inject (qualification only, never a show build)" >&2; exit 1')):
        os.makedirs(bd)
        stub(os.path.join(bd, "notele-video"), v)
        stub(os.path.join(bd, "notele-render"), "exit 1")
    fx = os.path.join(d, "fixtures")
    os.makedirs(fx)
    fake = os.path.join(d, "crash-test.sh")
    with open(fake, "w") as f:
        f.write(FAKE_CRASH_TEST)
    env = dict(os.environ, PATH=tbin + os.pathsep + os.environ["PATH"], FIXTURES=fx, RT_FAULT_QUAL_CRASH_TEST=fake)
    sleep_j = [core(TRIG + 5 * MS, armed("sleep:500", "notele-mix")),
               core(TRIG + 520 * MS, f"fault: ran sleep 500 ms on notele-mix: start_ns {TRIG + 10 * MS} end_ns {TRIG + 510 * MS}")]

    def fixture(key, maker, code=0, stdout="PASS: all 1 rounds\n"):
        k = os.path.join(fx, key)
        if os.path.isdir(k):
            shutil.rmtree(k)
        os.makedirs(k)
        if maker:
            maker(os.path.join(k, "run"))
        open(os.path.join(k, "exit"), "w").write(str(code))
        open(os.path.join(k, "stdout"), "w").write(stdout)

    def qual(out, *args, bin_dir=good):
        if os.path.exists(os.path.join(fx, "calls.log")):
            os.remove(os.path.join(fx, "calls.log"))
        p = subprocess.run(["bash", os.path.join(HERE, "rt-fault-qual.sh"), "--bin-dir", bin_dir, "--port", "8799", "--prefix", "q1",
                            "--out", out, *args], capture_output=True, text=True, env=env, timeout=120)
        calls = open(os.path.join(fx, "calls.log")).read() if os.path.exists(os.path.join(fx, "calls.log")) else ""
        summ = open(os.path.join(out, "qual-summary.txt")).read() if os.path.exists(os.path.join(out, "qual-summary.txt")) else ""
        js = json.load(open(os.path.join(out, "qual-summary.json"))) if os.path.exists(os.path.join(out, "qual-summary.json")) else {}
        return p.returncode, p.stdout + p.stderr, calls, summ, js

    fixture("render_spin_300", render_spin)
    fixture("core_mix_sleep_500", lambda r: build(r, fault="core:mix:sleep:500", journal=sleep_j, latency=latency_rows()))
    rc, out, calls, summ, js = qual(os.path.join(d, "q-ok"), "--only", "render-spin,core-sleep")
    check(rc == 0 and [c["case"] for c in js.get("cases", [])] == ["render-spin", "core-sleep"] and all(c["matches"] for c in js["cases"]),
          f"rt-fault-qual: two matching cases, exit 0 ({rc})", out)
    base = "--rounds 1 --systemd --input ndi --only idle --idle-s 60 --output-kind null --render-records --rt rtkit"
    check(calls.count(base) == 2 and "--rt-fault render:spin:300" in calls and "--rt-fault core:mix:sleep:500" in calls
          and "--port 8799 --prefix q1" in calls, "rt-fault-qual: each case is crash-test.sh with the matrix's arguments", calls)
    check("render restart: respawn 10.0" in summ and "SIGXCPU to kill 100.0 ms" in summ and "expected: sleep 500 ms blocks" in summ
          and "every case ran and matched" in summ and os.path.isfile(os.path.join(d, "q-ok", "render-spin", "rt-fault-report.txt")),
          "rt-fault-qual: qual-summary.txt has each case's numbers; each case's report written", summ)
    fixture("core_mix_sleep_500", lambda r: build(r, fault="core:mix:sleep:500", journal=sleep_j + [core(TRIG + 200 * MS, XCPU_CORE)]))
    rc, out, calls, summ, js = qual(os.path.join(d, "q-nomatch"), "--only", "core-sleep")
    check(rc == 1 and "why not: sigxcpu: expected no, seen yes" in summ, f"rt-fault-qual: a case that does not match: exit 1 ({rc})", summ)
    fixture("core_mix_spin_300", None, code=3, stdout="crash-test: NOT RUN: binaries lack fault-inject: needs a build with --features fault-inject\n")
    rc, out, calls, summ, js = qual(os.path.join(d, "q-notrun"), "--only", "core-spin,core-sleep")
    check(rc == 3 and "NOT RUN: binaries lack fault-inject" in summ and js.get("cases_not_reached") == ["core-sleep"] and calls.count(base) == 1,
          f"rt-fault-qual: a case NOT RUN for fault-inject stops the matrix, exit 3 ({rc})", summ)
    rc, out, calls, summ, js = qual(os.path.join(d, "q-probe"), bin_dir=bad)
    check(rc == 3 and calls == "" and "binaries lack fault-inject" in summ and len(js.get("cases_not_reached", [])) == 6,
          f"rt-fault-qual: binaries that refuse the probe: NOT RUN before any case, exit 3 ({rc})", summ)
    fixture("core_mix_duty_90_30000", None, code=4, stdout="crash-test: the baseline did not come up\n")
    rc, out, calls, summ, js = qual(os.path.join(d, "q-infra"), "--only", "core-duty")
    check(rc == 4 and "the harness did not complete" in summ and "no report" in summ, f"rt-fault-qual: a harness failure, exit 4 ({rc})", summ)
    fixture("core_mix_spin_300", lambda r: build(r, journal=[]), code=1, stdout="FAIL: 1 of 1 rounds\n")
    rc, out, calls, summ, js = qual(os.path.join(d, "q-ct1"), "--only", "core-spin")
    check(rc == 1 and "crash-test exit 1" in summ and "matches no" in summ, f"rt-fault-qual: crash-test exit 1 and no match: exit 1 ({rc})", summ)
    # F2 through the matrix: the reconnect case with its record missing is
    # not a matched case (exit 1, why not named); with its record (the
    # positive control) it matches, exit 0.
    stop, start = W0 + 20_000 * MS, W0 + 25_000 * MS
    fixture("reconnect", lambda r: build(r, fault=None, manifest_extra={"ndi_reconnect": {"at_s": 20, "gap_s": 5}}))
    rc, out, calls, summ, js = qual(os.path.join(d, "q-rc-missing"), "--only", "ndi-reconnect")
    cs = js.get("cases") or [{}]
    check(rc == 1 and cs[0].get("matches") is False and cs[0].get("report_exit") == 1
          and "why not: ndi-reconnect.txt (the manifest asked for a reconnect)" in summ,
          f"rt-fault-qual: a reconnect case without ndi-reconnect.txt: not matched, exit 1 ({rc})", summ)
    fixture("reconnect", lambda r: build(r, fault=None, reconnect={"at_s": 20, "gap_s": 5, "stop_ns": stop, "start_ns": start,
                                                                                  "sending_ns": start + 1500 * MS}))
    rc, out, calls, summ, js = qual(os.path.join(d, "q-rc-ok"), "--only", "ndi-reconnect")
    check(rc == 0 and (js.get("cases") or [{}])[0].get("matches") is True and "--ndi-reconnect-at-s 20" in calls,
          f"rt-fault-qual: the reconnect case with its record: matches, exit 0 ({rc})", summ + out)
    # Round-3 re-review F2a/F2b through the matrix (only crash-test.sh,
    # the hardware run, stubbed): the intact run matches; each damaged
    # source alone is not a matched case, its reason in the summary.
    fixture("core_mix_sleep_500", sleep_run)
    rc, out, calls, summ, js = qual(os.path.join(d, "q-ev-ok"), "--only", "core-sleep")
    check(rc == 0 and (js.get("cases") or [{}])[0].get("matches") is True,
          f"rt-fault-qual F2a: the intact sleep run matches, exit 0 ({rc})", summ + out)
    for tag in F2A:
        def mk(r, tag=tag):
            sleep_run(r)
            damage(r, tag)
        fixture("core_mix_sleep_500", mk)
        rc, out, calls, summ, js = qual(os.path.join(d, f"q-ev-{tag}"), "--only", "core-sleep")
        cs = (js.get("cases") or [{}])[0]
        check(rc == 1 and cs.get("matches") is False and cs.get("report_exit") == 1
              and any(F2A[tag][2] in w for w in cs.get("why_not") or []) and "why not: " in summ,
              f"rt-fault-qual F2a: {tag}: not matched, exit 1, named ({rc}, {cs.get('why_not')})", summ + out)
    for tag, kw in (("no-frame", {"last_frame": False}), ("no-beat", {"at": False}), ("neither", {"at": False, "last_frame": False}), ("ok", {})):
        fixture("core_mix_spin_300", lambda r, kw=kw: core_spin(r, **kw))
        rc, out, calls, summ, js = qual(os.path.join(d, f"q-cs-{tag}"), "--only", "core-spin")
        cs = (js.get("cases") or [{}])[0]
        want_ok = tag == "ok"
        check(rc == (0 if want_ok else 1) and cs.get("matches") is want_ok
              and (want_ok or any(w.startswith("recovery: no ") for w in cs.get("why_not") or [])),
              f"rt-fault-qual F2b: core spin {tag}: {'matches' if want_ok else 'not matched, the recovery field named'} ({rc}, {cs.get('why_not')})",
              summ + out)
    os.makedirs(os.path.join(d, "q-full"))
    open(os.path.join(d, "q-full", "x"), "w").write("x")
    rc, *_ = qual(os.path.join(d, "q-full"))
    check(rc == 2, f"rt-fault-qual: a non-empty --out, exit 2 ({rc})")
    rc, *_ = qual(os.path.join(d, "q-badonly"), "--only", "core-nap")
    check(rc == 2, f"rt-fault-qual: an unknown case, exit 2 ({rc})")


def main():
    with tempfile.TemporaryDirectory() as d:
        test_expected()
        test_runs(os.path.join(d, "runs"))
        test_render_killers(os.path.join(d, "killers"))
        test_evidence(os.path.join(d, "evidence"))
        test_summary_note(os.path.join(d, "notes"))
        test_sampler(os.path.join(d, "sampler"))
        test_probe(os.path.join(d, "probe"))
        test_qual(os.path.join(d, "qual"))
    print(f"rt-fault-report-selftest: {'PASS' if failures == 0 else f'FAIL ({failures})'}")
    return 0 if failures == 0 else 1


if __name__ == "__main__":
    sys.exit(main())
