#!/usr/bin/env python3
"""scripts/hil/ndi-test-sender.py: a test NDI sender for the bench (not part
of the engine; nothing at runtime depends on it).

Publishes a 1080p59.94 clip as a live NDI sender, looping, 8-bit UYVY
BT.709, with a 16-bit frame counter burned into the top-left corner (16
squares of 20x20 px from x = 20, y = 10, white = 1), and logs, for every
frame handed to `ndisink`, its scheduled timestamp on the pipeline's
realtime (CLOCK_REALTIME) clock, `base + pts`: when the frame is due, not a
measured transmission time. A receiver on the same machine compares it with
its own arrival times frame by frame. Used by scripts/hil/first-use-dryrun.sh
to feed the synthetic venue's clip into the engine (docs/RUNBOOK.md §6).

  ndi-test-sender.py <clip.mov> <ndi-name> <seconds> [<send-log.csv> [append]]

The whole clip is decoded into memory first (about 4 MB a frame), so the
sender does no decoding while it runs. <seconds> 0 sends until stopped.
`append` adds to an existing send log instead of replacing it (the header
only when it is empty): crash-test.sh --ndi-reconnect-at-s restarts the
sender on the same log, so its checks see one log that keeps growing.
Needs GStreamer's Python bindings (PyGObject) and the NDI plugin (ndisink).
"""
import signal
import sys
import threading
import time

import gi

gi.require_version("Gst", "1.0")
from gi.repository import Gst  # noqa: E402

W, H = 1920, 1080
FPS_N, FPS_D = 60000, 1001
BITS, BX0, BY0, BS, BPITCH = 16, 20, 10, 20, 24

stop = False


def on_signal(_sig, _frame):
    global stop
    stop = True


def load_frames(path):
    p = Gst.parse_launch(
        f'filesrc location="{path}" ! qtdemux ! decodebin ! videoconvert ! '
        f"video/x-raw,format=UYVY,width={W},height={H} ! appsink name=s sync=false"
    )
    s = p.get_by_name("s")
    p.set_state(Gst.State.PLAYING)
    frames = []
    while True:
        smp = s.emit("pull-sample")
        if smp is None:
            break
        b = smp.get_buffer()
        ok, m = b.map(Gst.MapFlags.READ)
        if ok:
            frames.append(bytes(m.data))
            b.unmap(m)
    p.set_state(Gst.State.NULL)
    return frames


def stamp(frame, n):
    f = bytearray(frame)
    stride = W * 2
    for b in range(BITS):
        y_val = 235 if (n >> b) & 1 else 16
        x0 = BX0 + b * BPITCH
        quad = bytes([128, y_val, 128, y_val])
        for y in range(BY0, BY0 + BS):
            o = y * stride + x0 * 2
            f[o:o + BS * 2] = quad * (BS // 2)
    return bytes(f)


def main():
    if len(sys.argv) < 4:
        print(__doc__, file=sys.stderr)
        return 2
    clip, name, secs = sys.argv[1], sys.argv[2], float(sys.argv[3])
    logp = sys.argv[4] if len(sys.argv) > 4 else None
    append = len(sys.argv) > 5 and sys.argv[5] == "append"
    if len(sys.argv) > 5 and not append:
        print(__doc__, file=sys.stderr)
        return 2
    signal.signal(signal.SIGTERM, on_signal)
    signal.signal(signal.SIGINT, on_signal)
    Gst.init(None)
    frames = load_frames(clip)
    if not frames:
        print(f"ndi-test-sender: no frames decoded from {clip}", file=sys.stderr)
        return 1
    print(f"ndi-test-sender: loaded {len(frames)} frames; sending as \"{name}\"", flush=True)
    clock = Gst.SystemClock.obtain()
    clock.set_property("clock-type", Gst.ClockType.REALTIME)
    p = Gst.parse_launch(
        f"appsrc name=a is-live=true format=time block=true max-bytes={W * H * 2 * 3} "
        f"caps=video/x-raw,format=UYVY,width={W},height={H},framerate={FPS_N}/{FPS_D},"
        f"interlace-mode=progressive,colorimetry=bt709 ! "
        f'ndisink name=k ndi-name="{name}" sync=true'
    )
    p.use_clock(clock)
    a = p.get_by_name("a")
    bus = p.get_bus()
    if p.set_state(Gst.State.PLAYING) == Gst.StateChangeReturn.FAILURE:
        m = bus.pop_filtered(Gst.MessageType.ERROR)
        why = m.parse_error()[0].message if m is not None else "no error message"
        p.set_state(Gst.State.NULL)
        print(f"ndi-test-sender: the NDI sender did not start: {why}", file=sys.stderr, flush=True)
        return 3
    # A pipeline error (the NDI runtime not found, for one) stops streaming;
    # push-buffer (block=true) would then wait for ever inside GStreamer, where
    # SIGTERM is never acted on, and the sender outlived its session (card
    # t_6b752483). This thread reports the error and stops the pipeline, which
    # returns the blocked push.
    failed = []

    def watch_bus():
        while True:
            m = bus.timed_pop_filtered(200 * Gst.MSECOND, Gst.MessageType.ERROR)
            if m is not None:
                failed.append(f"{m.src.get_name()}: {m.parse_error()[0].message}")
                p.set_state(Gst.State.NULL)
                return

    threading.Thread(target=watch_bus, daemon=True).start()
    dur = Gst.util_uint64_scale(Gst.SECOND, FPS_D, FPS_N)
    total = int(secs * FPS_N / FPS_D) if secs > 0 else None
    # Line-buffered: a crash run checks that this log keeps growing.
    log = open(logp, "a" if append else "w", buffering=1) if logp else None
    if log and log.tell() == 0:
        log.write("n,send_ns\n")
    base = None
    n = 0
    while not stop and (total is None or n < total):
        buf = Gst.Buffer.new_wrapped(stamp(frames[n % len(frames)], n & 0xFFFF))
        pts = Gst.util_uint64_scale(n, Gst.SECOND * FPS_D, FPS_N)
        buf.pts = pts
        buf.duration = dur
        if a.emit("push-buffer", buf) != Gst.FlowReturn.OK:
            print("ndi-test-sender: push failed", flush=True)
            break
        if base is None or n % 600 == 0:
            base = p.get_base_time()
        if log:
            log.write(f"{n},{base + pts}\n")
        n += 1
    a.emit("end-of-stream")
    time.sleep(0.5)
    p.set_state(Gst.State.NULL)
    if log:
        log.close()
    print(f"ndi-test-sender: sent {n} frames", flush=True)
    if failed:
        print(f"ndi-test-sender: stopped by a pipeline error: {failed[0]}", file=sys.stderr, flush=True)
        return 3
    return 0


if __name__ == "__main__":
    sys.exit(main())
