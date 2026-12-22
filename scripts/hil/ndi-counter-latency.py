#!/usr/bin/env python3
"""scripts/hil/ndi-counter-latency.py: frame-by-frame NDI latency on the bench, by the
frame counter that scripts/hil/ndi-test-sender.py burns into its picture (not
part of the engine; nothing at runtime depends on it).

  ndi-counter-latency.py receive <ndi-name> <recv.csv>
      Receive an NDI sender (the engine's output) until SIGINT or SIGTERM and
      log the wall-clock (CLOCK_REALTIME) arrival of every frame with the
      16-bit counter read from its top-left corner.

  ndi-counter-latency.py report <send.csv> <recv.csv> [<start_ns> [<skip_s>]]
      Join the sender's log (n,send_ns) and the receiver's log by the counter
      (the latest send at or before each receive) and print latency p50, p99
      and max for the WHOLE window the receiver saw and for the window after
      its first <skip_s> seconds (default 3), so a warm-up is stated rather
      than silently left out. <start_ns> (CLOCK_REALTIME, ns) is when the
      operator's command started: the report says how long after it the
      first frame was received, which is where the window starts.

Sender and receiver must run on the same machine (one clock). This is NDI
send, the engine's fixed delay and NDI receive on one host, not glass to
glass. Needs GStreamer's Python bindings (PyGObject) and the NDI plugin
(ndisrc) for `receive`; `report` needs only Python.
"""
import csv
import signal
import statistics as st
import sys
import time

W, H = 1920, 1080
BITS, BX0, BY0, BS, BPITCH = 16, 20, 10, 20, 24

stop = False


def on_signal(_sig, _frame):
    global stop
    stop = True


def receive(name, logp):
    import gi

    gi.require_version("Gst", "1.0")
    from gi.repository import Gst

    signal.signal(signal.SIGINT, on_signal)
    signal.signal(signal.SIGTERM, on_signal)
    Gst.init(None)

    def start():
        p = Gst.parse_launch(
            f'ndisrc ndi-name="{name}" timeout=10000 ! ndisrcdemux name=d d.video ! queue max-size-buffers=4 ! '
            f"videoconvert ! video/x-raw,format=UYVY,width={W},height={H} ! "
            "appsink name=s sync=false emit-signals=false max-buffers=8 drop=false"
        )
        p.set_state(Gst.State.PLAYING)
        return p, p.get_by_name("s")

    # A sender that has just restarted under the same name can still be
    # announced at its old address for a while, and ndisrc then waits on a
    # dead connection without an error. Any 3 s without a frame rebuilds the
    # receiver, which looks the name up again; every rebuild is logged.
    p, s = start()
    stride = W * 2
    i = 0
    rebuilds = 0
    last = time.monotonic()
    with open(logp, "w") as log:
        log.write("i,recv_ns,counter\n")
        while not stop:
            smp = s.emit("try-pull-sample", Gst.SECOND // 4)
            if smp is None:
                if time.monotonic() - last > 3.0:
                    p.set_state(Gst.State.NULL)
                    p, s = start()
                    rebuilds += 1
                    last = time.monotonic()
                    print(f"ndi-counter-latency: no frame for 3 s after {i} frames; receiver rebuilt", flush=True)
                continue
            last = time.monotonic()
            t = time.clock_gettime_ns(time.CLOCK_REALTIME)
            b = smp.get_buffer()
            ok, m = b.map(Gst.MapFlags.READ)
            if not ok:
                continue
            d = m.data
            n = 0
            for bit in range(BITS):
                cx, cy = BX0 + bit * BPITCH + BS // 2, BY0 + BS // 2
                if d[cy * stride + cx * 2 + 1] > 125:
                    n |= 1 << bit
            b.unmap(m)
            log.write(f"{i},{t},{n}\n")
            i += 1
    p.set_state(Gst.State.NULL)
    print(f"ndi-counter-latency: received {i} frames; receiver rebuilt {rebuilds} times", flush=True)


def line(label, ms):
    if len(ms) < 2:
        return f"{label}: {len(ms)} frames, too few to report"
    x = sorted(ms)
    q = st.quantiles(x, n=100)
    return f"{label}: {len(x)} frames, p50 {st.median(x):.1f} / p99 {q[98]:.1f} / max {x[-1]:.1f} ms"


def rows(path, *cols):
    """The rows of a CSV log as int tuples; a torn last line (the writer may
    still be running) is skipped."""
    out = []
    for r in csv.DictReader(open(path)):
        try:
            out.append(tuple(int(r[c]) for c in cols))
        except (TypeError, ValueError):
            continue
    return out


def report(sendp, recvp, start_ns, skip):
    send = {}
    for n, ns in rows(sendp, "n", "send_ns"):
        send.setdefault(n & 0xFFFF, []).append(ns)
    recv = rows(recvp, "recv_ns", "counter")
    if not recv:
        print("latency: the receiver got no frames")
        return 1
    t0 = recv[0][0]
    lat = []  # (seconds since the first received frame, latency ms)
    unmatched = repeated = skipped = 0
    prev = None
    for t, c in recv:
        cands = [s for s in send.get(c, []) if s <= t]
        if cands:
            lat.append(((t - t0) / 1e9, (t - max(cands)) / 1e6))
        else:
            unmatched += 1
        if prev is not None:
            dc = (c - prev) & 0xFFFF
            if dc == 0:
                repeated += 1
            elif 1 < dc < 0x8000:
                skipped += dc - 1
        prev = c
    span = (recv[-1][0] - t0) / 1e9
    if start_ns:
        where = f"from the first frame received, {(t0 - start_ns) / 1e9:.1f} s after the command started, to the end ({span:.1f} s)"
    else:
        where = f"from the first frame received to the end ({span:.1f} s)"
    print(f"latency, sender to output receiver on this host (not glass to glass); window {where}:")
    print("  " + line("whole window", [ms for _, ms in lat]))
    print("  " + line(f"first {skip:g} s", [ms for s, ms in lat if s < skip]))
    print("  " + line(f"after the first {skip:g} s", [ms for s, ms in lat if s >= skip]))
    if lat:
        w = max(lat, key=lambda p: p[1])
        gap = max(((recv[k + 1][0] - recv[k][0]) / 1e6 for k in range(len(recv) - 1)), default=0.0)
        print(f"  worst frame {w[1]:.1f} ms at {w[0]:.2f} s into the window; longest gap between received frames {gap:.1f} ms; "
              f"counter repeated {repeated}, skipped {skipped}, unmatched {unmatched}")
    if unmatched:
        print(f"  WARNING: {unmatched} received frames had no send logged for their counter and are not in the figures")
    return 0


def main():
    a = sys.argv[1:]
    if len(a) == 3 and a[0] == "receive":
        receive(a[1], a[2])
        return 0
    if 3 <= len(a) <= 5 and a[0] == "report":
        start_ns = int(a[3]) if len(a) > 3 and a[3] not in ("", "0") else 0
        skip = float(a[4]) if len(a) > 4 else 3.0
        return report(a[1], a[2], start_ns, skip)
    print(__doc__.strip(), file=sys.stderr)
    return 2


if __name__ == "__main__":
    sys.exit(main())
