#!/usr/bin/env python3
"""scripts/input-trace-report-selftest.py: input-trace-report.py on synthetic
traces with known answers (D-069 e). Standard library only; run by
scripts/ci-local.sh.

Cases:
  file   a file input at 59.94 Hz for 20 s whose demuxer thread blocks in
         the disk (state D, wait channel folio_wait_bit_common, 3 major
         faults, 40 ms runnable-waiting) for 400 ms; the multiqueue thread
         and the capture thread run on, and frames.csv has 21 missing
         frames. The report must find the run of missing frames and the
         conv gap, name `read` on the demuxer's thread as the first stage to
         stop, its state, wait channel and deltas, and the whole-run stage
         statistics (one gap over 50 ms per stage of the demuxer).
  ndi    an NDI trace whose sink arrivals stop for 120 ms with the receiver
         thread asleep on a futex: one sink gap, first stopped `recv`.
  clean  no stall: no event, every p99 one period.
  two    two core runs appended in one file (a restarted core): both
         read, no inter-arrival across them, the restart its own event;
         and the first run killed mid-row, the second's header glued to
         the torn row or after an empty line (review S1).
  lives  thread lifetimes (review S2): a kernel id reused across runs,
         a thread gone before a stall, a stall past a thread's last row.
  loss   record loss (review S4): far from a stall (exact), at a stall
         (unknown), and two lossy runs (drops summed by run).
  stream stream tags (amendment b): a second stream listed apart and never
         counted; selection by id, by pad ancestry, with the id row late;
         an unknown selection makes depths and first stops unknown; a loss
         on the selected stream makes them unknown, one on the other stream
         does not (amendment e).
  hole   a hole between two sched rows (review r2 S1): not observed, in a
         window and in the whole-run share.
  stage  untraced stages (second amendment b): a selected stream's demux
         refused by the slot cap, a declared decoder with no record left,
         raw, no slot rows; an explicit unknown with no tagged record.
  bad    a file that is not a trace exits 2; a killed core's trace (no
         footer, a torn last line) is read and says so.
"""
import importlib.util
import json
import os
import re
import subprocess
import sys
import tempfile

HERE = os.path.dirname(os.path.abspath(__file__))
REPORT = os.path.join(HERE, "input-trace-report.py")
P = 1001 * 1_000_000_000 // 60000
HEAD = "mono_ns,tid,point,seq,a,b,state,minflt,majflt,utime,stime,cpu_ns,wait_ns,slices,text"
T0 = 1_000_000_000_000
failures = 0


def check(cond, what):
    global failures
    if cond:
        print(f"input-trace-report-selftest: ok: {what}")
    else:
        failures += 1
        print(f"input-trace-report-selftest: FAIL: {what}")


def rec(t, tid, point, seq, a, b):
    a = "" if a is None else a
    return f"{t},{tid},{point},{seq},{a},{b},,,,,,,,,"


def sched(t, tid, n, state, minflt, majflt, cpu, wait, slices, wchan):
    return f"{t},{tid},sched,{n},,,{state},{minflt},{majflt},0,0,{cpu},{wait},{slices},{wchan}"


def thread(t, tid, name):
    return f"{t},{tid},thread,0,,,,,,,,,,,{name}"


class Sched:
    """Writes a thread's sched rows the way the sampler does: every 1 ms
    sample, a row on a change, else every 50 ms."""

    def __init__(self, tid):
        self.tid, self.n, self.last, self.last_t = tid, 0, None, None
        self.minflt = self.majflt = self.cpu = self.wait = self.slices = 0

    def sample(self, t, state, wchan, out):
        key = (state, wchan, self.minflt, self.majflt)
        if key != self.last or t - self.last_t >= 50_000_000:
            out.append(sched(t, self.tid, self.n, state, self.minflt, self.majflt, self.cpu, self.wait, self.slices, wchan))
            self.n += 1
            self.last, self.last_t = key, t


