#!/usr/bin/env python3
"""scripts/crash-test-ndi-selftest.py: crash-test-ndi.py on stand-in senders
and synthetic run directories (review r1 B2, r2 B1-B2; D-069 f as amended).
Standard library only; run by scripts/ci-local.sh. Any host.

Sender checks: a live sender whose log keeps growing is valid; dead, stalled
(newest frame 7.5 s old) and not growing are invalid; two healthy checks
less than a second apart are not a stall; a check that cannot write its
record exits non-zero (the runner's sticky flag) and its run is INCOMPLETE.

finalise: INCOMPLETE with the runner's flag, with no record, with a failed
row, or with a record that holds only a prefix (no passed end-of-case check
for a case of the manifest); a fully checked run keeps its verdict; a file
run is left alone.

Requested trace (second amendment f): missing, empty, header-only and short
traces are unavailable, never clean, the case named; a run without --trace
is clean with the sink gaps said not measured.

Core-targeted cases (third amendment f): judged outside each round's
window [t_event, t_ref + 500 ms]; one fault run per window is clean, a
frame outside the windows or a run starting 600 ms after t_ref is not, two
runs in a window are listed as such, no rounds-raw.csv or (vcore-kill) no
frames.csv is unavailable, a case not targeting the core keeps the
whole-span rule, a sink gap overlapping a window is the fault's own and
only its parts before t_event and past the window's end count, each when
over 50 ms (fourth amendment).

Receive side: a sender that stopped and resumed between two clean checks
leaves no-signal and repeated frames in the case: NOT clean, while the
checks stay valid; a clean case is clean; with a trace, a sink gap over
50 ms is NOT clean.
"""
import csv
import json
import os
import stat
import subprocess
import sys
import tempfile
import time

HERE = os.path.dirname(os.path.abspath(__file__))
TOOL = os.environ.get("CRASH_TEST_NDI", os.path.join(HERE, "crash-test-ndi.py"))
P = 1001 * 1_000_000_000 // 60000
failures = 0


def check(cond, what):
    global failures
    if cond:
        print(f"crash-test-ndi-selftest: ok: {what}")
    else:
        failures += 1
        print(f"crash-test-ndi-selftest: FAIL: {what}")


def tool(*args):
    p = subprocess.run([sys.executable, TOOL, *args], capture_output=True, text=True)
    return p.returncode, p.stdout + p.stderr


def write_log(path, frames, newest_age_s):
    now = time.time_ns()
    with open(path, "w") as f:
        f.write("n,send_ns\n")
        for n in range(frames):
            f.write(f"{n},{now - int(newest_age_s * 1e9) - (frames - 1 - n) * P}\n")


def run_dir(d, kind, cases=("idle",), summary_last="PASS: all 3 rounds", trace=False, targets=None, rounds=1, holds=None):
    """`holds`: the manifest's case_holds_ms; None writes what crash-test.sh
    does (0 for vcore-kill, 1000 for vcore-stop, for a core-targeted case),
    False none."""
    os.makedirs(d, exist_ok=True)
    m = {"cases": list(cases), "rounds": rounds, "attempt": "x", "input_kind": kind, "input_trace": trace}
    if targets is not None:
        m["case_targets"] = targets
    if holds is None:
        holds = {c: 0 if c == "vcore-kill" else 1000 for c, t in (targets or {}).items() if t == "core"}
    if holds is not False:
        m["case_holds_ms"] = holds
    with open(os.path.join(d, "manifest.json"), "w") as f:
        json.dump(m, f)
    with open(os.path.join(d, "summary.txt"), "w") as f:
        f.write("T-CRASH on NDI input\ninput_kind = ndi\nidle  1  0\n" + summary_last + "\n")


def record(d, labels):
    with open(os.path.join(d, "ndi-source.csv"), "w", newline="") as f:
        w = csv.writer(f)
        w.writerow(["realtime_s", "label", "pid", "alive", "rows", "newest_age_s", "grew", "ok", "why"])
        for k, (label, ok) in enumerate(labels):
            w.writerow([str(k), label, "9", "1", str(100 * (k + 1)), "0.04", "1", "1" if ok else "0", "" if ok else "stalled"])


