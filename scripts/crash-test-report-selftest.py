#!/usr/bin/env python3
"""scripts/crash-test-report-selftest.py: proves scripts/crash-test-report.py
(the T-CRASH analysis, D-068 j) on synthetic runs written to disk and read
back through its own parsers. Python standard library only.

The negative cases are the cross-vendor review's probes (round 3, F3 to F6
and F8), each asserting the now-correct result: evidence that does not cover
a window is `incomplete` (a failure), graphics back needs the core to have
used a fully shown layer, a control case may not lose a single frame, a
frozen supervisor's graphics must stay on air until the watchdog's kill, and
a run that does not hold the manifest's rounds is INCOMPLETE. The positive
cases show the same analysis passes what should pass.

CRASH_REPORT=<path> tests another copy of the report (the RED run against
an older commit). Exit 0 when every case gives the expected result, 1
otherwise.
"""

import contextlib
import csv
import importlib.util
import io
import json
import os
import pathlib
import shutil
import sys
import tempfile

sys.dont_write_bytecode = True
HERE = pathlib.Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location(
    "crash_report", os.environ.get("CRASH_REPORT", str(HERE / "crash-test-report.py"))
)
m = importlib.util.module_from_spec(spec)
spec.loader.exec_module(m)

P = m.PERIOD_NS
S = 1_000_000_000
T0 = 100 * S
CORE, RUN = 100, 77
ATTEMPT = "20261229T000000Z-selftest01"
FAILS = []


def check(what, ok, detail=""):
    print(f"crash-test-report-selftest: {'ok' if ok else 'FAILED'}: {what}{'' if ok else ': ' + str(detail)}")
    if not ok:
        FAILS.append(what)


def t_of(k):
    return T0 + k * P