def file_case(stall_at, stall_ns, seconds=20, footer=True):
    """Lines of a file trace and frames.csv rows with one disk stall."""
    lines = ["# notele input trace (D-069); clock CLOCK_MONOTONIC ns; queue 65536 records",
             "# probe read: src:src (filesrc); the demuxer's thread (it pulls)",
             HEAD,
             thread(T0, 101, "qtdemux0:sink"), thread(T0, 102, "multiqueue0:src"), thread(T0, 103, "notele-cap")]
    n_frames = int(seconds * 60000 / 1001)
    stall0 = T0 + stall_at
    stall1 = stall0 + stall_ns
    sd, sm, sc = Sched(101), Sched(102), Sched(103)
    read_t, seq = [], 0
    # The demuxer: one read and one demux per frame, ahead of the frame's
    # period by 50 ms, delayed by the stall.
    t = T0
    for k in range(n_frames):
        want = T0 + k * P
        t = max(t + 1_000_000, want - 50_000_000)
        if stall0 <= t < stall1:
            t = stall1
        read_t.append(t)
    conv_t = []
    for k, t in enumerate(read_t):
        lines.append(rec(t, 101, "read", k, k * 5_529_600 + 4096, 5_529_600))
        lines.append(rec(t + 100_000, 101, "demux", k, k * P, 5_529_600))
        lines.append(rec(t + 200_000, 102, "dec_out", k, k * P, 5_529_600))
        c = t + 6_000_000
        lines.append(rec(c, 102, "conv", k, k * P, 8_294_400))
        conv_t.append(c)
    # The capture thread: one pull per period; a frame is there when its
    # conv came before the call, else a 33 ms timeout.
    frames = []
    D = 3
    j = 0
    for k in range(n_frames):
        call = T0 + (k + 1) * P
        if j < len(conv_t) and conv_t[j] <= call:
            lines.append(rec(call + 50_000, 103, "pull", k, 50_000, 0))
            ok = True
            j += 1
        else:
            lines.append(rec(call + 33_000_000, 103, "pull", k, 33_000_000, 1))
            ok = False
        tick = k + D
        frames.append({"frame": k, "tick": tick, "captured_at": call if ok else 0, "tick_ideal": T0 + tick * P,
                       "flags": 0 if ok else 3, "signal": 0 if ok else 3})
    # Sched rows, every ms.
    t = T0
    while t < T0 + seconds * 1_000_000_000:
        if stall0 <= t < stall1:
            if t - stall0 < 1_000_000:
                sd.majflt += 3
                sd.wait += 40_000_000
            sd.sample(t, "D", "folio_wait_bit_common", lines)
        else:
            sd.cpu += 100_000
            sd.sample(t, "S", "pipe_read" if (t // 7_000_000) % 2 else "0", lines)
        sm.cpu += 300_000
        sm.sample(t, "S" if (t // 4_000_000) % 4 else "R", "futex_wait_queue" if (t // 4_000_000) % 4 else "0", lines)
        sc.sample(t, "S", "hrtimer_nanosleep", lines)
        t += 1_000_000
    if footer:
        lines.append("# end: records, 0 dropped (queue full), sched rows, 3 threads")
    return lines, frames


def status_stall():
    """The stall measured on the first-use box (docs/STATUS.md, r863-file-b,
    control-stop; D-069 g), its numbers taken as measured, not simulated:
    the demuxer thread (101, qtdemux0:sink) makes no read progress for 233
    ms, in D on folio_wait_bit_common at every sched row, not scheduled in
    (on-CPU time unchanged), 0 major faults, then resumes and catches up;
    the multiqueue holds 0 frames and the appsink 1 when it stops; the
    capture thread takes that frame, then 5 calls time out after 33.4 ms
    each, the next takes the first frame read after the gap; frames.csv has
    16 black frames (missing, RING_MISS | INPUT_BLACK). Lines and frames
    rows; read the last record before the gap at S, returned."""
    lines = ["# notele input trace (D-069); clock CLOCK_MONOTONIC ns; queue 65536 records",
             "# probe read: src:src (filesrc); the demuxer's thread (it pulls)",
             HEAD,
             thread(T0, 101, "qtdemux0:sink"), thread(T0, 102, "multiqueue0:src"), thread(T0, 103, "notele-cap")]
    n, F, gap = 600, 300, 233_000_000
    S = T0 + F * P - 5_000_000
    read_t, t = [], 0
    for k in range(n):
        want = T0 + k * P - 5_000_000          # one frame read ahead of its capture
        t = want if k <= F else max(t + 1_000_000, want, S + gap)
        read_t.append(t)
    for k, t in enumerate(read_t):
        lines.append(rec(t, 101, "read", k, k * 5_529_600 + 4096, 5_529_600))
        lines.append(rec(t + 100_000, 101, "demux", k, k * P, 5_529_600))
        lines.append(rec(t + 200_000, 102, "dec_out", k, k * P, 5_529_600))
        lines.append(rec(t + 300_000, 102, "conv", k, k * P, 8_294_400))
    # Capture: frame k taken at T0 + (k + 1) P (the appsink one frame
    # deep), five timeouts from the call after frame F, then the first frame
    # after the gap, then caught up.
    last = 0
    for k in range(n):
        if k == F + 1:
            c = T0 + (F + 2) * P
            for i in range(5):
                lines.append(rec(c + 33_400_000, 103, "pull", 0, 33_400_000, 1))
                c += 33_400_000
            at = read_t[k] + 350_000
            lines.append(rec(at, 103, "pull", 0, at - c, 0))
        else:
            at = max(T0 + (k + 1) * P, read_t[k] + 350_000, last + 50_000)
            lines.append(rec(at, 103, "pull", 0, 50_000, 0))
        last = at
    seq = 0
    for i, l in enumerate(lines):
        c = l.split(",")
        if len(c) == 15 and c[2] == "pull":
            c[3] = str(seq)
            seq += 1
            lines[i] = ",".join(c)
    frames = []
    for k in range(n):
        black = F + 1 <= k <= F + 16
        frames.append({"frame": k, "tick": k + 3, "captured_at": 0 if black else T0 + (k + 1) * P,
                       "tick_ideal": T0 + (k + 3) * P, "flags": 6 if black else 0, "signal": 3 if black else 0})
    sd, sm, sc = Sched(101), Sched(102), Sched(103)
    t = T0
    while t < T0 + n * P:
        if S <= t < S + gap:
            sd.sample(t, "D", "folio_wait_bit_common", lines)
        else:
            sd.cpu += 100_000
            sd.sample(t, "S", "pipe_read" if (t // 7_000_000) % 2 else "0", lines)
        sm.sample(t, "S", "futex_wait_queue", lines)
        sc.sample(t, "S", "hrtimer_nanosleep", lines)
        t += 1_000_000
    lines.append("# end: records, 0 dropped (queue full), sched rows, 3 threads")
    return lines, frames, S


def lose(lines, point, seqs, full=None, contended=0, slot=None):
    """The lines with the records of `point` whose seq is in `seqs` taken
    out (the queue dropped them), and a drops row after the last one, as
    the writer would add at its next drain."""
    out, last_t = [], None
    for l in lines:
        c = l.split(",")
        if len(c) in (15, 16) and c[2] == point and int(c[3]) in seqs and (slot is None or c[-1] == slot):
            last_t = int(c[0])
            continue
        out.append(l)
    if last_t is not None:
        n = len(seqs) if full is None else full
        out.append(f"{last_t + 50_000_000},0,drops,0,{n},{contended},,,,,,,,,")
    return out


def tagged(lines, sel=("0", "vid"), other=None, id_late=False, decoder="0", slots=True, probes=None):
    """A 15-column file_case trace as the round-4 writer makes it: a stream
    column (demux and dec_in on slot 0, dec_out on 8, decodebin's output),
    stream, stream_id and slot rows (slot 0 demux, slot 8 dec_out; none with
    `slots` False, as a round-3 writer), and a selected row: `sel` = (a,
    text), a "0" by stream id, "1" by pad ancestry (slot 0), "2" unknown;
    `decoder` its b, the decoder declaration ("0" raw, "1", "" unknown). `other` adds a
    second stream: slots 1 (an audio pad, id "aud") and 2 (its decoder),
    records every 21 ms with a gap of 600 ms at 3 s. `id_late` writes slot
    0's stream_id row after the selected row. `probes`: {stage: a} for the
    probe rows of the one-stream stages (fifth amendment b; a "1" attached,
    "0" refused); by default read, conv and pull attached as the round-7
    writer declares them, none with `slots` False."""
    out = []
    for l in lines:
        c = l.split(",")
        if l.startswith("#") or l == HEAD:
            out.append(l + ",stream" if l == HEAD else l)
            continue
        if len(c) == 15:
            slot = {"demux": "0", "dec_in": "0", "dec_out": "8"}.get(c[2], "")
            out.append(l + "," + slot)
        else:
            out.append(l)
    meta = [f"{T0},0,stream,0,,,,,,,,,,,qtdemux0:video_0,0"]
    if probes is None:
        probes = {"read": "1", "conv": "1", "pull": "1"} if slots else {}
    meta += [f"{T0},0,probe,0,{a},,,,,,,,,,{st}," for st, a in probes.items()]
    if slots:
        meta += [f"{T0},0,slot,0,,,,,,,,,,,demux,0", f"{T0},0,stream,8,,,,,,,,,,,decodebin output,8",
                 f"{T0},0,slot,8,,,,,,,,,,,dec_out,8"]
    sid = f"{T0 + 2},0,stream_id,0,,,,,,,,,,,vid,0"
    selrow = f"{T0 + 1},0,selected,0,{sel[0]},{decoder},,,,,,,,,{sel[1]},{'0' if sel[0] == '1' else ''}"
    meta += [selrow, sid] if id_late else [sid, selrow]
    if other:
        meta += [f"{T0},0,stream,1,,,,,,,,,,,qtdemux0:audio_0,1", f"{T0},0,stream_id,1,,,,,,,,,,,aud,1",
                 f"{T0},0,stream,2,,,,,,,,,,,avdec_aac0:sink,2", f"{T0},0,stream_id,2,,,,,,,,,,,aud,2"]
        if slots:
            meta += [f"{T0},0,slot,1,,,,,,,,,,,demux,1", f"{T0},0,slot,2,,,,,,,,,,,dec_in+dec_out,2"]
        t, k = T0, 0
        while t < T0 + 20_000_000_000:
            if not (T0 + 3_000_000_000 < t < T0 + 3_600_000_000):
                meta.append(f"{t},104,demux,{k},{t - T0},1024,,,,,,,,,,1")
                meta.append(f"{t + 100_000},105,dec_in,{k},{t - T0},1024,,,,,,,,,,2")
                meta.append(f"{t + 200_000},105,dec_out,{k},{t - T0},4096,,,,,,,,,,2")
                k += 1
            t += 21_000_000
    i = out.index(HEAD + ",stream") + 1
    return out[:i] + meta + out[i:]


def ndi16(probes=None):
    """A 16-column NDI trace as the round-8 writer makes it: empty stream
    column, a probe row per stage of `probes` ({stage: 1 attached, 0
    refused}; default all four attached), no selected row; recv, demux and
    sink on the receiver's thread every period (a refused stage writes
    none) with a 120 ms gap at 1 s, pull every period on the capture
    thread."""
    probes = {"recv": 1, "demux": 1, "sink": 1, "pull": 1} if probes is None else probes
    nd = ["# notele input trace (D-069); pid 3", HEAD + ",stream"] + [f"{T0},0,probe,0,{a},,,,,,,,,,{st}," for st, a in probes.items()]
    nd += [f"# probe {st} on source:src: refused by GStreamer" for st, a in probes.items() if not a]
    t, k = T0, 0
    while t < T0 + 2_000_000_000:
        if not (T0 + 1_000_000_000 < t < T0 + 1_120_000_000):
            for st, dt in (("recv", 0), ("demux", 50_000), ("sink", 60_000)):
                if probes.get(st, 1):
                    nd.append(rec(t + dt, 201, st, k, k * P, 4) + ",")
            k += 1
        nd.append(rec(t + 10_000, 203, "pull", k, 2 | (1 << 32), 0) + ",")
        t += P
    return nd


def write(d, name, lines, frames=None):
    p = os.path.join(d, name)
    with open(p, "w") as f:
        f.write("\n".join(lines) + "\n")
    fp = None
    if frames is not None:
        fp = p + ".frames.csv"
        with open(fp, "w") as f:
            f.write("frame,tick,captured_at,layer_deadline,layer_result,mix_start,mix_end,tick_ideal,tick_actual,present_end,flags,signal\n")
            for r in frames:
                f.write(f"{r['frame']},{r['tick']},{r['captured_at']},0,0,0,0,{r['tick_ideal']},{r['tick_ideal']},{r['tick_ideal']},{r['flags']},{r['signal']}\n")
    return p, fp


def run(trace, frames=None):
    j = trace + ".json"
    args = [sys.executable, REPORT, trace, "--json", j]
    if frames:
        args += ["--frames", frames]
    p = subprocess.run(args, capture_output=True, text=True)
    data = None
    if p.returncode == 0:
        with open(j) as f:
            data = json.load(f)
    return p.returncode, p.stdout + p.stderr, data


def main():
    with tempfile.TemporaryDirectory() as d:
        # --- file: a 400 ms disk stall at 8 s.
        lines, frames = file_case(8_000_000_000, 400_000_000)
        tp, fp = write(d, "file.csv", lines, frames)
        rc, out, j = run(tp, fp)
        check(rc == 0, f"file: exit 0 (got {rc})")
        if j is None:
            print(out)
            return 1
        missing = sum(1 for r in frames if r["signal"])
        frame_ev = [e for e in j["events"] if e["kind"] == "frames"]
        gap_ev = [e for e in j["events"] if e["kind"] == "gap"]
        check(len(frame_ev) == 1 and frame_ev[0]["frames"] == missing and missing > 15,
              f"file: one run of {missing} missing frames found ({[e['frames'] for e in frame_ev]})")
        check(len(gap_ev) == 1 and 390e6 < gap_ev[0]["w1"] - gap_ev[0]["w0"] < 410e6,
              f"file: one conv gap of about 400 ms ({[e['w1'] - e['w0'] for e in gap_ev]})")
        for e in frame_ev + gap_ev:
            fs = e["first_stopped"]
            check(fs is not None and fs["stage"] == "read" and fs["tid"] == 101,
                  f"file {e['kind']} event: read on the demuxer's thread stopped first ({fs and (fs['stage'], fs['tid'])})")
            if fs and fs["state"]:
                spans = {(s, w): v for s, w, v in fs["state"]["spans"]}
                top = max(spans, key=spans.get)
                check(top == ("D", "folio_wait_bit_common") and spans[top] > 0.95 * fs["gap_ns"],
                      f"file {e['kind']} event: the thread spent the gap in D on folio_wait_bit_common ({top})")
                dl = fs["state"]["delta"]
                check(dl["majflt"] == 3 and dl["wait_ns"] == 40_000_000,
                      f"file {e['kind']} event: +3 major faults, 40 ms runnable waiting ({dl['majflt']}, {dl['wait_ns']})")
                check(fs["state"]["covered"], f"file {e['kind']} event: the sched rows cover the gap")
            fl = e.get("in_flight", {}).get("mid-gap")
            check(fl is not None and fl["multiqueue"] == 0 and 0 <= fl["appsink"] <= 1,
                  f"file {e['kind']} event: mid-gap the multiqueue is empty and the appsink run dry ({fl})")
            stages = {s["stage"]: s for s in e["stages"]}
            check(stages.get("pull") and stages["pull"]["gap_ns"] < 3 * P,
                  f"file {e['kind']} event: the capture thread kept calling (pull gap {stages.get('pull', {}).get('gap_ns')})")
        st = j["stages"]
        check(all(st[p]["gaps_over_50ms"] == 1 for p in ("read", "demux", "dec_out", "conv")),
              f"file: one gap over 50 ms on read, demux, dec_out and conv ({[(p, st[p]['gaps_over_50ms']) for p in st]})")
        check(st["pull"]["gaps_over_50ms"] == 0, "file: none on pull")
        check(abs(st["conv"]["p50_ns"] - P) < 2_000_000 and st["conv"]["max_ns"] > 390e6,
              f"file: conv p50 one period, max the stall ({st['conv']['p50_ns']}, {st['conv']['max_ns']})")
        check(st["dec_in"]["records"] == 0, "file: no dec_in records (raw video) reported as none")
        check(j["threads"]["1:101"]["majflt"] == 3, "file: the demuxer thread's run total of major faults (keyed run:tid)")
        check("stopped first: read on thread 101 qtdemux0:sink" in out and "# probe read: src:src (filesrc)" in out,
              "file: the text names the stage, thread and probe")
        excerpt_lines = [l for l in out.splitlines() if l.startswith("    ") and ".." in l]
        check(0 < len(excerpt_lines) <= 2 * 40 + 1, f"file: a bounded sched excerpt ({len(excerpt_lines)} lines)")
        # Without frames.csv: the gap only.
        rc, out2, j2 = run(tp)
        check(rc == 0 and j2 and [e["kind"] for e in j2["events"]] == ["gap"], "file without frames.csv: the gap event only")

        # --- two core runs in one file (systemd restarted a core that ended
        # its budget): kept apart, no inter-arrival across them.
        a_lines, a_frames = file_case(100_000_000_000, 0, seconds=5)
        global T0
        t_saved = T0
        T0 = T0 + 5_300_000_000
        b_lines, _ = file_case(100_000_000_000, 0, seconds=2, footer=False)
        T0 = t_saved
        b_lines[0] = b_lines[0].replace("(D-069);", "(D-069); pid 2;")
        tp, fp = write(d, "two.csv", a_lines + b_lines, a_frames)
        rc, out, j = run(tp, fp)
        check(rc == 0 and j and len(j["runs"]) == 2 and j["runs"][0]["footer"] and not j["runs"][1]["footer"],
              f"two runs: both read, the first with its footer ({j and j.get('runs')})")
        check(j and all(j["stages"][p]["gaps_over_50ms"] == 0 for p in ("read", "conv", "pull")),
              "two runs: no gap counted across the restart")
        check(j and [e["kind"] for e in j["events"]] == ["restart"], f"two runs: the restart is its own event ({j and [e['kind'] for e in j['events']]})")
        check("2 core runs in this file" in out, "two runs: the text says so")

        # --- review S1: the first run killed mid-row (no footer, a torn last
        # row), the next run's header glued to it (what the writer did
        # before it checked the file's last byte) or on its own line after
        # an empty separator: two runs, the torn row one bad line, no gap.
        a_kill = [l for l in a_lines if not l.startswith("# end:")]
        torn_row = a_kill[-1][: len(a_kill[-1]) // 2]
        for label, joined in (
            ("glued", a_kill[:-1] + [torn_row + b_lines[0]] + b_lines[1:]),
            ("separated", a_kill[:-1] + [torn_row, ""] + b_lines),
        ):
            tp, fp = write(d, f"torn-{label}.csv", joined, a_frames)
            rc, out, j = run(tp, fp)
            check(rc == 0 and j and len(j["runs"]) == 2, f"torn append ({label}): two runs ({j and len(j['runs'])})")
            check(j and j["bad_lines"] == 1, f"torn append ({label}): the torn row is one bad line ({j and j['bad_lines']})")
            check(j and not [e for e in j["events"] if e["kind"] == "gap"],
                  f"torn append ({label}): no fictitious gap ({j and [e['kind'] for e in j['events']]})")

        # --- review S2: thread lifetimes. (a) kernel id 11 is the demuxer
        # in run 1 and the multiqueue in run 2: two lifetimes, counters never
        # subtracted across them, nothing of run 1's D carried into the gap
        # between the runs.
        ms_ = 1_000_000
        hdr = ["# notele input trace (D-069); pid 1", HEAD]
        lines = list(hdr) + [thread(T0, 11, "qtdemux0:sink")]
        for k in range(0, 500, 10):
            lines.append(sched(T0 + k * ms_, 11, k, "D", 100 + k, 2, 2_000_000 + k, 0, k, "folio_wait_bit_common"))
        for k in range(30):
            lines.append(rec(T0 + k * P, 12, "conv", k, k * P, 8))
        lines.append("# end: x")
        T1 = T0 + 1_200 * ms_
        lines += ["# notele input trace (D-069); pid 2", HEAD, thread(T1, 11, "multiqueue0:src")]
        for k in range(0, 500, 10):
            lines.append(sched(T1 + k * ms_, 11, k, "S", 1 + k, 0, 10 + k, 0, k, "futex_wait_queue"))
        for k in range(30):
            lines.append(rec(T1 + k * P, 12, "conv", k, k * P, 8))
        tp, _ = write(d, "tid-reuse.csv", lines)
        rc, out, j = run(tp)
        th = j["threads"] if j else {}
        check(th.get("1:11", {}).get("name") == "qtdemux0:sink" and th.get("2:11", {}).get("name") == "multiqueue0:src",
              f"tid reuse: one lifetime per run, each with its own name ({ {k: v.get('name') for k, v in th.items()} })")

        def deltas(js):
            for v in js.get("threads", {}).values():
                yield v
            for e in js.get("events", []):
                fs = e.get("first_stopped")
                if fs and fs.get("state"):
                    yield fs["state"]["delta"]
                for v in e.get("threads", {}).values():
                    yield v["delta"]
        neg = [v for v in deltas(j or {}) for k in ("minflt", "cpu_ns", "majflt", "wait_ns") if v.get(k, 0) < 0]
        check(j and not neg, f"tid reuse: no counter subtracted across lifetimes ({neg[:2]})")
        rs = [e for e in (j or {}).get("events", []) if e["kind"] == "restart"]
        d_in_gap = 0
        for e in rs:
            for sp in ((e.get("first_stopped") or {}).get("state") or {}).get("spans", []):
                if sp[0] == "D":
                    d_in_gap += sp[2]
            for v in e.get("threads", {}).values():
                d_in_gap += sum(sp[2] for sp in v["spans"] if sp[0] == "D")
        # The text too (other threads' states are printed there).
        for m in re.finditer(r"thread 11 \S+: D/folio_wait_bit_common ([0-9.]+) ms", out):
            d_in_gap = max(d_in_gap, float(m.group(1)) * ms_)
        check(len(rs) == 1 and d_in_gap <= 60 * ms_,
              f"tid reuse: run 1's D is not stretched across the restart ({d_in_gap / ms_:.0f} ms in D)")

        # (b) thread 21 is gone at 150 ms (it was in D); a conv stall at 1.0
        # to 1.2 s must not be blamed on it, nor show it in D.
        lines = list(hdr) + [thread(T0, 21, "qtdemux0:sink"), thread(T0, 22, "qtdemux1:sink")]
        for k in range(0, 150, 10):
            lines.append(sched(T0 + k * ms_, 21, k, "D", 5, 1, 100, 0, k, "folio_wait_bit_common"))
        lines.append(f"{T0 + 150 * ms_},21,gone,15,,,,,,,,,,,")
        for k in range(0, 2000, 50):
            lines.append(sched(T0 + k * ms_, 22, k, "S", 5, 0, 100, 0, k, "futex_wait_queue"))
        t = T0
        n = 0
        while t < T0 + 2_000 * ms_:
            if not (T0 + 1_000 * ms_ < t < T0 + 1_200 * ms_):
                lines.append(rec(t, 22, "read", n, n, 5))
                lines.append(rec(t + 100_000, 23, "conv", n, n * P, 8))
                n += 1
            t += P
        tp, _ = write(d, "gone.csv", lines)
        rc, out, j = run(tp)
        ev = [e for e in (j or {}).get("events", []) if e["kind"] == "gap"]
        blamed = [e for e in ev if (e.get("first_stopped") or {}).get("tid") == 21 or "1:21" in e.get("threads", {})]
        blamed += re.findall(r"  thread 21 \S+: D/", out)
        check(len(ev) == 1 and not blamed, f"gone thread: absent from a stall after its gone row ({[(e['first_stopped'] or {}).get('tid') for e in ev]}, {[list(e.get('threads', {})) for e in ev]})")
        check(ev and (ev[0]["first_stopped"] or {}).get("tid") == 22, "gone thread: the stall is on the thread that read")

        # (c) thread 31's rows end at 0.9 s (the sampler lost it; no gone
        # row): a stall on it at 1.0 to 1.3 s is stopped first on it, but
        # its state there is not observed, not its last row's state
        # stretched forward.
        lines = list(hdr) + [thread(T0, 31, "qtdemux0:sink")]
        for k in range(0, 900, 50):
            lines.append(sched(T0 + k * ms_, 31, k, "D", 5, 0, 100, 0, k, "folio_wait_bit_common"))
        t, n = T0, 0
        while t < T0 + 2_000 * ms_:
            if not (T0 + 1_000 * ms_ < t < T0 + 1_300 * ms_):
                lines.append(rec(t, 31, "read", n, n, 5))
                lines.append(rec(t + 100_000, 32, "conv", n, n * P, 8))
                n += 1
            t += P
        tp, _ = write(d, "past-last.csv", lines)
        rc, out, j = run(tp)
        ev = [e for e in (j or {}).get("events", []) if e["kind"] == "gap"]
        fs = (ev[0]["first_stopped"] if ev else None) or {}
        st = fs.get("state") or {}
        check(fs.get("tid") == 31 and st.get("spans") == [] and st.get("observed_ns") == 0,
              f"past the last sample: the state is not observed, not extrapolated ({st})")
        check("not observed in this window" in out, "past the last sample: the text says it was not observed")

        # --- review S4: record loss. (a) five demux records lost at 1.7 s,
        # far from the 400 ms stall at 8 s: the stall's depths and its first
        # stage stay numbers, and the multiqueue is not short by five.
        lines, frames = file_case(8_000_000_000, 400_000_000)
        tp, fp = write(d, "loss-far.csv", lose(lines, "demux", set(range(100, 105))), frames)
        rc, out, j = run(tp, fp)
        ev = [e for e in (j or {}).get("events", []) if e["kind"] == "gap"]
        fl = (ev[0].get("in_flight") or {}).get("mid-gap") if ev else None
        check(j and j["dropped"] == 5 and j["stages"]["demux"].get("lost") == 5,
              f"loss far: 5 dropped, 5 demux records missing by seq ({j and j['dropped']}, {j and j['stages']['demux'].get('lost')})")
        check(ev and (ev[0]["first_stopped"] or {}).get("stage") == "read" and fl == {"multiqueue": 0, "appsink": 0},
              f"loss far: the stall's first stage and depths are exact ({ev and (ev[0]['first_stopped'] or {}).get('stage')}, {fl})")

        # (b) the two demux records just before the stall lost: the stall's
        # first stage and its depths are unknown, not numbers.
        last = max(k for k in range(2000) if T0 + max(0, k * P - 50_000_000) < T0 + 8_000_000_000)
        lines, frames = file_case(8_000_000_000, 400_000_000)
        tp, fp = write(d, "loss-at.csv", lose(lines, "demux", {last - 1, last}), frames)
        rc, out, j = run(tp, fp)
        ev = [e for e in (j or {}).get("events", []) if e["kind"] == "gap"]
        e0 = ev[0] if ev else {}
        check(e0 and e0.get("first_stopped") is None and e0.get("first_stopped_unknown") == "records lost",
              f"loss at the stall: the first stage is unknown ({e0.get('first_stopped') and e0['first_stopped'].get('stage')}, {e0.get('first_stopped_unknown')})")
        check(e0 and set((e0.get("in_flight") or {}).get("mid-gap", {}).values()) <= {"unknown (records lost)"} and e0.get("in_flight"),
              f"loss at the stall: the depths are unknown ({e0.get('in_flight')})")
        check("stopped first: unknown (records lost)" in out, "loss at the stall: the text says unknown (records lost)")

        # (c) two lossy runs: the drops of both are counted, per run.
        a2 = lose(a_lines[:-1], "conv", {10, 11, 12, 13, 14}, full=5, contended=1) + [a_lines[-1]]
        b2 = lose(b_lines, "conv", set(range(20, 27)), full=7)
        tp, fp = write(d, "two-lossy.csv", a2 + b2, a_frames)
        rc, out, j = run(tp, fp)
        check(j and j["dropped"] == 13 and [r.get("dropped") for r in j["runs"]] == [6, 7],
              f"two lossy runs: 6 + 7 dropped, by run ({j and j['dropped']}, {j and [r.get('dropped') for r in j['runs']]})")

        # --- amendment (b): stream tags. A trace with a second stream (an
        # audio pad and its decoder, with a 600 ms gap of its own): only the
        # selected stream's records count; the other is listed, makes no
        # event and no depth; the stall is still found and attributed.
        lines, frames = file_case(8_000_000_000, 400_000_000)
        for label, kw in (("by stream id", {}), ("by pad ancestry", {"sel": ("1", "ancestry")}),
                          ("stream id written late", {"id_late": True})):
            tp, fp = write(d, "streams.csv", tagged(lines, other=True, **kw), frames)
            rc, out, j = run(tp, fp)
            ev = [e for e in (j or {}).get("events", []) if e["kind"] == "gap"]
            fl = (ev[0].get("in_flight") or {}).get("mid-gap") if ev else None
            check(j and j["stages"]["demux"]["records"] == len(frames) and j["stages"]["dec_in"]["records"] == 0,
                  f"streams ({label}): demux counts the selected stream only, dec_in none ({j and (j['stages']['demux']['records'], j['stages']['dec_in']['records'])})")
            check(j and j["stages"]["dec_out"]["records"] == len(frames), f"streams ({label}): dec_out from decodebin's output (raw)")
            check(len(ev) == 1 and (ev[0]["first_stopped"] or {}).get("stage") == "read" and fl == {"multiqueue": 0, "appsink": 0},
                  f"streams ({label}): one gap, read first, exact depths ({[(e['first_stopped'] or {}).get('stage') for e in ev]}, {fl})")
            check(j and sorted(o["slot"] for o in j["other_streams"]) == [1, 2] and "other stream, slot 1" in out,
                  f"streams ({label}): the other stream listed apart ({j and j['other_streams']})")
        # Unknown selection: depths and first stops unknown, not numbers.
        tp, fp = write(d, "streams-unknown.csv", tagged(lines, sel=("2", "no id and no traced pad upstream"), other=True), frames)
        rc, out, j = run(tp, fp)
        ev = [e for e in (j or {}).get("events", []) if e["kind"] == "gap"]
        check(ev and all(e.get("first_stopped_unknown") == "selected stream unknown" and e["first_stopped"] is None for e in ev),
              f"streams (unknown): first stops unknown ({[e.get('first_stopped_unknown') for e in ev]})")
        check(ev and all(set(e["in_flight"]["mid-gap"].values()) == {"unknown (selected stream unknown)"} for e in ev),
              "streams (unknown): depths unknown")
        check("delivered stream UNKNOWN" in out, "streams (unknown): the header says so")

        # --- amendment (e) per stream: a loss on the selected stream at the
        # stall makes its depths unknown; a loss on the other stream at the
        # same moment does not.
        last = max(k for k in range(2000) if T0 + max(0, k * P - 50_000_000) < T0 + 8_000_000_000)
        lines, frames = file_case(8_000_000_000, 400_000_000)
        sel_loss = lose(tagged(lines, other=True), "demux", {last - 1, last}, slot="0")
        tp, fp = write(d, "loss-selected.csv", sel_loss, frames)
        rc, out, j = run(tp, fp)
        ev = [e for e in (j or {}).get("events", []) if e["kind"] == "gap"]
        check(ev and ev[0].get("first_stopped_unknown") == "records lost",
              f"loss on the selected stream: its first stop is unknown ({ev and ev[0].get('first_stopped_unknown')})")
        oth = []
        cut = None
        for l in tagged(lines, other=True):
            c = l.split(",")
            if len(c) == 16 and c[2] == "demux" and c[15] == "1" and T0 + 7_990_000_000 < int(c[0]) < T0 + 8_100_000_000:
                cut = int(c[0])
                continue
            oth.append(l)
        oth.append(f"{cut + 50_000_000},0,drops,0,{sum(1 for l in tagged(lines, other=True) if len(l.split(',')) == 16 and l.split(',')[2] == 'demux' and l.split(',')[15] == '1' and T0 + 7_990_000_000 < int(l.split(',')[0]) < T0 + 8_100_000_000)},0,,,,,,,,,,")
        tp, fp = write(d, "loss-other.csv", oth, frames)
        rc, out, j = run(tp, fp)
        ev = [e for e in (j or {}).get("events", []) if e["kind"] == "gap"]
        fl = (ev[0].get("in_flight") or {}).get("mid-gap") if ev else None
        check(j and j["lost_other_streams"] > 0 and not j["lost_by_seq"],
              f"loss on the other stream: counted as the other stream's ({j and (j['lost_other_streams'], j['lost_by_seq'])})")
        check(ev and (ev[0]["first_stopped"] or {}).get("stage") == "read" and fl == {"multiqueue": 0, "appsink": 0},
              f"loss on the other stream: the selected stream's first stop and depths stay exact ({ev and ev[0].get('first_stopped_unknown')}, {fl})")

        # --- amendment (c), review r2 S1: a hole between two rows of one
        # lifetime (D at 100 ms, R at 1000 ms) is not observed: a window
        # inside it is not covered and shows at most one row interval.
        lines = list(hdr) + [thread(T0, 41, "reader"),
                             sched(T0 + 100 * ms_, 41, 0, "D", 0, 0, 0, 0, 0, "folio_wait_bit_common"),
                             sched(T0 + 1000 * ms_, 41, 1, "R", 0, 0, 0, 0, 0, "0")]
        lines.append(rec(T0 + 1050 * ms_, 42, "conv", 0, 0, 8))
        tp, _ = write(d, "sched-hole.csv", lines)
        spec = importlib.util.spec_from_file_location("itr", REPORT)
        itr = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(itr)
        tr = itr.Trace(tp)
        st = itr.thread_state(tr, tr.lives[0], T0 + 200 * ms_, T0 + 900 * ms_)
        check(st is not None and not st["covered"] and st["observed_ns"] <= 60 * ms_,
              f"sched hole: a window inside it is not covered ({st and (st['covered'], st['observed_ns'])})")
        st = itr.thread_state(tr, tr.lives[0], T0 + 100 * ms_, T0 + 1000 * ms_)
        d_ns = sum(v for (state, _w), v in st["spans"] if state == "D") if st else None
        check(st is not None and d_ns <= 60 * ms_ and st["observed_ns"] <= 60 * ms_,
              f"sched hole: D is held at most one row interval past its row ({d_ns})")
        st = itr.thread_state(tr, tr.lives[0], T0 + 120 * ms_, T0 + 400 * ms_)
        check(st and "not observed (sampling gap or outside the sampled lifetime)" in itr.state_line(st),
              f"sched hole: worded as a sampling gap or outside the lifetime ({st and itr.state_line(st)[-90:]})")
        rc, out, j = run(tp)
        th = (j or {}).get("threads", {}).get("1:41", {})
        check(th and th.get("not_observed", 0) > 0.8, f"sched hole: the whole-run share is mostly not observed ({th})")

        # --- second amendment (b), review r3 S1: a stage the selected stream
        # lacks is unknown, never zero. (a) The reviewer's case: the selected
        # stream's demuxer pad refused by the eight-slot cap, its decoder on
        # slot 0 (dec_in+dec_out), decoder declared: the multiqueue depth and
        # every first stop are unknown (stage not traced), not -1.
        lines = list(hdr)
        lines[1] = HEAD + ",stream"
        lines += ["# stream selected demux pad appearing ninth not traced: all 8 stream slots are in use",
                  f"{T0},0,stream,0,,,,,,,,,,,decoder of selected stream,0", f"{T0},0,stream_id,0,,,,,,,,,,,sel,0",
                  f"{T0},0,slot,0,,,,,,,,,,,dec_in+dec_out,0",
                  f"{T0},0,stream,8,,,,,,,,,,,decodebin output,8", f"{T0},0,slot,8,,,,,,,,,,,dec_out,8",
                  f"{T0 + 1},0,selected,0,0,1,,,,,,,,,sel,"]
        lines += [f"{T0},0,probe,0,1,,,,,,,,,,{st}," for st in ("read", "conv", "pull")]
        for k in range(1, 8):
            lines += [f"{T0},0,stream,{k},,,,,,,,,,,other pad {k},{k}", f"{T0},0,stream_id,{k},,,,,,,,,,,other,{k}",
                      f"{T0},0,slot,{k},,,,,,,,,,,demux,{k}"]
        t, n = T0, 0
        while t < T0 + 2_000_000_000:
            if not (T0 + 1_000_000_000 < t < T0 + 1_300_000_000):
                for p_, sl in (("dec_in", "0"), ("dec_out", "0"), ("dec_out", "8")):
                    lines.append(f"{t},51,{p_},{n},{n * P},1,,,,,,,,,,{sl}")
                lines.append(f"{t + 100_000},51,conv,{n},{n * P},1,,,,,,,,,,")
                lines.append(f"{t + 200_000},52,pull,{n},50000,0,,,,,,,,,,")
                n += 1
            t += P
        tp, _ = write(d, "stage-overflow.csv", lines)
        tr = itr.Trace(tp)
        fl = itr.in_flight(tr, T0 + 500_000_000)
        check(fl and fl["multiqueue"] == "unknown (stage not traced)" and fl["appsink"] == 0,
              f"stage not traced: the multiqueue depth is unknown, the appsink's exact ({fl})")
        rc, out, j = run(tp)
        ev = [e for e in (j or {}).get("events", []) if e["kind"] == "gap"]
        check(ev and all(e.get("first_stopped_unknown") == "stage not traced" for e in ev) and "demux" in out,
              f"stage not traced: the first stop is unknown ({[e.get('first_stopped_unknown') for e in ev]})")
        check(j and j["selection"]["1"].get("missing") == ["demux"], f"stage not traced: demux named as missing ({j and j['selection']})")

        # (b) A decoder declared (b = 1) whose dec_in and dec_out records all
        # went (none survive): the stream is not taken for raw; its dec_out
        # is not decodebin's output.
        lines, frames = file_case(8_000_000_000, 400_000_000)
        dec = [l for l in tagged(lines, decoder="1")]
        dec.insert(dec.index(HEAD + ",stream") + 1, f"{T0},0,slot,3,,,,,,,,,,,dec_in+dec_out,3")
        dec.insert(dec.index(HEAD + ",stream") + 1, f"{T0},0,stream_id,3,,,,,,,,,,,vid,3")
        dec.insert(dec.index(HEAD + ",stream") + 1, f"{T0},0,stream,3,,,,,,,,,,,avdec_v210:sink,3")
        tp, fp = write(d, "decoder-declared.csv", dec, frames)
        rc, out, j = run(tp, fp)
        sel = (j or {}).get("selection", {}).get("1", {})
        check(sel.get("decoder") is True and j["stages"]["dec_out"]["records"] == 0,
              f"decoder declared, no dec_in left: not raw, slot 8 not used ({sel}, {j and j['stages']['dec_out']['records']})")
        # (c) Genuine raw (b = 0): dec_out is decodebin's output.
        tp, fp = write(d, "raw-declared.csv", tagged(lines), frames)
        rc, out, j = run(tp, fp)
        sel = (j or {}).get("selection", {}).get("1", {})
        check(sel.get("decoder") is False and j["stages"]["dec_out"]["records"] == len(frames) and not sel.get("missing"),
              f"raw declared: dec_out from slot 8 ({sel})")
        # (d) No slot rows (a round-3 writer): nothing is declared, so the
        # depths and first stops are unknown.
        tp, fp = write(d, "no-slot-rows.csv", tagged(lines, slots=False), frames)
        rc, out, j = run(tp, fp)
        ev = [e for e in (j or {}).get("events", []) if e["kind"] == "gap"]
        check(ev and ev[0].get("first_stopped_unknown") == "stage not traced",
              f"no slot rows: stages not declared, first stop unknown ({ev and ev[0].get('first_stopped_unknown')})")

        # --- fifth amendment (b), review r4 B5: the one-stream stages declare
        # their probes (probe rows); a depth or first stop that needs a stage
        # not declared traced is unknown (stage not traced), one that does not
        # need it is not affected. The reviewer's two (the normal selected
        # raw stall with conv, then read, refused and none of its records),
        # and a round-6 writer's trace (slot rows, no probe rows).
        lines, frames = file_case(8_000_000_000, 400_000_000)
        drop_ = lambda ls, point: [l for l in ls if not (len(l.split(",")) == 16 and l.split(",")[2] == point)]
        mid = T0 + 8_200_000_000
        U = "unknown (stage not traced)"
        for label, ls, need, appsink in (
            ("conv refused", drop_(tagged(lines, probes={"read": "1", "conv": "0", "pull": "1"}), "conv"), "conv", U),
            ("read refused", drop_(tagged(lines, probes={"read": "0", "conv": "1", "pull": "1"}), "read"), "read", 0),
            ("no probe rows", tagged(lines, probes={}), "read", U),
        ):
            tp, fp = write(d, "probe-" + label.replace(" ", "-") + ".csv", ls, frames)
            tr = itr.Trace(tp)
            fl = itr.in_flight(tr, mid)
            first = itr.analyse_window(tr, T0 + 8_000_000_000, T0 + 8_400_000_000, 8)[1]
            check(first == U and need in tr.stages_missing(1) and (fl or {}).get("appsink") == appsink
                  and (fl or {}).get("multiqueue") == 0,
                  f"{label}: first stop unknown (stage not traced), {need} missing; appsink {appsink}, multiqueue "
                  f"exact ({first}, {tr.stages_missing(1)}, {fl})")
            rc, out, j = run(tp, fp)
            ev = (j or {}).get("events", [])
            check(ev and all(e.get("first_stopped_unknown") == "stage not traced" for e in ev) and f"no probe for {need}" in out,
                  f"{label}: the report says the first stop is unknown and names {need} ({[e.get('first_stopped_unknown') for e in ev]})")
        # A raw-video trace (no dec_in) with every probe declared: exact.
        tp, fp = write(d, "probe-all.csv", tagged(lines), frames)
        tr = itr.Trace(tp)
        first = itr.analyse_window(tr, T0 + 8_000_000_000, T0 + 8_400_000_000, 8)[1]
        check(isinstance(first, dict) and first["stage"] == "read" and itr.in_flight(tr, mid) == {"multiqueue": 0, "appsink": 0}
              and tr.stages_missing(1) == [],
              f"raw video, every probe declared, no dec_in: read first, exact depths ({first if not isinstance(first, dict) else first['stage']}, {tr.stages_missing(1)})")

        # --- review r3 S2: an explicit unknown selection wins even with no
        # tagged record; only a trace without the stream column is legacy.
        lines = list(hdr)
        lines[1] = HEAD + ",stream"
        lines += [f"{T0 + 1},0,selected,0,2,,,,,,,,,,unknown,", f"{T0 + 100 * ms_},5,conv,0,0,1,,,,,,,,,,",
                  f"{T0 + 500 * ms_},5,conv,1,0,1,,,,,,,,,,"]
        tp, _ = write(d, "unknown-untagged.csv", lines)
        tr = itr.Trace(tp)
        first = itr.analyse_window(tr, T0 + 100 * ms_, T0 + 500 * ms_, 8)[1]
        check(tr.selection[1]["status"] == "unknown" and first == "unknown (selected stream unknown)",
              f"explicit unknown with no tagged record: unknown, not one stream ({tr.selection[1]['status']}, {first})")

        # --- fifth amendment (b), review r4 B6: an explicit unknown dominates.
        # Selection rows come before any inference of the input kind: a trace
        # with a selected row is a file trace, and any unknown row in a run
        # makes that run unknown, whatever other rows say. The reviewer's two:
        # an explicit unknown with only pull records left, and the normal
        # selected stream plus an explicit unknown row.
        lines = list(hdr)
        lines[1] = HEAD + ",stream"
        lines += [f"{T0},0,selected,0,2,,,,,,,,,,unknown,", f"{T0 + 100 * ms_},5,pull,0,50000,0,,,,,,,,,,",
                  f"{T0 + 500 * ms_},5,pull,1,50000,0,,,,,,,,,,"]
        tp, _ = write(d, "unknown-only-pull.csv", lines)
        tr = itr.Trace(tp)
        first = itr.analyse_window(tr, T0 + 100 * ms_, T0 + 500 * ms_, 8)[1]
        check(tr.kind == "file" and tr.selection[1]["status"] == "unknown" and first == "unknown (selected stream unknown)",
              f"explicit unknown, only pull records: a file trace, unknown ({tr.kind}, {tr.selection[1]['status']}, {first})")
        lines, frames = file_case(8_000_000_000, 400_000_000)
        mixed = tagged(lines) + [f"{T0 + 1},0,selected,0,2,,,,,,,,,,explicit unknown,"]
        tp, fp = write(d, "unknown-with-known.csv", mixed, frames)
        tr = itr.Trace(tp)
        first = itr.analyse_window(tr, T0 + 8_000_000_000, T0 + 8_400_000_000, 8)[1]
        fl = itr.in_flight(tr, T0 + 8_200_000_000)
        check(tr.selection[1]["status"] == "unknown" and first == "unknown (selected stream unknown)"
              and fl == {"multiqueue": "unknown (selected stream unknown)", "appsink": "unknown (selected stream unknown)"},
              f"an explicit unknown beside a usable selected row: unknown ({tr.selection[1]['status']}, {first}, {fl})")
        # Controls: a legacy 15-column file trace and a 16-column NDI trace as
        # the round-7 writer makes it (empty stream column, probe rows, no
        # selected row) are still attributed.
        tp, fp = write(d, "legacy-15.csv", lines, frames)
        tr = itr.Trace(tp)
        first = itr.analyse_window(tr, T0 + 8_000_000_000, T0 + 8_400_000_000, 8)[1]
        check(tr.kind == "file" and tr.selection[1]["status"] == "single" and isinstance(first, dict) and first["stage"] == "read",
              f"legacy 15-column file trace: one stream, read first ({tr.kind}, {tr.selection[1]['status']})")
        tp, _ = write(d, "ndi-16.csv", ndi16())
        tr = itr.Trace(tp)
        rc, out, j = run(tp)
        ev = (j or {}).get("events", [])
        check(tr.kind == "ndi" and tr.selection[1]["status"] == "single" and len(ev) == 1
              and (ev[0].get("first_stopped") or {}).get("stage") == "recv",
              f"a 16-column NDI trace with probe rows: NDI, recv first ({tr.kind}, {[(e.get('first_stopped') or {}).get('stage') for e in ev]})")

        # --- sixth amendment (b), review r5 B1: stage availability applies
        # to NDI traces too (still one stream). The reviewer's three: every
        # stage declared attached (recv first, definite), recv refused and
        # demux refused (no records of it: unknown, stage not traced); a
        # round-7 NDI trace (recv, demux, sink declared, pull not) is unknown
        # too; a trace with no declaration row at all (before round 7) is
        # read as before and says its stage availability is undeclared.
        for label, probes, want in (
            ("all attached", {"recv": 1, "demux": 1, "sink": 1, "pull": 1}, "recv"),
            ("recv refused", {"recv": 0, "demux": 1, "sink": 1, "pull": 1}, "recv"),
            ("demux refused", {"recv": 1, "demux": 0, "sink": 1, "pull": 1}, "demux"),
            ("pull undeclared (round 7)", {"recv": 1, "demux": 1, "sink": 1}, "pull"),
            ("no declaration rows", {}, "recv"),
        ):
            tp, _ = write(d, "ndi-" + re.sub(r"[^a-z0-9]+", "-", label) + ".csv", ndi16(probes))
            rc, out, j = run(tp)
            ev = (j or {}).get("events", [])
            fs = [(e.get("first_stopped") or {}).get("stage") for e in ev]
            unk = [e.get("first_stopped_unknown") for e in ev]
            if label in ("all attached", "no declaration rows"):
                ok = len(ev) == 1 and fs == ["recv"] and (("stage availability undeclared (trace made before round 7)" in out)
                                                          == (label == "no declaration rows"))
            else:
                ok = len(ev) == 1 and unk == ["stage not traced"] and ev[0].get("stages_not_traced") == [want]
            definite = label in ("all attached", "no declaration rows")
            check(ok, f"NDI, {label}: {'recv first' if definite else want + ' not traced, first stop unknown'} ({fs}, {unk}, {[e.get('stages_not_traced') for e in ev]})")

        # --- sixth amendment (b), review r5 B2: a first stop needs every stage
        # it compares observed around the event (a record in the window's
        # lead-in and one after the event). The reviewer's case: the normal
        # selected raw stall, every probe declared, read's records ending at
        # 7.9 s, never resuming: unknown, the observed gaps and threads
        # still listed.
        lines, frames = file_case(8_000_000_000, 400_000_000)
        cut = [l for l in tagged(lines) if not (len(l.split(",")) == 16 and l.split(",")[2] == "read" and int(l.split(",")[0]) > T0 + 7_900_000_000)]
        tp, fp = write(d, "read-ends-before-window.csv", cut, frames)
        rc, out, j = run(tp, fp)
        ev = (j or {}).get("events", [])
        check(ev and all(e.get("first_stopped") is None and e.get("first_stopped_unknown") == "stage not observed around the event"
                         and e.get("stages_not_observed") == ["read"] for e in ev)
              and "stopped first: unknown (stage not observed around the event)" in out
              and all(any(s["stage"] == "demux" for s in e["stages"]) and e.get("threads") for e in ev),
              f"read silent from before the window: first stop unknown, read named, the gaps and threads listed "
              f"({[(e.get('first_stopped') or {}).get('stage') for e in ev]}, {[e.get('first_stopped_unknown') for e in ev]})")
        # The stall as measured (docs/STATUS.md): read first on the demuxer's
        # thread, its 233 ms in D on folio_wait_bit_common, 0 major faults;
        # multiqueue 0 and appsink 1 at its stop; the capture's 5 timeouts.
        sl, sf, S = status_stall()
        for label, ls in (("legacy", sl), ("modern", tagged(sl))):
            tp, fp = write(d, f"status-stall-{label}.csv", ls, sf)
            rc, out, j = run(tp, fp)
            ev = (j or {}).get("events", [])
            fr = [e for e in ev if e["kind"] == "frames"]
            gp = [e for e in ev if e["kind"] == "gap"]
            ok = len(fr) == 1 and fr[0]["frames"] == 16 and len(gp) == 1 and 232e6 < gp[0]["w1"] - gp[0]["w0"] < 234e6
            for e in fr + gp:
                fs = e.get("first_stopped") or {}
                st = fs.get("state") or {}
                top = max(st.get("spans", [["", "", 0]]), key=lambda x: x[2])
                ok = ok and fs.get("stage") == "read" and fs.get("tid") == 101 and 232e6 < fs.get("gap_ns", 0) < 234e6 \
                    and top[0:2] == ["D", "folio_wait_bit_common"] and st.get("delta", {}).get("majflt") == 0 \
                    and (e.get("in_flight") or {}).get("at its stop") == {"multiqueue": 0, "appsink": 1}
            check(ok and "5 timeout" in out,
                  f"the measured stall ({label}): read first on thread 101 for 233 ms in D on folio_wait_bit_common, "
                  f"mq 0 / appsink 1 at its stop, 5 capture timeouts "
                  f"({[((e.get('first_stopped') or {}).get('stage'), e.get('first_stopped_unknown'), (e.get('in_flight') or {}).get('at its stop')) for e in fr + gp]})")

        # --- clean: no stall.
        lines, frames = file_case(100_000_000_000, 0, seconds=5)
        tp, fp = write(d, "clean.csv", lines, frames)
        rc, out, j = run(tp, fp)
        check(rc == 0 and j and j["events"] == [], f"clean: no event ({j and len(j['events'])})")
        check(j and all(abs(j["stages"][p]["p99_ns"] - P) < 2_000_000 for p in ("conv", "pull")),
              "clean: conv and pull p99 one period")

        # --- ndi: the receiver's thread asleep, sink gap of 120 ms.
        lines = ["# notele input trace (D-069)", HEAD, thread(T0, 201, "ndisrc:src"), thread(T0, 203, "notele-cap")]
        sr = Sched(201)
        t, k = T0, 0
        gap0, gap1 = T0 + 2_000_000_000, T0 + 2_120_000_000
        while t < T0 + 4_000_000_000:
            if not (gap0 < t < gap1):
                lines.append(rec(t, 201, "recv", k, k * P, 4_147_200))
                lines.append(rec(t + 50_000, 201, "demux", k, k * P, 4_147_200))
                lines.append(rec(t + 60_000, 201, "sink", k, k * P, 4_147_200))
                k += 1
            t += P
        t = T0
        n = 0
        while t < T0 + 4_000_000_000:
            depth = 0 if gap0 + 40_000_000 < t < gap1 + 30_000_000 else 2
            lines.append(rec(t + 10_000, 203, "pull", n, depth | (1 << 32), 0 if depth else 5))
            n += 1
            t += P
        t = T0
        while t < T0 + 4_000_000_000:
            sr.sample(t, "S", "futex_wait_queue" if gap0 < t < gap1 else "do_epoll_wait", lines)
            t += 1_000_000
        lines.append("# end: x")
        tp, _ = write(d, "ndi.csv", lines)
        rc, out, j = run(tp)
        check(rc == 0 and j and j["kind"] == "ndi" and j["arrival_stage"] == "sink"
              and "stage availability undeclared (trace made before round 7)" in out,
              "ndi: read as an NDI trace, its stage availability said undeclared")
        ev = j["events"] if j else []
        check(len(ev) == 1 and ev[0]["first_stopped"] and ev[0]["first_stopped"]["stage"] == "recv",
              f"ndi: one sink gap, recv stopped first ({[(e['what'], e['first_stopped'] and e['first_stopped']['stage']) for e in ev]})")
        if ev and ev[0]["first_stopped"] and ev[0]["first_stopped"]["state"]:
            top = max(ev[0]["first_stopped"]["state"]["spans"], key=lambda s: s[2])
            check(top[0:2] == ["S", "futex_wait_queue"], f"ndi: the receiver thread asleep on a futex ({top})")
        check("synchroniser depth 0..2" in out, "ndi: the capture calls' synchroniser depth in the window")

        # --- bad input and a killed core.
        p = os.path.join(d, "not-a-trace.csv")
        with open(p, "w") as f:
            f.write("frame,tick\n1,2\n")
        rc, out, _ = run(p)
        check(rc == 2 and "not an input trace" in out, f"bad: a file that is not a trace exits 2 ({rc})")
        rc, out, _ = run(os.path.join(d, "absent.csv"))
        check(rc == 2, f"bad: a missing file exits 2 ({rc})")
        lines, frames = file_case(1_000_000_000, 200_000_000, seconds=3, footer=False)
        lines.append("1234,101,rea")
        tp, fp = write(d, "killed.csv", lines, frames)
        rc, out, j = run(tp, fp)
        check(rc == 0 and j and j["bad_lines"] == 1 and "no footer: the core did not end cleanly" in out,
              "killed: a torn last line is counted, the missing footer said")
    print(f"input-trace-report-selftest: {'PASS' if failures == 0 else f'FAIL ({failures})'}")
    return 0 if failures == 0 else 1


if __name__ == "__main__":
    sys.exit(main())
