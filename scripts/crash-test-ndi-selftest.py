#!/usr/bin/env python3
"""scripts/crash-test-ndi-selftest.py: crash-test-ndi.py on stand-in senders
and synthetic run directories (review B2). Standard library only; run by
scripts/ci-local.sh. Any host.

Cases: a live sender whose log keeps growing is valid at every check; a
sender that died, one whose newest frame is old (stalled) and one whose log
stopped growing are invalid; finalise makes an NDI run with a failed check,
or with no check at all, INCOMPLETE as summary.txt's last line (rounds
untouched above it) and leaves a valid NDI run and a file run as they are;
signals counts every non-valid frame by signal code and reads the core's
input_no_signal counter.
"""
import csv
import json
import os
import subprocess
import sys
import tempfile
import time

HERE = os.path.dirname(os.path.abspath(__file__))
TOOL = os.path.join(HERE, "crash-test-ndi.py")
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
            f.write(f"{n},{now - int(newest_age_s * 1e9) - (frames - 1 - n) * 16_683_333}\n")


def run_dir(d, kind, summary_last="PASS: all 3 rounds"):
    os.makedirs(d, exist_ok=True)
    with open(os.path.join(d, "manifest.json"), "w") as f:
        json.dump({"cases": ["idle"], "rounds": 1, "attempt": "x", "input_kind": kind}, f)
    with open(os.path.join(d, "summary.txt"), "w") as f:
        f.write("T-CRASH on NDI input\ninput_kind = ndi\nidle  1  0\n" + summary_last + "\n")


def main():
    with tempfile.TemporaryDirectory() as d:
        sender = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(60)"])
        try:
            log = os.path.join(d, "send.csv")
            rec = os.path.join(d, "ndi-source.csv")
            write_log(log, 100, 0.05)
            rc, out = tool("check", "--pid", str(sender.pid), "--log", log, "--record", rec, "--label", "bring-up")
            check(rc == 0 and "ok" in out, f"a live sender with a fresh log is valid ({rc}: {out.strip()})")
            write_log(log, 160, 0.05)
            rc, out = tool("check", "--pid", str(sender.pid), "--log", log, "--record", rec, "--label", "round 1")
            check(rc == 0, f"... and again once its log grew ({rc})")
            rc, out = tool("check", "--pid", str(sender.pid), "--log", log, "--record", rec, "--label", "round 2")
            check(rc == 1 and "did not grow" in out, f"a log that stopped growing is invalid ({rc}: {out.strip()})")
            write_log(log, 200, 7.5)
            rc, out = tool("check", "--pid", str(sender.pid), "--log", log, "--record", rec, "--label", "round 3")
            check(rc == 1 and "stalled" in out, f"a newest frame 7.5 s old is a stalled sender ({rc}: {out.strip()})")
        finally:
            sender.kill()
            sender.wait()
        write_log(log, 260, 0.05)
        rc, out = tool("check", "--pid", str(sender.pid), "--log", log, "--record", rec, "--label", "end")
        check(rc == 1 and "not running" in out, f"a sender that exited is invalid ({rc}: {out.strip()})")
        with open(rec, newline="") as f:
            rows = list(csv.DictReader(f))
        check([r["ok"] for r in rows] == ["1", "1", "0", "0", "0"], f"every check recorded ({[r['ok'] for r in rows]})")

        # finalise: a failed check makes the NDI run INCOMPLETE, last line.
        bad = os.path.join(d, "bad")
        run_dir(bad, "ndi")
        os.replace(rec, os.path.join(bad, "ndi-source.csv"))
        rc, out = tool("finalise", bad)
        text = open(os.path.join(bad, "summary.txt")).read()
        lines = text.strip().splitlines()
        check(rc == 1 and lines[-1].startswith("INCOMPLETE: the NDI test sender"),
              f"finalise: a failed check -> INCOMPLETE as the last line ({rc}: {lines[-1][:60]})")
        check("idle  1  0" in text and "PASS: all 3 rounds" in text and "3 failed" in text and "round 2: " in text,
              "finalise: the rounds stay listed and each failed check is named")
        # No check at all.
        none = os.path.join(d, "none")
        run_dir(none, "ndi")
        rc, out = tool("finalise", none)
        check(rc == 1 and open(os.path.join(none, "summary.txt")).read().strip().splitlines()[-1].startswith("INCOMPLETE"),
              "finalise: an NDI run with no sender check is INCOMPLETE")
        # A valid NDI run and a file run.
        good = os.path.join(d, "good")
        run_dir(good, "ndi")
        with open(os.path.join(good, "ndi-source.csv"), "w", newline="") as f:
            w = csv.writer(f)
            w.writerow(["realtime_s", "label", "pid", "alive", "rows", "newest_age_s", "grew", "ok", "why"])
            w.writerow(["1", "bring-up", "9", "1", "100", "0.04", "", "1", ""])
            w.writerow(["2", "end", "9", "1", "400", "0.03", "1", "1", ""])
        rc, out = tool("finalise", good)
        last = open(os.path.join(good, "summary.txt")).read().strip().splitlines()
        check(rc == 0 and "PASS: all 3 rounds" in last[-2] and last[-1].startswith("NDI source: 2 checks"),
              f"finalise: a valid NDI run keeps its verdict and says what was checked ({last[-2:]})")
        filed = os.path.join(d, "file")
        run_dir(filed, "file")
        before = open(os.path.join(filed, "summary.txt")).read()
        rc, out = tool("finalise", filed)
        check(rc == 0 and open(os.path.join(filed, "summary.txt")).read() == before, "finalise: a file run is left alone")

        # signals: every non-valid frame by code, and the counter.
        cdir = os.path.join(d, "cases", "idle")
        os.makedirs(os.path.join(cdir, "report"))
        with open(os.path.join(cdir, "report", "frames.csv"), "w") as f:
            f.write("frame,tick,captured_at,layer_deadline,layer_result,mix_start,mix_end,tick_ideal,tick_actual,present_end,flags,signal\n")
            for k in range(100):
                sig = 1 if 40 <= k < 70 else (3 if k in (80, 81) else 0)
                f.write(f"{k},{k + 3},0,0,0,0,0,0,0,0,{4 if sig == 1 else 0},{sig}\n")
        with open(os.path.join(cdir, "report", "summary.json"), "w") as f:
            json.dump({"counters": {"input_no_signal": 30}}, f)
        rc, out = tool("signals", cdir)
        txt = open(os.path.join(cdir, "input-signal.txt")).read()
        check(rc == 0 and "input_no_signal counter 30" in txt and "32 of 100 frames.csv records not valid" in txt
              and "no-signal 30" in txt and "missing 2" in txt, f"signals: by code and the counter ({txt.strip()})")
    print(f"crash-test-ndi-selftest: {'PASS' if failures == 0 else f'FAIL ({failures})'}")
    return 0 if failures == 0 else 1


if __name__ == "__main__":
    sys.exit(main())