def case_dir(run, name, signals=None, repeated=0, dropped=0, no_signal=0, trace_gap_ms=None, trace_frames=610,
             frame_of=None, n=600, summary_extra=None):
    """A case's report: `n` frames at D = 3 (realtime: frame k at tick k + 3,
    as the core records every tick), `signals` = {index: code}, `frame_of`
    = {index: the frame that tick presented instead}; summary.json with the
    given counters and what report.rs writes beside them (mode,
    handoff_ticks, frames_in; `summary_extra` overrides, None removes);
    with `trace_gap_ms` an input trace of sink records every period from
    the case's start for `trace_frames` periods, one gap of that length at
    300."""
    cdir = os.path.join(run, "cases", name)
    os.makedirs(os.path.join(cdir, "report"), exist_ok=True)
    t0 = 10_000_000_000
    with open(os.path.join(cdir, "report", "frames.csv"), "w") as f:
        f.write("frame,tick,captured_at,layer_deadline,layer_result,mix_start,mix_end,tick_ideal,tick_actual,present_end,flags,signal\n")
        for k in range(n):
            sig = (signals or {}).get(k, 0)
            f.write(f"{(frame_of or {}).get(k, k)},{k + 3},0,0,0,0,0,{t0 + (k + 3) * P},0,0,{4 if sig else 0},{sig}\n")
    sj = {"mode": "realtime", "handoff_ticks": 3, "frames_in": n,
          "repeated": repeated, "dropped": dropped, "counters": {"input_no_signal": no_signal}}
    for k, v in (summary_extra or {}).items():
        if v is None:
            sj.pop(k, None)
        else:
            sj[k] = v
    with open(os.path.join(cdir, "report", "summary.json"), "w") as f:
        json.dump(sj, f)
    if trace_gap_ms is not None:
        with open(os.path.join(cdir, "input-trace.csv"), "w") as f:
            f.write("# notele input trace (D-069); pid 1\n")
            f.write("mono_ns,tid,point,seq,a,b,state,minflt,majflt,utime,stime,cpu_ns,wait_ns,slices,text,stream\n")
            t, k = t0, 0
            while t < t0 + trace_frames * P:
                f.write(f"{t},5,sink,{k},{t},1,,,,,,,,,,\n")
                k += 1
                t += P if not (t0 + 300 * P <= t < t0 + 301 * P) else trace_gap_ms * 1_000_000
    return cdir


T0 = 10_000_000_000  # case_dir's first frames.csv tick is T0 + 3 periods


RAW_HEAD = ("case,round,t_event_ns,t_ref_ns,target_pid,render_pid,control_pid,core_pid_before,"
            "core_nrestarts_before,core_pid_after,core_nrestarts_after,recovered,attempt,note")


def rounds_raw(cdir, windows, name=None, edit=None):
    """rounds-raw.csv with one row per (t_event_ns, t_ref_ns), as
    crash-test.sh writes it for case `name` (the case directory's name) and
    attempt x; `edit` changes the rows (a list of dicts) first."""
    name = name or os.path.basename(os.path.normpath(cdir))
    rows = [dict(zip(RAW_HEAD.split(","), [name, str(k), str(ev), str(ref), "11", "12", "13", "11", "0", "11", "0", "1", "x", ""]))
            for k, (ev, ref) in enumerate(windows, 1)]
    if edit:
        rows = edit(rows)
    with open(os.path.join(cdir, "rounds-raw.csv"), "w") as f:
        f.write(RAW_HEAD + "\n")
        for r in rows:
            f.write(",".join(r[k] for k in RAW_HEAD.split(",")) + "\n")


def stop_rounds(n=3):
    """vcore-stop as on the box: SIGSTOP at t_event, SIGCONT 1 s later
    (t_ref); per round the frames.csv indices of one 61-frame run that
    starts 3 ticks (~50 ms) after the event: 59 missing (3), 2 no-signal
    (1)."""
    windows, sig = [], {}
    for r in range(n):
        first = 100 + 150 * r
        ev = T0 + (first + 3) * P - 50_000_000
        windows.append((ev, ev + 1_000_000_000))
        for k in range(first, first + 61):
            sig[k] = 3 if k < first + 59 else 1
    return windows, sig