class Run:
    """A synthetic case: per frame k, whether the render (pid `pid(k)`, None
    = no render) committed it by its deadline and fully shown."""

    def __init__(self, n, pid, committed, full, core_rows=True, frames=True, beat_every=6, vid_until=None, ren_until=None):
        self.n, self.pid, self.committed, self.full = n, pid, committed, full
        self.core_rows, self.frames, self.beat_every = core_rows, frames, beat_every
        self.vid_until = n if vid_until is None else vid_until
        self.ren_until = n if ren_until is None else ren_until

    def write(self, cdir, name, raws, journal_kills=(), complete=True):
        os.makedirs(os.path.join(cdir, "report"), exist_ok=True)
        head = ["mono_ns", "role", "pid", "run", "state", "count", "last_frame", "at"] + [f"c{k}" for k in range(16)]
        with open(os.path.join(cdir, "sample.csv"), "w", newline="") as f:
            w = csv.writer(f)
            w.writerow(head)
            counts = {}
            for k in range(self.n):
                t = t_of(k)
                if self.core_rows and k < self.vid_until:
                    c = [0] * 16
                    c[m.V_OUTPUT] = k + 1
                    w.writerow([t, "vid", CORE, RUN, 2, k + 1, k, t] + c)
                p = self.pid(k)
                if p is None:
                    continue
                st = counts.setdefault(p, {"c": 0, "f": 0, "last": None, "lastfull": None, "beats": 0})
                if self.committed(k):
                    st["c"] += 1
                    st["last"] = k
                    if self.full(k):
                        st["f"] += 1
                        st["lastfull"] = k
                if k % self.beat_every == 0 and k < self.ren_until:
                    st["beats"] += 1
                    c = [0] * 16
                    c[m.R_COMMITTED] = st["c"]
                    c[m.R_FULL] = st["f"]
                    c[m.R_LAST_FULL] = 0 if st["lastfull"] is None else st["lastfull"] + 1
                    last = "" if st["last"] is None else st["last"]
                    w.writerow([t + 1, "ren", p, RUN, 0, st["beats"], last, t + 1] + c)
        if self.frames:
            with open(os.path.join(cdir, "report", "frames.csv"), "w", newline="") as f:
                w = csv.writer(f)
                w.writerow("frame,tick,captured_at,layer_deadline,layer_result,mix_start,mix_end,tick_ideal,tick_actual,present_end,flags,signal".split(","))
                for k in range(self.n):
                    t = t_of(k)
                    used = self.pid(k) is not None and self.committed(k)
                    w.writerow([k, k + 3, t, t, 0 if used else 2, t, t, t, t, t, 0, 0])
        with open(os.path.join(cdir, "rounds-raw.csv"), "w", newline="") as f:
            cols = ["case", "round", "t_event_ns", "t_ref_ns", "target_pid", "render_pid", "control_pid",
                    "core_pid_before", "core_nrestarts_before", "core_pid_after", "core_nrestarts_after", "recovered", "attempt", "note"]
            w = csv.DictWriter(f, fieldnames=cols)
            w.writeheader()
            for r in raws:
                w.writerow({"case": name, "target_pid": "", "control_pid": "300", "core_pid_before": CORE, "core_nrestarts_before": 0,
                            "core_pid_after": CORE, "core_nrestarts_after": 0, "recovered": 1, "attempt": ATTEMPT, "note": "", **r})
        with open(os.path.join(cdir, "journal.json"), "w") as f:
            for k in journal_kills:
                f.write(json.dumps({"MESSAGE": "notele-supervisor.service: Watchdog timeout (limit 3s)!", "USER_UNIT": "notele-supervisor.service",
                                    "__MONOTONIC_TIMESTAMP": str(k // 1000)}) + "\n")
        if complete:
            with open(os.path.join(cdir, "complete"), "w") as f:
                f.write(f"done {ATTEMPT}\n")


def run_dir(tmp, tag, cases, rounds, manifest=True):
    d = os.path.join(tmp, tag)
    os.makedirs(os.path.join(d, "cases"), exist_ok=True)
    if manifest:
        with open(os.path.join(d, "manifest.json"), "w") as f:
            json.dump({"cases": cases, "rounds": rounds, "attempt": ATTEMPT}, f)
    return d


def one_round(tmp, tag, name, run, raw, kills=()):
    d = run_dir(tmp, tag, [name], 1)
    cdir = os.path.join(d, "cases", name)
    run.write(cdir, name, [dict(raw, round=1)], kills)
    case = m.Case(cdir)
    return m.analyse_round(case, case.raw[0]), d


def main():
    tmp = tempfile.mkdtemp(prefix="crash-report-selftest.")
    try:
        ev_k = 600
        EV = t_of(ev_k)
        always = lambda k: True  # noqa: E731
        ren1 = lambda k: 200  # noqa: E731

        # F3: the sampler stopped shortly after the event and there is no
        # frames.csv: the window is not covered.
        r, _ = one_round(tmp, "f3", "control-kill",
                         Run(ev_k + 12, ren1, always, always, frames=False),
                         {"t_event_ns": EV, "t_ref_ns": EV, "render_pid": 200})
        check("F3 a truncated sampler is incomplete, not a pass", r["result"] == "incomplete", r)
        check("F3 the reason names the missing edge", "window's end" in r["why_failed"], r["why_failed"])

        # F3: a 200 ms hole in the core's rows inside the window.
        hole = Run(ev_k + 400, ren1, always, always, frames=False)
        orig = hole.write

        def write_with_hole(cdir, name, raws, kills=(), complete=True):
            orig(cdir, name, raws, kills, complete)
            p = os.path.join(cdir, "sample.csv")
            rows = list(csv.reader(open(p)))
            keep = [rows[0]] + [x for x in rows[1:] if not (x[1] == "vid" and t_of(ev_k + 60) < int(x[0]) < t_of(ev_k + 72))]
            with open(p, "w", newline="") as f:
                csv.writer(f).writerows(keep)

        hole.write = write_with_hole
        r, _ = one_round(tmp, "f3gap", "clean-restore", hole, {"t_event_ns": EV, "t_ref_ns": EV, "render_pid": 200})
        check("F3 a gap in the core's samples is incomplete", r["result"] == "incomplete" and "gap" in r["why_failed"], r)

        # F4: the core never used a layer; the new render reports fully shown
        # commits, but there is no frames.csv: graphics back cannot be shown.
        new_render = lambda k: 200 if k < ev_k else (201 if k >= ev_k + 30 else None)  # noqa: E731
        r, _ = one_round(tmp, "f4", "render-kill",
                         Run(ev_k + 400, new_render, always, always, frames=False),
                         {"t_event_ns": EV, "t_ref_ns": EV, "render_pid": 200})
        check("F4 no frames.csv: graphics back is incomplete", r["result"] == "incomplete" and "graphics not covered" in r["why_failed"], r)

        # F4: frames.csv present but the core used no layer at all.
        class NoUse(Run):
            def write(self, cdir, name, raws, kills=(), complete=True):
                Run.write(self, cdir, name, raws, kills, complete)
                p = os.path.join(cdir, "report", "frames.csv")
                rows = list(csv.reader(open(p)))
                for x in rows[1:]:
                    x[4] = "2"
                with open(p, "w", newline="") as f:
                    csv.writer(f).writerows(rows)

        r, _ = one_round(tmp, "f4nouse", "render-kill", NoUse(ev_k + 1200, new_render, always, always),
                         {"t_event_ns": EV, "t_ref_ns": EV, "render_pid": 200})
        check("F4 a core that never uses a layer never passes", r["result"] in ("fail", "incomplete"), r)

        # Positive: render kill, graphics back 1 s after the kill.
        back_k = ev_k + 60
        r, _ = one_round(tmp, "rk", "render-kill",
                         Run(ev_k + 1200, lambda k: 200 if k < ev_k else (201 if k >= ev_k + 20 else None), always, lambda k: k < ev_k or k >= back_k),
                         {"t_event_ns": EV, "t_ref_ns": EV, "render_pid": 200})
        check("a render kill with graphics back in about 1 s passes", r["result"] == "pass", r)
        check("its outage is about 1 s", r.get("outage_ms") is not None and 900 < r["outage_ms"] < 1150, r.get("outage_ms"))
        r, _ = one_round(tmp, "rk-slow", "render-kill",
                         Run(ev_k + 1200, lambda k: 200 if k < ev_k else (201 if k >= ev_k + 20 else None), always, lambda k: k < ev_k or k >= ev_k + 150),
                         {"t_event_ns": EV, "t_ref_ns": EV, "render_pid": 200})
        check("a 2.5 s outage fails", r["result"] == "fail" and "outage" in r["why_failed"], r)

        # F5: one clean output frame during a control kill.
        miss_k = ev_k + 90
        r, _ = one_round(tmp, "f5", "control-kill", Run(ev_k + 400, ren1, lambda k: k != miss_k, always),
                         {"t_event_ns": EV, "t_ref_ns": EV, "render_pid": 200})
        check("F5 one frame without graphics in a control case fails", r["result"] == "fail", r)
        check("F5 the failure names the frame", str(miss_k) in r["why_failed"], r["why_failed"])
        r, _ = one_round(tmp, "f5ok", "control-kill", Run(ev_k + 400, ren1, always, always),
                         {"t_event_ns": EV, "t_ref_ns": EV, "render_pid": 200})
        check("a control kill with every frame fully shown passes", r["result"] == "pass", r)

        # Round 4: a second of host memory pressure inside a round's window
        # is named beside it (sys/sys.csv).
        d = run_dir(tmp, "psi", ["control-kill"], 1)
        cdir = os.path.join(d, "cases", "control-kill")
        Run(ev_k + 400, ren1, lambda k: k != miss_k, always).write(cdir, "control-kill",
                                                                 [{"round": 1, "t_event_ns": EV, "t_ref_ns": EV, "render_pid": 200}])
        os.makedirs(os.path.join(d, "sys"))
        with open(os.path.join(d, "sys", "sys.csv"), "w") as f:
            f.write("mono_ns,mem_some_pct,mem_full_pct,io_some_pct,io_full_pct,pgscan_direct_s,pgsteal_direct_s,pgscan_kswapd_s,pgsteal_kswapd_s,mem_free_mb,cached_mb,read_mb_s,write_mb_s\n")
            for k in range(-3, 8):
                hot = 35.0 if k == 1 else 0.0
                f.write(f"{EV + k * S},{hot},0,0,0,400,300,0,0,500,27000,322,0\n")
        case = m.Case(cdir)
        r = m.analyse_round(case, case.raw[0])
        check("round 4: a pressure second in the window is counted", r.get("pressure_seconds") == 1 and "+1s:mem35" in r.get("pressure_detail", ""), r)
        check("round 4: and named beside the failure", "host memory/io pressure" in r["why_failed"], r["why_failed"])
        rc = m.analyse(d)
        text = open(os.path.join(d, "summary.txt")).read()
        check("round 4: the summary counts the run's pressure seconds", "1 with memory or io pressure above 10 %" in text, text[-500:])

        # Round 4: the idle case, one window whatever --rounds says, five
        # ring-miss frames in it, beside a second of io pressure.
        d = run_dir(tmp, "idle", ["idle"], 20)
        with open(os.path.join(d, "manifest.json"), "w") as f:
            json.dump({"cases": ["idle"], "rounds": 20, "attempt": ATTEMPT, "case_rounds": {"idle": 1}}, f)
        cdir = os.path.join(d, "cases", "idle")
        w0, w1 = t_of(100), t_of(1300)
        Run(1400, ren1, always, always).write(cdir, "idle", [{"round": 1, "t_event_ns": w0, "t_ref_ns": w1, "render_pid": 200}])
        p = os.path.join(cdir, "report", "frames.csv")
        rows = list(csv.reader(open(p)))
        for x in rows[1:]:
            if 700 <= int(x[0]) < 705:
                x[10] = str(m.FLAG_RING_MISS | 1)
        with open(p, "w", newline="") as f:
            csv.writer(f).writerows(rows)
        os.makedirs(os.path.join(d, "sys"))
        with open(os.path.join(d, "sys", "sys.csv"), "w") as f:
            f.write("mono_ns,mem_some_pct,mem_full_pct,io_some_pct,io_full_pct,pgscan_direct_s,pgsteal_direct_s,pgscan_kswapd_s,pgsteal_kswapd_s,mem_free_mb,cached_mb,read_mb_s,write_mb_s,disk_busy_pct,read_await_ms\n")
            for k in range(0, 25):
                t = T0 + k * S
                hot = 40.0 if t <= t_of(700) < t + S else 0.0
                f.write(f"{t},0,0,{hot},0,0,0,0,0,500,27000,322,0,{90.0 if hot else 60.0},{9.0 if hot else 1.5}\n")
        case = m.Case(cdir)
        r = m.analyse_round(case, case.raw[0])
        check("round 4: idle is reported, not gated", r["result"] == "reported", r)
        check("round 4: idle counts its output and ring-miss frames", r.get("idle_frames") == 1201 and r.get("ring_miss_frames") == 5 and r.get("missed_frames") == 5, r)
        check("round 4: idle counts its pressure seconds", r.get("pressure_seconds") == 1 and "io40" in r.get("pressure_detail", ""), r)
        rc = m.analyse(d)
        text = open(os.path.join(d, "summary.txt")).read()
        check("round 4: one idle window satisfies a 20-round manifest", rc == 0 and "INCOMPLETE" not in text, text[-800:])
        check("round 4: the summary gives the idle numbers", "1201 output frames, 5 ring-miss (black), 5 missed, 1 seconds of pressure" in text, text[-800:])
        check("round 4: the summary gives the disk's busy share and read await over the case",
              "disk busy % 60.0/60.0/90.0" in text and "read await ms 1.5/1.5/9.0" in text, text[-800:])
        check("round 4: and puts the ring-miss run beside the pressure", "5 in 1 runs, 1 of them within 1 s of a pressure second" in text and "io40" in text, text[-800:])

        # F6: a frozen supervisor. SIGSTOP at the event, the watchdog's kill
        # 2.8 s later (the journal), the graphics back 1.2 s after the kill.
        kill_k = ev_k + 168
        sup = lambda k: 200 if k < kill_k else (201 if k >= kill_k + 30 else None)  # noqa: E731
        r, _ = one_round(tmp, "f6", "supervisor-stop",
                         Run(ev_k + 1200, sup, always, lambda k: k < kill_k or k >= kill_k + 72),
                         {"t_event_ns": EV, "t_ref_ns": EV, "render_pid": 200}, kills=[t_of(kill_k)])
        check("F6 frozen supervisor: on air through the freeze, 1.2 s outage after the kill passes", r["result"] == "pass", r)
        check("F6 the watchdog kill comes from the journal", r.get("watchdog_source") == "journal" and abs(r["watchdog_kill_ms"] - 168 * P / 1e6) < 1, r)
        check("F6 event to outage start is reported", r.get("event_to_outage_ms") is not None and r["event_to_outage_ms"] > 2600, r.get("event_to_outage_ms"))
        early = lambda k: k < ev_k + 30 or k >= kill_k + 72  # noqa: E731
        r, _ = one_round(tmp, "f6early", "supervisor-stop", Run(ev_k + 1200, sup, always, early),
                         {"t_event_ns": EV, "t_ref_ns": EV, "render_pid": 200}, kills=[t_of(kill_k)])
        check("F6 graphics lost during the freeze fail", r["result"] == "fail" and "before the watchdog" in r["why_failed"], r)
        r, _ = one_round(tmp, "f6long", "supervisor-stop",
                         Run(ev_k + 1200, sup, always, lambda k: k < kill_k or k >= kill_k + 140),
                         {"t_event_ns": EV, "t_ref_ns": EV, "render_pid": 200}, kills=[t_of(kill_k)])
        check("F6 a 2.3 s outage after the kill fails", r["result"] == "fail" and "outage" in r["why_failed"], r)

        # Stop and start: the 5 s stop is intended; graphics count from the start.
        start_k = ev_k + 300
        ss = lambda k: 200 if k < ev_k + 5 else (201 if k >= start_k + 20 else None)  # noqa: E731
        r, _ = one_round(tmp, "ss", "systemctl-stop-start", Run(ev_k + 1200, ss, always, lambda k: k < ev_k + 5 or k >= start_k + 60),
                         {"t_event_ns": EV, "t_ref_ns": t_of(start_k), "render_pid": 200})
        check("stop and start: back 1 s after the start passes", r["result"] == "pass", r)

        # F8: an inventory-free partial run.
        d = os.path.join(tmp, "f8")
        os.makedirs(os.path.join(d, "cases", "control-kill"))
        Run(ev_k + 400, ren1, always, always).write(os.path.join(d, "cases", "control-kill"), "control-kill",
                                                   [{"round": 1, "t_event_ns": EV, "t_ref_ns": EV, "render_pid": 200}])
        rc = m.analyse(d)
        last = open(os.path.join(d, "summary.txt")).read().splitlines()[-1]
        check("F8 no manifest: INCOMPLETE, exit 4", rc == 4 and last.startswith("INCOMPLETE"), (rc, last))
        # A manifest asking for 3 rounds and 2 cases, one round present.
        d = run_dir(tmp, "f8m", ["control-kill", "render-kill"], 3)
        Run(ev_k + 400, ren1, always, always).write(os.path.join(d, "cases", "control-kill"), "control-kill",
                                                   [{"round": 1, "t_event_ns": EV, "t_ref_ns": EV, "render_pid": 200}])
        rc = m.analyse(d)
        text = open(os.path.join(d, "summary.txt")).read()
        check("F8 missing rounds and cases: INCOMPLETE", rc == 4 and "round 2 missing" in text and "render-kill: no case directory" in text, (rc, text[-400:]))
        # Duplicate rounds and an unclosed case.
        d = run_dir(tmp, "f8d", ["control-kill"], 1)
        Run(ev_k + 400, ren1, always, always).write(os.path.join(d, "cases", "control-kill"), "control-kill",
                                                   [{"round": 1, "t_event_ns": EV, "t_ref_ns": EV, "render_pid": 200}] * 2, complete=False)
        rc = m.analyse(d)
        text = open(os.path.join(d, "summary.txt")).read()
        check("F8 a duplicate round and an unclosed case: INCOMPLETE", rc in (1, 4) and rc != 0 and "recorded 2 times" in text and "never closed" in text, (rc, text[-400:]))
        # The complete inventory passes.
        d = run_dir(tmp, "f8ok", ["control-kill"], 1)
        Run(ev_k + 400, ren1, always, always).write(os.path.join(d, "cases", "control-kill"), "control-kill",
                                                   [{"round": 1, "t_event_ns": EV, "t_ref_ns": EV, "render_pid": 200}])
        rc = m.analyse(d)
        check("F8 the full inventory passes", rc == 0, open(os.path.join(d, "summary.txt")).read()[-300:])
        # A run made before manifest.json existed: rebuilt from the log, flagged.
        d = run_dir(tmp, "f8log", [], 0, manifest=False)
        with open(os.path.join(d, "crash-test.log"), "w") as f:
            f.write("03:00:00 crash-test: run 20261229T030000Z, b46d97c0388d, 1 rounds of: control-kill\n")
        cdir = os.path.join(d, "cases", "control-kill")
        Run(ev_k + 400, ren1, always, always).write(cdir, "control-kill",
                                                   [{"round": 1, "t_event_ns": EV, "t_ref_ns": EV, "render_pid": 200}], complete=False)
        with open(os.path.join(cdir, "case.txt"), "w") as f:
            f.write("control-kill 1 null 1\ntake_ready_s 15\n")
        rc = m.analyse(d)
        text = open(os.path.join(d, "summary.txt")).read()
        check("F8 an old run's manifest is rebuilt from crash-test.log and flagged", rc == 0 and "reconstructed from crash-test.log" in text, (rc, text[-400:]))

        # R5 (review r5): a lost first or last tick of the window is a
        # missed frame, not a shorter window; the core's own counters count.
        def edited(tag, name, drop=(), slipped_from=None, upto=None):
            d = run_dir(tmp, tag, [name], 1)
            cdir = os.path.join(d, "cases", name)
            Run(upto or ev_k + 1000, ren1, always, always).write(cdir, name, [{"round": 1, "t_event_ns": EV, "t_ref_ns": EV, "render_pid": 200}])
            fp = os.path.join(cdir, "report", "frames.csv")
            rows = list(csv.reader(open(fp)))
            keep = [rows[0]] + [x for x in rows[1:] if int(x[0]) not in drop]
            with open(fp, "w", newline="") as f:
                csv.writer(f).writerows(keep)
            if slipped_from is not None:
                sp = os.path.join(cdir, "sample.csv")
                srows = list(csv.reader(open(sp)))
                for x in srows[1:]:
                    if x[1] == "vid" and int(x[0]) >= t_of(slipped_from):
                        x[8 + m.V_SLIPPED] = "1"
                with open(sp, "w", newline="") as f:
                    csv.writer(f).writerows(srows)
            case = m.Case(cdir)
            return m.analyse_round(case, case.raw[0])

        w0_k = ev_k - 59    # the first tick at or after event - 1 s (59.94 Hz)
        r = edited("r5first", "control-kill", drop={w0_k}, slipped_from=w0_k)
        check("R5 a lost first tick of the window fails", r["result"] == "fail" and r["missed_frames"] >= 1, r)
        w1_k = ev_k + 299   # the last tick at or before event + 5 s
        r = edited("r5last", "control-kill", drop={w1_k})
        check("R5 a lost last tick of the window fails", r["result"] == "fail" and r["missed_frames"] == 1 and "1 missing ticks" in r["missed_detail"], r)
        r = edited("r5slip", "control-kill", slipped_from=ev_k + 100)
        check("R5 the core's own slip counter rising fails a clean frames.csv", r["result"] == "fail" and "core's own counters rose by 1" in r["missed_detail"], r)
        r = edited("r5trunc", "control-kill", upto=ev_k + 300)
        check("R5 frames.csv ending before the window's edge is incomplete", r["result"] == "incomplete" and "past both edges" in r["why_failed"], r)
        r = edited("r5ok", "control-kill")
        check("R5 every tick present and the counters flat passes", r["result"] == "pass" and r["missed_frames"] == 0, r)

        # N2 (review r6): one time convention. Output ticks a little late
        # (+2, +8 ms) or early (-2, -8 ms, a synthetic stress); the healthy
        # window passes, and losing the first or last tick of the window,
        # whichever convention places it there, is a missed frame.
        def jittered(tag, jitter, drop_pick=None):
            d = run_dir(tmp, tag, ["control-kill"], 1)
            cdir = os.path.join(d, "cases", "control-kill")
            Run(ev_k + 1000, ren1, always, always).write(cdir, "control-kill", [{"round": 1, "t_event_ns": EV, "t_ref_ns": EV, "render_pid": 200}])
            fp = os.path.join(cdir, "report", "frames.csv")
            rows = list(csv.DictReader(open(fp)))
            for x in rows:
                for k in ("tick_actual", "present_end"):
                    x[k] = str(int(x[k]) + jitter)
            dropped = None
            if drop_pick:
                dropped = drop_pick(rows)
                rows = [x for x in rows if x["tick"] != dropped["tick"]]
            with open(fp, "w", newline="") as f:
                w = csv.DictWriter(f, fieldnames=rows[0].keys())
                w.writeheader()
                w.writerows(rows)
            case = m.Case(cdir)
            return m.analyse_round(case, case.raw[0]), dropped

        W0, W1 = EV - S, EV + 5 * S
        picks = {
            "first by actual time": lambda rows: next(x for x in rows if int(x["tick_actual"]) >= W0),
            "first by ideal time": lambda rows: next(x for x in rows if int(x["tick_ideal"]) >= W0),
            "last by actual time": lambda rows: [x for x in rows if int(x["tick_actual"]) <= W1][-1],
            "last by ideal time": lambda rows: [x for x in rows if int(x["tick_ideal"]) <= W1][-1],
        }
        for jitter in (2_000_000, -2_000_000, 8_000_000, -8_000_000):
            r, _ = jittered(f"n2ok{jitter}", jitter)
            check(f"N2 healthy window with {jitter / 1e6:+.0f} ms jitter passes", r["result"] == "pass" and r["missed_frames"] == 0, r)
            for what, pick in picks.items():
                r, gone = jittered(f"n2-{jitter}-{what.replace(' ', '')}", jitter, pick)
                check(f"N2 {jitter / 1e6:+.0f} ms jitter, the {what} tick lost ({gone['tick']}): fails",
                      r["result"] == "fail" and r["missed_frames"] >= 1, (r["result"], r.get("missed_detail")))

        # N3 (review r6): counters are evidence only when they never go
        # back and are all there; one counter's fall never offsets
        # another's rise.
        def counters(tag, edit):
            d = run_dir(tmp, tag, ["control-kill"], 1)
            cdir = os.path.join(d, "cases", "control-kill")
            Run(ev_k + 1000, ren1, always, always).write(cdir, "control-kill", [{"round": 1, "t_event_ns": EV, "t_ref_ns": EV, "render_pid": 200}])
            sp = os.path.join(cdir, "sample.csv")
            rows = list(csv.reader(open(sp)))
            for x in rows[1:]:
                if x[1] == "vid":
                    edit(x, int(x[0]) >= EV)
            with open(sp, "w", newline="") as f:
                csv.writer(f).writerows(rows)
            case = m.Case(cdir)
            r = m.analyse_round(case, case.raw[0])
            return r, m.analyse(d)

        def cancel(x, after):
            x[8 + m.V_SLIPPED] = "1" if after else "0"
            x[8 + m.V_RING_MISS] = "0" if after else "1"
        r, rc = counters("n3cancel", cancel)
        check("N3 a slip rise with a ring-miss fall never passes", r["result"] == "incomplete" and "went back" in r["why_failed"] and rc != 0, (r, rc))

        def falls(x, after):
            x[8 + m.V_SLIPPED] = "0" if after else "2"
        r, rc = counters("n3fall", falls)
        check("N3 a decreasing counter is incomplete", r["result"] == "incomplete" and "went back" in r["why_failed"] and rc != 0, (r, rc))

        def gone(x, after):
            if after:
                x[8 + m.V_RING_MISS] = ""
        r, rc = counters("n3gone", gone)
        check("N3 a missing counter value is incomplete, never zero", r["result"] == "incomplete" and "missing" in r["why_failed"] and rc != 0, (r, rc))

        def two(x, after):
            x[8 + m.V_SLIPPED] = "1" if after else "0"
            x[8 + m.V_RING_MISS] = "2" if after else "1"
        r, rc = counters("n3both", two)
        check("N3 two counters rising count on their own", r["result"] == "fail" and "rose by 2" in r["missed_detail"], r)

        # N9 (review r6, re-review 4): a sampler row that is not a whole
        # sample is kept as an error, and a window overlapping it is
        # incomplete, through the real reader and the full analyser.
        def sample_edit(tag, edit, header=None):
            d = run_dir(tmp, tag, ["control-kill"], 1)
            cdir = os.path.join(d, "cases", "control-kill")
            Run(ev_k + 1000, ren1, always, always).write(cdir, "control-kill", [{"round": 1, "t_event_ns": EV, "t_ref_ns": EV, "render_pid": 200}])
            sp = os.path.join(cdir, "sample.csv")
            rows = list(csv.reader(open(sp)))
            if header:
                rows = header(rows)
            else:
                for x in rows[1:]:
                    edit(x)
            with open(sp, "w", newline="") as f:
                csv.writer(f).writerows(rows)
            case = m.Case(cdir)
            return m.analyse_round(case, case.raw[0]), m.analyse(d)

        def short(x):
            if x[1] == "vid" and int(x[0]) == EV:
                del x[-1]
        r, rc = sample_edit("n9short", short)
        check("N9 a short core sample at the event is incomplete", r["result"] == "incomplete" and "fields, not 24" in r["why_failed"] and rc != 0, (r["result"], r.get("why_failed"), rc))

        def short_transient(x):
            if x[1] == "vid" and int(x[0]) == EV:
                x[8 + m.V_SLIPPED] = "1"
                del x[-1]
        r, rc = sample_edit("n9shorttr", short_transient)
        check("N9 a short sample carrying a transient slip is incomplete", r["result"] == "incomplete" and "not readable" in r["why_failed"] and rc != 0, (r["result"], r.get("why_failed"), rc))

        def no_c15(rows):
            return [x[:-1] for x in rows]
        r, rc = sample_edit("n9nocol", None, header=no_c15)
        check("N9 a counter column missing from the whole file is incomplete", r["result"] == "incomplete" and "missing c15" in r["why_failed"] and rc != 0, (r["result"], r.get("why_failed"), rc))

        def junk(x):
            if x[1] == "vid" and int(x[0]) == EV:
                x[8 + m.V_RING_MISS] = "x"
        r, rc = sample_edit("n9junk", junk)
        check("N9 a counter that is not a number is incomplete", r["result"] == "incomplete" and "not readable" in r["why_failed"] and rc != 0, (r["result"], r.get("why_failed"), rc))

        def far(x):
            if x[1] == "vid" and int(x[0]) == t_of(ev_k + 800):
                del x[-1]
        r, rc = sample_edit("n9far", far)
        check("N9 a short sample far outside the window leaves it covered", r["result"] == "pass" and rc == 0, (r["result"], r.get("why_failed"), rc))
        r, rc = sample_edit("n9ok", lambda x: None)
        check("N9 the healthy control passes", r["result"] == "pass" and rc == 0, (r["result"], rc))

        # N12 (re-review 5): a row whose role is empty, missing or not one
        # of the sampler's is an error of unknown role, so it makes every
        # window it overlaps incomplete, whatever role the window reads.
        def at_event(edit):
            def f(x):
                if len(x) > 1 and x[1] == "vid" and int(x[0]) == EV:
                    edit(x)
            return f

        def truncated_unknown(x):
            del x[2:]
            x[1] = ""

        def short_empty(x):
            x[1] = ""
            del x[-1]

        def short_empty_transient(x):
            x[1] = ""
            x[8 + m.V_SLIPPED] = "1"
            del x[-1]

        def short_unknown(x):
            x[1] = "vi"
            del x[-1]

        def full_unknown(x):
            x[1] = "vi"
        for tag, edit in (("truncated-unknown-role", truncated_unknown), ("short-empty-role", short_empty),
                          ("short-empty-role-transient", short_empty_transient), ("short-unknown-role", short_unknown),
                          ("full-width-unknown-role", full_unknown)):
            r, rc = sample_edit(f"n12{tag}", at_event(edit))
            check(f"N12 {tag} at the event is incomplete", r["result"] == "incomplete" and "not readable" in r["why_failed"] and rc != 0,
                  (r["result"], r.get("why_failed"), rc))

        def drop_row(rows):
            return [x for x in rows if not (len(x) > 1 and x[1] == "vid" and x[0] == str(EV))]
        r, rc = sample_edit("n12absent", None, header=drop_row)
        check("N12 control: one genuinely absent core sample (a small gap) passes", r["result"] == "pass" and rc == 0, (r["result"], r.get("why_failed"), rc))
        r, rc = sample_edit("n12healthy", lambda x: None)
        check("N12 control: the healthy run passes", r["result"] == "pass" and rc == 0, (r["result"], rc))

        # R6 (review r5): a frozen supervisor without the journal's kill is
        # incomplete, with or without a supervisor_start event.
        for tag, start in (("r6start", True), ("r6none", False)):
            d = run_dir(tmp, tag, ["supervisor-stop"], 1)
            cdir = os.path.join(d, "cases", "supervisor-stop")
            Run(1800, lambda k: 200 if k < ev_k + 270 else 201, always,
                lambda k: k < ev_k + 156 or (ev_k + 210 <= k < ev_k + 270) or k >= ev_k + 300).write(
                cdir, "supervisor-stop", [{"round": 1, "t_event_ns": EV, "t_ref_ns": EV, "render_pid": 200}])
            os.remove(os.path.join(cdir, "journal.json"))
            if start:
                with open(os.path.join(cdir, "supervisor-events.jsonl"), "w") as f:
                    f.write(json.dumps({"t_ns": t_of(ev_k + 300), "event": "supervisor_start"}) + "\n")
            case = m.Case(cdir)
            r = m.analyse_round(case, case.raw[0])
            check(f"R6 no watchdog kill in the journal ({'with' if start else 'no'} supervisor_start) is incomplete",
                  r["result"] == "incomplete" and "graphics through the freeze not shown" in r["why_failed"], r)

        # R7 (review r5): evidence of another attempt never counts.
        d = run_dir(tmp, "r7old", [], 0, manifest=False)
        cdir = os.path.join(d, "cases", "control-kill")
        Run(ev_k + 400, ren1, always, always).write(cdir, "control-kill",
                                                   [{"round": 1, "t_event_ns": EV, "t_ref_ns": EV, "render_pid": 200}], complete=False)
        with open(os.path.join(cdir, "case.txt"), "w") as f:
            f.write("control-kill 1000 null 1\ntake_ready_s 15\n")
        with open(os.path.join(d, "crash-test.log"), "w") as f:
            f.write("03:00:00 crash-test: run old, b46d97c, 1 rounds of: control-kill\n"
                    "04:00:00 crash-test: run second, b46d97c, 20 rounds of: control-kill render-kill\n")
        rc = m.analyse(d)
        text = open(os.path.join(d, "summary.txt")).read()
        check("R7 a pre-manifest directory with two run banners is INCOMPLETE (ambiguous attempts)", rc == 4 and "ambiguous attempts" in text, (rc, text[-300:]))
        d = run_dir(tmp, "r7marker", ["control-kill"], 1)
        cdir = os.path.join(d, "cases", "control-kill")
        Run(ev_k + 400, ren1, always, always).write(cdir, "control-kill", [{"round": 1, "t_event_ns": EV, "t_ref_ns": EV, "render_pid": 200}])
        with open(os.path.join(cdir, "complete"), "w") as f:
            f.write("done 20261228T000000Z-older\n")
        rc = m.analyse(d)
        text = open(os.path.join(d, "summary.txt")).read()
        check("R7 a complete marker of another attempt is INCOMPLETE", rc == 4 and "not this attempt's" in text, (rc, text[-300:]))
        d = run_dir(tmp, "r7rows", ["control-kill"], 1)
        cdir = os.path.join(d, "cases", "control-kill")
        Run(ev_k + 400, ren1, always, always).write(cdir, "control-kill", [{"round": 1, "t_event_ns": EV, "t_ref_ns": EV, "render_pid": 200, "attempt": "other"}])
        rc = m.analyse(d)
        text = open(os.path.join(d, "summary.txt")).read()
        check("R7 rounds-raw rows of another attempt are INCOMPLETE", rc == 4 and "rows of another attempt" in text, (rc, text[-300:]))
        d = run_dir(tmp, "r7pre", ["control-kill"], 1)
        with open(os.path.join(d, "manifest.json"), "w") as f:
            json.dump({"cases": ["control-kill"], "rounds": 1}, f)
        cdir = os.path.join(d, "cases", "control-kill")
        Run(ev_k + 400, ren1, always, always).write(cdir, "control-kill", [{"round": 1, "t_event_ns": EV, "t_ref_ns": EV, "render_pid": 200}])
        rc = m.analyse(d)
        check("R7 a manifest without an attempt id and no crash-test.log is INCOMPLETE", rc == 4, rc)
        with open(os.path.join(d, "crash-test.log"), "w") as f:
            f.write("05:00:00 crash-test: run r4, 98dd3e7, 1 rounds of: control-kill\n")
        rc = m.analyse(d)
        text = open(os.path.join(d, "summary.txt")).read()
        check("R7 ... and with exactly one run banner it is accepted, flagged", rc == 0 and "no attempt id" in text, (rc, text[-300:]))

        # D-071 d: the summary names the file input's loop layout (a label
        # only: the same passing run passes whatever it says); a manifest
        # without loop_layout was streamed; NDI has no such line.
        for tag, extra, want in (("cycle", {"loop_layout": "cycle", "loop_bytes": 166267601, "loop_frames": 47353, "loop_on_tmpfs": True},
                                  "input: file, loop layout cycle"),
                                 ("stream", {"loop_layout": "stream", "loop_bytes": 230000000000, "loop_frames": 41400, "loop_on_tmpfs": False},
                                  "input: file, loop layout stream"),
                                 ("none", {}, "input: file, loop layout stream"),
                                 ("ndi", {"input_kind": "ndi", "loop_layout": None}, None)):
            d = run_dir(tmp, f"layout-{tag}", ["control-kill"], 1)
            with open(os.path.join(d, "manifest.json"), "w") as f:
                json.dump({"cases": ["control-kill"], "rounds": 1, "attempt": ATTEMPT, **extra}, f)
            Run(ev_k + 400, ren1, always, always).write(os.path.join(d, "cases", "control-kill"), "control-kill",
                                                       [{"round": 1, "t_event_ns": EV, "t_ref_ns": EV, "render_pid": 200}])
            rc = m.analyse(d)
            lines = open(os.path.join(d, "summary.txt")).read().splitlines()
            layout = [ln for ln in lines if ln.startswith("input: ")]
            check(f"D-071 the loop layout line, manifest {tag}: {want or 'none (NDI)'}, and the run still passes",
                  rc == 0 and layout == ([want] if want else []), (rc, layout))

        # D-071 h: the output line says the kind used and, when it was
        # forced, the baseline's own verdict; an auto run's line is as
        # before, and neither changes a verdict.
        said = "file: the 60 s baseline with a ProRes HQ file output had 0 late or missed of 5394 output frames"
        for tag, text, extra, want in (
                ("auto", said + "\n", {"output_kind": "file", "output_kind_source": "baseline"}, f"output: {said}"),
                ("forced", said + "\nforced: null (--output-kind null, D-071 h)\n", {"output_kind": "null", "output_kind_source": "forced"},
                 f"output: null (forced by --output-kind, D-071 h; the baseline said: {said})"),
                ("old-manifest", said + "\n", {}, f"output: {said}"),
                ("no-file", None, {}, "output: unknown")):
            d = run_dir(tmp, f"okind-{tag}", ["control-kill"], 1)
            with open(os.path.join(d, "manifest.json"), "w") as f:
                json.dump({"cases": ["control-kill"], "rounds": 1, "attempt": ATTEMPT, **extra}, f)
            if text is not None:
                with open(os.path.join(d, "output-kind.txt"), "w") as f:
                    f.write(text)
            Run(ev_k + 400, ren1, always, always).write(os.path.join(d, "cases", "control-kill"), "control-kill",
                                                       [{"round": 1, "t_event_ns": EV, "t_ref_ns": EV, "render_pid": 200}])
            rc = m.analyse(d)
            lines = [ln for ln in open(os.path.join(d, "summary.txt")).read().splitlines() if ln.startswith("output: ")]
            check(f"D-071 h the output line, {tag}: {want[:60]}..., and the run still passes", rc == 0 and lines == [want], (rc, lines))

        # D-073 a: `auto` picks file only when the baseline kept time and
        # used the render's layer on at least 80 % of its output frames;
        # otherwise null, with the reason on the line the shell writes to
        # output-kind.txt and the summary repeats.
        def baseline_dir(tag, n, used, late=()):
            cdir = os.path.join(tmp, f"src-{tag}", "cases", "baseline")
            os.makedirs(os.path.join(cdir, "report"), exist_ok=True)
            with open(os.path.join(cdir, "report", "frames.csv"), "w", newline="") as f:
                w = csv.writer(f)
                w.writerow("frame,tick,captured_at,layer_deadline,layer_result,mix_start,mix_end,tick_ideal,tick_actual,present_end,flags,signal".split(","))
                for k in range(n):
                    t = t_of(k)
                    # The layer unused on the first n - used frames (the
                    # render's start-up, then starved), used on the rest.
                    w.writerow([k, k + 3, t, t, 0 if k >= n - used else 2, t, t, t, t, t, m.FLAG_PRESENT_LATE if k in late else 0, 0])
            return cdir

        def said_by(cdir):
            buf = io.StringIO()
            with contextlib.redirect_stdout(buf):
                rc = m.baseline(cdir)
            return rc, buf.getvalue().strip()

        why = "beside this file output the render does not keep up on this host, so a file output would measure the host's CPU, not the crash"
        for tag, n, used, late, want_kind, want_in in (
                ("under-80", 5394, 51, (), "null", ["0 late or missed of 5394", "the render's layer was used on 51 of 5394 (0.9 %, under 80 %)", why]),
                ("isolated-42", 5394, 2286, (), "null", ["used on 2286 of 5394 (42.3 %, under 80 %)", why]),
                ("over-80", 5394, 4893, (), "file", ["0 late or missed of 5394", "used on 4893 of 5394 (90.7 %, at least 80 %)"]),
                ("at-80", 5394, 4316, (), "file", ["used on 4316 of 5394 (80.0 %, at least 80 %)"]),
                ("just-under-80", 5394, 4315, (), "null", ["used on 4315 of 5394 (79.9 %, under 80 %)", why]),
                ("late-over-80", 5394, 4893, (100,), "null", ["1 flagged frames (1 present late)", "used on 4893 of 5394 (90.7 %, at least 80 %)",
                                                               "a file output would be measured, not the crash"])):
            rc, line = said_by(baseline_dir(tag, n, used, late))
            ok = rc == 0 and "\n" not in line and line.split(":", 1)[0] == want_kind and all(s in line for s in want_in)
            check(f"D-073 a baseline {tag} ({used} of {n} layer used{', one frame late' if late else ''}): {want_kind}, reason given", ok, line)
            if tag == "late-over-80":
                check("D-073 a timing failure: the layer clause is not the CPU reason", why not in line, line)

        # D-073 a, the reason in the summary: an auto run whose baseline used
        # the layer on under 80 % reports null with the reason, and its
        # rounds' verdict is unchanged.
        d = run_dir(tmp, "bl-auto-summary", ["control-kill"], 1)
        _, line = said_by(baseline_dir("auto-summary", 5394, 51))
        with open(os.path.join(d, "output-kind.txt"), "w") as f:
            f.write(line + "\n")
        Run(ev_k + 400, ren1, always, always).write(os.path.join(d, "cases", "control-kill"), "control-kill",
                                                   [{"round": 1, "t_event_ns": EV, "t_ref_ns": EV, "render_pid": 200}])
        rc = m.analyse(d)
        lines = open(os.path.join(d, "summary.txt")).read().splitlines()
        out_lines = [ln for ln in lines if ln.startswith("output: ")]
        check("D-073 a auto under 80 %: the summary's output line is null with the reason, no warning, the run still passes",
              rc == 0 and out_lines == [f"output: {line}"] and why in out_lines[0] and not any(ln.startswith("WARNING") for ln in lines),
              (rc, out_lines))

        # D-073 c: --output-kind file stays, reported as forced; a baseline
        # under 80 % (or none to read) adds exactly one warning line, and no
        # verdict changes. Forced null and a baseline over 80 % add none.
        cpu = "this run measures the file encoder's CPU load, not the crash"
        for tag, used, forced_kind, want_warn in (
                ("file-under-80", 51, "file", ["WARNING: output forced to file", "used on 51 of 5394 (0.9 %, under 80 %)", cpu]),
                ("file-over-80", 4893, "file", None),
                ("null-under-80", 51, "null", None),
                ("file-no-baseline", None, "file", ["WARNING: output forced to file", "no frames.csv", "unknown"])):
            d = run_dir(tmp, f"bl-forced-{tag}", ["control-kill"], 1)
            with open(os.path.join(d, "manifest.json"), "w") as f:
                json.dump({"cases": ["control-kill"], "rounds": 1, "attempt": ATTEMPT, "output_kind": forced_kind, "output_kind_source": "forced"}, f)
            first = "null: the baseline wrote no frames.csv, so the output could not be shown to keep up"
            if used is not None:
                cdir = os.path.join(d, "cases", "baseline")
                shutil.copytree(baseline_dir(f"forced-{tag}", 5394, used), cdir)
                _, first = said_by(cdir)
            with open(os.path.join(d, "output-kind.txt"), "w") as f:
                f.write(f"{first}\nforced: {forced_kind} (--output-kind {forced_kind}, D-071 h)\n")
            Run(ev_k + 400, ren1, always, always).write(os.path.join(d, "cases", "control-kill"), "control-kill",
                                                       [{"round": 1, "t_event_ns": EV, "t_ref_ns": EV, "render_pid": 200}])
            rc = m.analyse(d)
            lines = open(os.path.join(d, "summary.txt")).read().splitlines()
            out_lines = [ln for ln in lines if ln.startswith("output: ")]
            warns = [ln for ln in lines if ln.startswith("WARNING")]
            forced_ok = out_lines == [f"output: {forced_kind} (forced by --output-kind, D-071 h; the baseline said: {first})"]
            warn_ok = (warns == []) if want_warn is None else (len(warns) == 1 and all(s in warns[0] for s in want_warn))
            check(f"D-073 c forced {tag}: reported as forced, {'one warning line' if want_warn else 'no warning'}, the run still passes",
                  rc == 0 and forced_ok and warn_ok, (rc, out_lines, warns))
    finally:
        shutil.rmtree(tmp, ignore_errors=True)
    if FAILS:
        print(f"crash-test-report-selftest: FAIL ({len(FAILS)} cases)")
        return 1
    print("crash-test-report-selftest: PASS")
    return 0


if __name__ == "__main__":
    sys.exit(main())