def main():
    with tempfile.TemporaryDirectory() as d:
        sender = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(60)"])
        log = os.path.join(d, "send.csv")
        rec = os.path.join(d, "ndi-source.csv")
        try:
            write_log(log, 100, 0.05)
            rc, out = tool("check", "--pid", str(sender.pid), "--log", log, "--record", rec, "--label", "bring-up")
            check(rc == 0 and "ok" in out, f"a live sender with a fresh log is valid ({rc}: {out.strip()})")
            rc, out = tool("check", "--pid", str(sender.pid), "--log", log, "--record", rec, "--label", "at once")
            check(rc == 0, f"two healthy checks within a second are not a stall ({rc}: {out.strip()})")
            time.sleep(1.1)
            write_log(log, 160, 0.05)
            rc, out = tool("check", "--pid", str(sender.pid), "--log", log, "--record", rec, "--label", "round 1")
            check(rc == 0, f"... and again once its log grew ({rc})")
            time.sleep(1.1)
            rc, out = tool("check", "--pid", str(sender.pid), "--log", log, "--record", rec, "--label", "round 2")
            check(rc == 1 and "did not grow" in out, f"a log that stopped growing is invalid ({rc}: {out.strip()})")
            write_log(log, 200, 7.5)
            rc, out = tool("check", "--pid", str(sender.pid), "--log", log, "--record", rec, "--label", "round 3")
            check(rc == 1 and "stalled" in out, f"a newest frame 7.5 s old is a stalled sender ({rc}: {out.strip()})")
            # A check that cannot write its record (review r2 B1).
            os.chmod(rec, stat.S_IRUSR)
            write_log(log, 260, 0.05)
            rc, out = tool("check", "--pid", str(sender.pid), "--log", log, "--record", rec, "--label", "case idle: end")
            os.chmod(rec, stat.S_IRUSR | stat.S_IWUSR)
            check(rc not in (0, 1) and "could not be recorded" in out,
                  f"a check that cannot write its record exits non-zero, not as a recorded failure ({rc}: {out.strip()[:90]})")
        finally:
            sender.kill()
            sender.wait()
        rc, out = tool("check", "--pid", str(sender.pid), "--log", log, "--record", rec, "--label", "end")
        check(rc == 1 and "not running" in out, f"a sender that exited is invalid ({rc}: {out.strip()})")

        # finalise: the write failure is INCOMPLETE through the runner's flag,
        # and through the missing end-of-case row as well.
        wf = os.path.join(d, "write-failed")
        run_dir(wf, "ndi")
        record(wf, [("case idle: bring-up", True)])
        case_dir(wf, "idle")
        rc, out = tool("finalise", wf, "--runner-failed", "1")
        last = open(os.path.join(wf, "summary.txt")).read().strip().splitlines()[-1]
        check(rc == 1 and last.startswith("INCOMPLETE") and "runner saw a sender check fail" in last,
              f"finalise: the runner's sticky flag -> INCOMPLETE ({rc}: {last[:100]})")
        # Prefix only: a passing bring-up, no end-of-case check (review r2 B1).
        pre = os.path.join(d, "prefix")
        run_dir(pre, "ndi", cases=("idle", "control-kill"))
        record(pre, [("case idle: bring-up", True), ("case idle: end", True), ("case control-kill: bring-up", True)])
        case_dir(pre, "idle")
        case_dir(pre, "control-kill")
        rc, out = tool("finalise", pre)
        last = open(os.path.join(pre, "summary.txt")).read().strip().splitlines()[-1]
        check(rc == 1 and last.startswith("INCOMPLETE") and "control-kill" in last,
              f"finalise: a prefix-only record (no end-of-case check for control-kill) -> INCOMPLETE ({rc}: {last[:110]})")
        # A failed row; no record at all.
        bad = os.path.join(d, "bad")
        run_dir(bad, "ndi")
        record(bad, [("case idle: bring-up", True), ("case idle: before round 1", False), ("case idle: end", True)])
        case_dir(bad, "idle")
        rc, out = tool("finalise", bad)
        text = open(os.path.join(bad, "summary.txt")).read()
        check(rc == 1 and text.strip().splitlines()[-1].startswith("INCOMPLETE") and "idle  1  0" in text and "PASS: all 3 rounds" in text,
              "finalise: a failed check -> INCOMPLETE as the last line, the rounds still listed")
        none = os.path.join(d, "none")
        run_dir(none, "ndi")
        case_dir(none, "idle")
        rc, out = tool("finalise", none)
        check(rc == 1 and open(os.path.join(none, "summary.txt")).read().strip().splitlines()[-1].startswith("INCOMPLETE"),
              "finalise: an NDI run with no sender check is INCOMPLETE")

        # Receive side: stopped and resumed between two clean checks.
        sr = os.path.join(d, "stop-resume")
        run_dir(sr, "ndi")
        record(sr, [("case idle: bring-up", True), ("case idle: 30 s into the window", True), ("case idle: end", True)])
        cdir = case_dir(sr, "idle", signals={k: 1 for k in range(200, 260)}, repeated=2, no_signal=60)
        rc, out = tool("signals", cdir)
        ev = json.load(open(os.path.join(cdir, "input-signal.json")))
        check(not ev["clean"] and ev["counts"] == {"no-signal": 60, "repeated": 2, "input_no_signal": 60},
              f"signals: a stop and resume between checks is NOT clean ({ev['counts']})")
        rc, out = tool("finalise", sr)
        lines = open(os.path.join(sr, "summary.txt")).read().strip().splitlines()
        check(rc == 0 and any(l.startswith("NDI receive evidence: NOT clean (idle: no-signal 60") for l in lines)
              and "PASS: all 3 rounds" in lines,
              f"finalise: NOT clean on the receive side, the checks valid, the verdict as reported ({rc}: {[l for l in lines if 'receive' in l]})")
        # A clean run.
        cl = os.path.join(d, "clean")
        run_dir(cl, "ndi", trace=True)
        record(cl, [("case idle: bring-up", True), ("case idle: end", True)])
        cdir = case_dir(cl, "idle", trace_gap_ms=16)
        tool("signals", cdir)
        rc, out = tool("finalise", cl)
        lines = open(os.path.join(cl, "summary.txt")).read().strip().splitlines()
        check(rc == 0 and any(l.startswith("NDI receive evidence: clean") and "sink gap over 50 ms" in l for l in lines)
              and lines[-1].startswith("NDI source:"),
              f"a clean NDI run with a covering trace: clean, verdict kept ({rc}: {lines[-2:]})")
        # Second amendment (f), review r3 B2: a requested trace must be there
        # and cover the case's span. Missing, empty, header-only and short
        # traces are unavailable, never clean, and the line names the case.
        head = "mono_ns,tid,point,seq,a,b,state,minflt,majflt,utime,stime,cpu_ns,wait_ns,slices,text,stream\n"
        for label, body in (("missing", None), ("empty", ""), ("header-only", head), ("short", "short")):
            r = os.path.join(d, f"trace-{label}")
            run_dir(r, "ndi", trace=True)
            record(r, [("case idle: bring-up", True), ("case idle: end", True)])
            cdir = case_dir(r, "idle", trace_gap_ms=16, trace_frames=300) if body == "short" else case_dir(r, "idle")
            if body not in (None, "short"):
                with open(os.path.join(cdir, "input-trace.csv"), "w") as f:
                    f.write(body)
            tool("signals", cdir)
            ev = json.load(open(os.path.join(cdir, "input-signal.json")))
            rc, out = tool("finalise", r)
            line = [l for l in open(os.path.join(r, "summary.txt")).read().splitlines() if l.startswith("NDI receive evidence")]
            check(not ev["clean"] and ev.get("sink") == "unavailable"
                  and line and line[0].startswith("NDI receive evidence: unavailable") and "idle" in line[0],
                  f"requested trace {label}: unavailable, not clean, case named ({ev.get('sink')}, {line})")
        # Without --trace, the clean line says sink gaps were not measured.
        nt = os.path.join(d, "no-trace")
        run_dir(nt, "ndi", trace=False)
        record(nt, [("case idle: bring-up", True), ("case idle: end", True)])
        tool("signals", case_dir(nt, "idle"))
        tool("finalise", nt)
        line = [l for l in open(os.path.join(nt, "summary.txt")).read().splitlines() if l.startswith("NDI receive evidence")]
        check(line and line[0].startswith("NDI receive evidence: clean") and "sink gaps not measured" in line[0],
              f"no --trace: clean, sink gaps said not measured ({line})")

        # A 120 ms sink gap that straddles a core restart inside the span
        # (review r3, exploratory): counted, so NOT clean.
        rs = os.path.join(d, "restart-gap")
        run_dir(rs, "ndi", trace=True)
        cdir = case_dir(rs, "idle")
        t0 = 10_000_000_000
        head = "mono_ns,tid,point,seq,a,b,state,minflt,majflt,utime,stime,cpu_ns,wait_ns,slices,text,stream\n"
        with open(os.path.join(cdir, "input-trace.csv"), "w") as f:
            f.write("# notele input trace (D-069); pid 1\n" + head)
            for k in range(300):
                f.write(f"{t0 + k * P},5,sink,{k},0,1,,,,,,,,,,\n")
            f.write("# notele input trace (D-069); pid 2\n" + head)
            for k in range(320):
                f.write(f"{t0 + 299 * P + 120_000_000 + k * P},6,sink,{k},0,1,,,,,,,,,,\n")
        tool("signals", cdir)
        ev = json.load(open(os.path.join(cdir, "input-signal.json")))
        check(not ev["clean"] and ev.get("sink_gaps_over_50ms") == 1,
              f"a 120 ms sink gap across a core restart is counted ({ev.get('sink')}, {ev.get('sink_gaps_over_50ms')})")

        # A sink gap over 50 ms in a covering trace.
        gp = os.path.join(d, "gap")
        run_dir(gp, "ndi", trace=True)
        cdir = case_dir(gp, "idle", trace_gap_ms=120)
        tool("signals", cdir)
        ev = json.load(open(os.path.join(cdir, "input-signal.json")))
        check(not ev["clean"] and ev["counts"].get("sink_gaps_over_50ms") == 1,
              f"signals: a 120 ms sink gap is NOT clean ({ev['counts']})")
        # Fifth amendment (f), review r4 B3: sink coverage is judged with its
        # bracketing records, gaps clipped to the span. The reviewer's three:
        # no sink record inside the span (one 1 s before, one 1 s after) is
        # unavailable; a 300 ms gap across the span's start (200 ms inside)
        # and one across its end are NOT clean.
        f0, f1 = T0 + 3 * P, T0 + 602 * P
        for label, ts, want in (
            ("no-in-span", [f0 - 1_000_000_000, f1 + 1_000_000_000], "unavailable"),
            ("prefix-gap", [f0 - 100_000_000] + list(range(f0 + 200_000_000, f1 + P, P)), "NOT clean"),
            ("suffix-gap", list(range(f0, f1 - 200_000_000, P)) + [f1 + 100_000_000], "NOT clean"),
        ):
            r = os.path.join(d, f"edge-{label}")
            run_dir(r, "ndi", trace=True)
            record(r, [("case idle: bring-up", True), ("case idle: end", True)])
            cdir = case_dir(r, "idle")
            with open(os.path.join(cdir, "input-trace.csv"), "w") as f:
                f.write("# notele input trace (D-069); pid 1\n" + head)
                for k, t in enumerate(ts):
                    f.write(f"{t},5,sink,{k},0,1,,,,,,,,,,\n")
            tool("signals", cdir)
            ev = json.load(open(os.path.join(cdir, "input-signal.json")))
            tool("finalise", r)
            line = next((l for l in open(os.path.join(r, "summary.txt")).read().splitlines() if l.startswith("NDI receive evidence")), "")
            check(ev.get("status") == want and line.startswith(f"NDI receive evidence: {want}")
                  and (want != "NOT clean" or ev.get("sink_gaps_over_50ms") == 1),
                  f"sink edge {label}: {want} ({ev.get('status')}, {ev.get('sink')}, {ev.get('sink_gaps_over_50ms')}, {ev.get('sink_unavailable')})")

        # Third amendment (f): a case whose target is the core is judged
        # outside its fault windows [t_event, t_ref + 500 ms].
        def core_case(label, extra=None, raw=True, frames=True, trace=None, target="core", name="vcore-stop", lead_ms=0,
                      edit=None, holds=None, frame_of=None, summary_extra=None, repeated=4):
            """`trace`: per window, the length of a sink gap whose last record
            before it lands `lead_ms` before the window's t_event (0: within
            the first period after it). `edit` changes rounds-raw.csv's rows,
            `holds` the manifest's case_holds_ms (run_dir)."""
            r = os.path.join(d, f"core-{label}")
            run_dir(r, "ndi", cases=(name,), trace=trace is not None, targets={name: target}, rounds=3, holds=holds)
            record(r, [(f"case {name}: bring-up", True), (f"case {name}: end", True)])
            windows, sig = stop_rounds()
            if name == "vcore-kill":
                windows = [(e, e) for e, _ in windows]  # crash-test.sh: t_ref = t_event
            sig.update(extra or {})
            cdir = case_dir(r, name, signals=sig, no_signal=6, repeated=repeated, frame_of=frame_of, summary_extra=summary_extra)
            if raw:
                rounds_raw(cdir, windows, edit=edit)
            if not frames:
                os.remove(os.path.join(cdir, "report", "frames.csv"))
            if trace is not None:
                with open(os.path.join(cdir, "input-trace.csv"), "w") as f:
                    f.write("# notele input trace (D-069); pid 1\n" + head)
                    t, k = T0, 0
                    lead = lead_ms * 1_000_000
                    todo = list(zip(windows, trace))
                    while t < T0 + 610 * P:
                        if lead and todo and t + P > todo[0][0][0] - lead:
                            # The last record before the gap, exactly lead_ms
                            # before t_event (as a stamp taken just before the
                            # signal leaves it).
                            t = todo[0][0][0] - lead
                            f.write(f"{t},5,sink,{k},0,1,,,,,,,,,,\n")
                            k += 1
                            t += todo.pop(0)[1]
                            continue
                        f.write(f"{t},5,sink,{k},0,1,,,,,,,,,,\n")
                        k += 1
                        hole = None if lead else next((h for (w0, _w1), h in zip(windows, trace) if w0 <= t < w0 + P), None)
                        t += hole if hole else P
            tool("signals", cdir)
            ev = json.load(open(os.path.join(cdir, "input-signal.json")))
            rc, out = tool("finalise", r)
            line = next((l for l in open(os.path.join(r, "summary.txt")).read().splitlines() if l.startswith("NDI receive evidence")), "")
            txt = open(os.path.join(cdir, "input-signal.txt")).read()
            return ev, line, txt
        ev, line, txt = core_case("one-run-per-window")
        check(ev.get("status") == "clean" and line.startswith("NDI receive evidence: clean") and "vcore-stop" in line,
              f"vcore-stop, one run per window: clean, the summary says it was judged outside its windows ({ev.get('status')}, {line[:140]})")
        check("round 1:" in txt and "61 frames" in txt and "codes missing, no-signal" in txt,
              f"vcore-stop: each round's fault run listed with its length and codes ({txt.splitlines()[1:2]})")
        ev, line, txt = core_case("outside", extra={50: 1})
        check(ev.get("status") == "NOT clean" and line.startswith("NDI receive evidence: NOT clean"),
              f"vcore-stop plus one non-valid frame outside every window: NOT clean ({ev.get('status')})")
        late = 100 + 150 * 1 + 3 + 60 + 36  # starts about 600 ms after round 2's t_ref
        ev, line, txt = core_case("late-run", extra={late: 1, late + 1: 1})
        check(ev.get("status") == "NOT clean", f"a run starting 600 ms after t_ref: NOT clean ({ev.get('status')}, {ev.get('counts')})")
        ev, line, txt = core_case("two-runs", extra={100 + 61 + 5: 1})
        check(ev.get("status") == "clean" and "2 separate non-valid runs" in txt,
              f"a window with two separate runs: listed as such ({[l for l in txt.splitlines() if 'separate' in l][:1]})")
        ev, line, txt = core_case("no-rounds-raw", raw=False)
        check(ev.get("status") == "unavailable" and "rounds-raw.csv" in line,
              f"vcore-stop without rounds-raw.csv: unavailable ({ev.get('status')}, {line[:120]})")
        ev, line, txt = core_case("kill-no-frames", frames=False, name="vcore-kill")
        check(ev.get("status") == "unavailable" and "vcore-kill: no frames.csv" in line,
              f"vcore-kill without frames.csv: unavailable, the summary says so ({ev.get('status')}, {line[:120]})")
        ev, line, txt = core_case("not-core", target="control", name="control-kill")
        check(ev.get("status") == "NOT clean", f"a case not targeting the core keeps the whole-span rule ({ev.get('status')})")
        # A sink gap that begins in a window: the fault's own; its overrun
        # past the window's end counts as a gap when over 50 ms.
        ev, line, txt = core_case("gap-in-window", trace=[1_200_000_000, 1_200_000_000, 1_200_000_000])
        check(ev.get("status") == "clean" and "sink gap 1200.0 ms" in txt,
              f"a sink gap inside its window (to 1.2 s, the window is 1.5 s): the fault's own, clean ({ev.get('status')}, {ev.get('counts')})")
        ev, line, txt = core_case("gap-overrun", trace=[1_200_000_000, 1_620_000_000, 1_200_000_000])
        check(ev.get("status") == "NOT clean" and ev.get("counts", {}).get("sink_gaps_over_50ms") == 1,
              f"a sink gap overrunning its window's end by over 50 ms: one gap ({ev.get('status')}, {ev.get('counts')})")

        # Fourth amendment (f): a sink gap that overlaps a window is the
        # round's own; only its part before t_event and after the window's
        # end count, each when over 50 ms. Its last record 16 ms before
        # t_event (the box's case) and 1.01 s long: clean, listed with a
        # negative start offset; 60 ms before t_event: one gap, NOT clean.
        ev, line, txt = core_case("gap-before-event", trace=[1_010_000_000] * 3, lead_ms=16)
        check(ev.get("status") == "clean" and "sink gap 1010.0 ms from -16.0 ms" in txt,
              f"a sink gap starting 16 ms before t_event: the fault's own, clean ({ev.get('status')}, {ev.get('counts')}, {[l for l in txt.splitlines() if 'sink gap' in l][:1]})")
        ev, line, txt = core_case("gap-60-before", trace=[1_010_000_000, 1_010_000_000, 1_010_000_000], lead_ms=60)
        check(ev.get("status") == "NOT clean" and ev.get("counts", {}).get("sink_gaps_over_50ms") == 3,
              f"a sink gap starting 60 ms before t_event in each of 3 rounds: 3 gaps, NOT clean ({ev.get('status')}, {ev.get('counts')})")

        # Fifth amendment (f), review r4 B1: a run that begins inside a
        # window owns only the window; its frames past the window's end
        # count. The reviewer's case: round 1's run carried on to 141 frames.
        windows, _ = stop_rounds()
        end = windows[0][1] + 500_000_000
        tail = sum(1 for k in range(100, 241) if T0 + (k + 3) * P > end)
        ev, line, txt = core_case("tail-overrun", extra={k: 3 for k in range(161, 241)})
        check(ev.get("status") == "NOT clean" and ev.get("non_valid") == {"missing": tail} and tail > 50
              and f"{tail} past the window's end, counted" in txt,
              f"a run beginning in its window and running {tail} frames past its end: those counted, NOT clean "
              f"({ev.get('status')}, {ev.get('non_valid')}, {[l for l in txt.splitlines() if 'round 1' in l][:1]})")

        # Fifth amendment (f), review r4 B4: repeats and drops are judged per
        # tick outside the windows, by report.rs's definitions (a tick whose
        # frame is not tick - D repeats; an input frame no tick presented is
        # dropped, placed at tick frame + D). The reviewer's case: tick 53
        # (frames.csv index 50, well before round 1) presents frame 49.
        ev, line, txt = core_case("repeat-drop-before-fault", frame_of={50: 49}, repeated=1)
        check(ev.get("status") == "NOT clean"
              and ev.get("counts", {}).get("repeated_outside_windows") == 1 and ev.get("counts", {}).get("dropped_outside_windows") == 1,
              f"a repeat and a drop before the fault: NOT clean ({ev.get('status')}, {ev.get('counts')})")
        # Inside round 1's window (index 130, tick 133): the fault's own.
        ev, line, txt = core_case("repeat-in-window", frame_of={130: 129}, repeated=1)
        check(ev.get("status") == "clean" and "1 repeated, 1 dropped" in txt,
              f"a repeat and its drop inside a window: listed with the round, clean ({ev.get('status')}, {ev.get('counts')}, "
              f"{[l for l in txt.splitlines() if 'round 1' in l][:1]})")
        # The same frames in a case not targeting the core: its summary.json
        # counters are judged as before.
        ev, line, txt = core_case("repeat-noncore", frame_of={130: 129}, repeated=1, target="control", name="control-kill")
        check(ev.get("status") == "NOT clean" and ev.get("counts", {}).get("repeated") == 1,
              f"the same repeat in a case not targeting the core: NOT clean by summary.json ({ev.get('status')}, {ev.get('counts')})")
        # Without what the definitions need: that part unavailable.
        ev, line, txt = core_case("no-handoff", summary_extra={"handoff_ticks": None})
        check(ev.get("status") == "unavailable" and "handoff_ticks" in ev.get("why", ""),
              f"summary.json without handoff_ticks: repeats and drops unavailable ({ev.get('status')}, {ev.get('why')})")
        # Shaped like the real vcore-stop case (D-069 third amendment's
        # 9cccf56 proof): 20 rounds 9 s apart, each one non-valid run of 59
        # to 61 missing frames (the 1017-1024 ms fault gap) then 2 to 16
        # no-signal while NDI re-syncs, its first frame 2 to 4 ticks after
        # t_event, every tick frame = tick - D, t_ref 1000 to 1018 ms after
        # t_event, the sink trace's last record 0.6 to 16 ms before each
        # t_event and its gap 1017 to 1024 ms: clean.
        rl = os.path.join(d, "core-real-shaped")
        run_dir(rl, "ndi", cases=("vcore-stop",), trace=True, targets={"vcore-stop": "core"}, rounds=20)
        record(rl, [("case vcore-stop: bring-up", True), ("case vcore-stop: end", True)])
        windows, sig, holes = [], {}, []
        for r in range(20):
            first = 300 + 540 * r
            ev_t = T0 + (first + 3) * P - (2 + r % 3) * P + 5_000_000
            windows.append((ev_t, ev_t + 1_000_000_000 + (r % 7) * 3_000_000))
            missing, ns_ = 59 + r % 3, 2 + r % 15
            for k in range(first, first + missing + ns_):
                sig[k] = 3 if k < first + missing else 1
            holes.append((ev_t - 600_000 - (r * 811_000) % 15_400_000, 1_017_000_000 + (r * 389_000) % 7_000_000))
        n = 300 + 540 * 20
        cdir = case_dir(rl, "vcore-stop", signals=sig, no_signal=sum(1 for v in sig.values() if v == 1), n=n)
        rounds_raw(cdir, windows)
        with open(os.path.join(cdir, "input-trace.csv"), "w") as f:
            f.write("# notele input trace (D-069); pid 1\n" + head)
            t, k = T0, 0
            todo = list(holes)
            while t < T0 + (n + 10) * P:
                if todo and t + P > todo[0][0]:
                    t = todo[0][0]
                    f.write(f"{t},5,sink,{k},0,1,,,,,,,,,,\n")
                    k += 1
                    t += todo.pop(0)[1]
                    continue
                f.write(f"{t},5,sink,{k},0,1,,,,,,,,,,\n")
                k += 1
                t += P
        tool("signals", cdir)
        rc, out = tool("finalise", rl)
        ev = json.load(open(os.path.join(cdir, "input-signal.json")))
        line = next((l for l in open(os.path.join(rl, "summary.txt")).read().splitlines() if l.startswith("NDI receive evidence")), "")
        check(ev.get("status") == "clean" and line.startswith("NDI receive evidence: clean") and len(ev.get("windows", [])) == 20
              and all(len(w["runs"]) == 1 and len(w["sink_gaps_ms"]) == 1 for w in ev["windows"]),
              f"real-shaped vcore-stop, 20 rounds: one run and one sink gap per window, clean ({ev.get('status')}, {ev.get('counts')}, {ev.get('why')})")

        # Fifth amendment (f): windows are validated and capped, never
        # stretched; any row failing makes the case unavailable, the reason
        # named. The reviewer's four (r4 B2) and a missing round, an attempt
        # mismatch, a foreign case's row and no programmed hold.
        def at(k, **kv):
            def edit(rows):
                rows[k].update({a: str(v) for a, v in kv.items()})
                return rows
            return edit
        windows, _ = stop_rounds()
        ev1 = windows[1][0]
        bad_rounds = (
            ("inflated-reference", at(1, t_ref_ns=ev1 + 30_000_000_000), "over its hold"),
            ("backwards-reference", at(1, t_ref_ns=ev1 - 200_000_000), "before its t_event"),
            ("duplicate-round", at(2, round=2), "rounds 1, 2, 2"),
            ("overlapping-rounds", at(1, t_event_ns=windows[0][0] + 1_200_000_000, t_ref_ns=windows[0][0] + 2_200_000_000),
             "reaches round 2's t_event"),
            ("missing-round", lambda rows: rows[:1] + rows[2:], "rounds 1, 3"),
            ("attempt-mismatch", at(0, attempt="y"), "attempt y"),
            ("foreign-case", at(2, case="vcore-kill"), "case vcore-kill"),
        )
        for label, edit, why in bad_rounds:
            ev, line, txt = core_case(label, edit=edit)
            check(ev.get("status") == "unavailable" and why in ev.get("why", "") and line.startswith("NDI receive evidence: unavailable"),
                  f"rounds-raw.csv {label}: unavailable, the reason named ({ev.get('status')}, {ev.get('why')})")
        ev, line, txt = core_case("no-holds", holds=False)
        check(ev.get("status") == "unavailable" and "case_holds_ms" in ev.get("why", ""),
              f"no case_holds_ms in the manifest: unavailable ({ev.get('status')}, {ev.get('why')})")
        ev, line, txt = core_case("kill-hold", name="vcore-kill", edit=at(0, t_ref_ns=windows[0][0] + 600_000_000))
        check(ev.get("status") == "unavailable" and "over its hold 0 ms" in ev.get("why", ""),
              f"vcore-kill (hold 0) with t_ref 600 ms after t_event: unavailable ({ev.get('status')}, {ev.get('why')})")

        # A file run is left alone.
        filed = os.path.join(d, "file")
        run_dir(filed, "file")
        before = open(os.path.join(filed, "summary.txt")).read()
        rc, out = tool("finalise", filed)
        check(rc == 0 and open(os.path.join(filed, "summary.txt")).read() == before, "finalise: a file run is left alone")
    print(f"crash-test-ndi-selftest: {'PASS' if failures == 0 else f'FAIL ({failures})'}")
    return 0 if failures == 0 else 1


if __name__ == "__main__":
    sys.exit(main())
