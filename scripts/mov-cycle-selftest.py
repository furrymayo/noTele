#!/usr/bin/env python3
"""scripts/mov-cycle-selftest.py: scripts/mov-cycle.py against FFmpeg's own
loop (D-071 b). Exit 0 PASS (or NOT RUN without FFmpeg), 1 FAIL.

Tiny clips made with FFmpeg and remuxed as crash-test.sh remuxes the clip
(`-an -c copy`): v210 (constant sample size), v210 with variable frame
durations, ProRes 422 HQ (a size per sample), MPEG-4 Part 2 with B-frames
(stss, ctts and an edit at a media time), v210 at 2 frames a second, v210
without an edit list. Each, and each byte surgery of one, is cycled to N
frames and compared with `ffmpeg -stream_loop K -i <that same file> -an -c
copy` cut to the same N frames, by FFmpeg itself: framemd5 of the packets
(time base, dts, pts, duration, size, hash), ffprobe's packets of that loop
written to a file (time base, pts, dts, duration, size, keyframe and
discard flags, payload hash) and the decoded frames of both files
(framemd5 after decoding). The cycled file's mvhd,
tkhd, mdhd and elst (version 0 or 1) are read here, without mov-cycle.py,
and must say what this test works out from the source's own stts, ctts and
edit: mdhd the repeated durations' sum, the others the presentation from
the edit's media time to the end of the last presented sample, rounded up
to the movie tick.

The cuts: v210 below, at and above one cycle; B-frame cuts before, inside
and after a reordered group, one short of the clip, the clip and partial
later cycles; movie timescales of 1000 and 600 against a media timescale
of 60000 (version 0 and 1); at 2 frames a second, edits just inside both
effective bounds of the edit rule with movie timescales of 1, 4 and 100000
(the end in media ticks rounded down after the last start; the end no
later than the presentation's end rounded up to a movie tick); ctts
version 1 with nonnegative offsets; and the header forms the tool must read,
by byte surgery: a 64-bit mdat size, a moov of size 0, version-1 headers,
co64 in place of stco, stsc of several entries.

Each refusal must exit 3 without a traceback and leave neither the output
nor its .tmp: the shapes D-071 names (a second track, a moov first, two
edits, an unknown stbl child, a second sample description) and the others
mov-cycle.py names, among them edits that would trim, skip or add time (a
coarse movie timescale trimming the last frame, media times off the first
presentation, an edit a tick too long, and edits just outside both bounds,
among them one ending a fraction of a media tick after the last start),
ctts without an edit list, version 1 with negative offsets or version 0
with an offset of 2^31 or more (cuts of 2, 3, 5 and 22, and constant
offsets 2^31 and 2^32 - 1), and mvhd, tkhd, mdhd and elst too short for
their version. N = 0, an output or .tmp that exists and a missing input exit 2;
a .tmp that exists is left as it was. SIGTERM and SIGINT at the .tmp's
fsync and just as its exclusive open returns exit 143 and 130 with no
output and no .tmp, and say so.

Where python3 can load GStreamer (gi, with qtdemux), one cycled v210 file is
also read through `filesrc ! decodebin ! appsink`: N frames, then end of
stream, every PTS k*1001/60000 s within 1 us and every frame's bytes those of
source frame k mod n; otherwise that leg says it is skipped and why.

Without ffmpeg and ffprobe the test prints NOT RUN and exits 0, unless
--require-ffmpeg or NOTELE_REQUIRE_FFMPEG=1 (CI, D-025) makes that a FAIL.
"""

import hashlib
import math
import os
import re
import shutil
import struct
import subprocess
import sys
import tempfile
from fractions import Fraction

HERE = os.path.dirname(os.path.abspath(__file__))
TOOL = os.path.join(HERE, "mov-cycle.py")
FAILS = []
RATE = "60000/1001"
CONTAINERS = {b"moov", b"trak", b"edts", b"mdia", b"minf", b"stbl", b"dinf"}


def check(what, ok, detail=""):
    print(f"mov-cycle-selftest: {'ok' if ok else 'FAILED'}: {what}{'' if ok else ': ' + str(detail)}")
    if not ok:
        FAILS.append(what)


def run(args, **kw):
    return subprocess.run(args, stdin=subprocess.DEVNULL, capture_output=True, text=True, **kw)


def ffmpeg(*args):
    r = run(["ffmpeg", "-hide_banner", "-loglevel", "error", "-nostdin", "-y", *args])
    if r.returncode != 0:
        raise RuntimeError(f"ffmpeg {' '.join(args)}: exit {r.returncode}: {r.stderr.strip()[-300:]}")


def framemd5(*input_args, frames=None, decode=False):
    """The time base line, then (dts, pts, duration, size, hash) of every
    packet (-c copy) or, with decode, of every decoded frame."""
    cut = ["-frames:v", str(frames)] if frames else []
    codec = [] if decode else ["-c", "copy"]
    r = run(["ffmpeg", "-hide_banner", "-loglevel", "error", "-nostdin", *input_args, "-an", *codec, *cut, "-f", "framemd5", "-"])
    if r.returncode != 0:
        return None, r.stderr.strip()[-300:]
    rows = [(line.strip(),) for line in r.stdout.splitlines() if line.startswith("#tb")]
    rows += [tuple(c.strip() for c in line.split(",")[1:]) for line in r.stdout.splitlines() if line and not line.startswith("#")]
    return rows, ""


def probe(path):
    r = run(["ffprobe", "-v", "error", "-select_streams", "v:0", "-show_entries", "stream=nb_frames,duration", "-of", "default=nw=1", path])
    return dict(line.split("=", 1) for line in r.stdout.split() if "=" in line)


def packets(path):
    """The stream's time base, then (pts, dts, duration, size, flags,
    payload hash) of every video packet, by ffprobe: the flags carry the
    keyframe and discard marks that framemd5 does not."""
    tb = run(["ffprobe", "-v", "error", "-select_streams", "v:0", "-show_entries", "stream=time_base", "-of", "csv=p=0", path])
    r = run(["ffprobe", "-v", "error", "-select_streams", "v:0", "-show_entries", "packet=pts,dts,duration,size,flags,data_hash",
             "-show_data_hash", "sha256", "-of", "csv=p=0", path])
    if r.returncode != 0 or tb.returncode != 0:
        return None
    return [("time_base", tb.stdout.strip())] + [tuple(line.split(",")) for line in r.stdout.splitlines() if line]


def cycle(src, out, frames):
    return run([sys.executable, TOOL, src, out, "--frames", str(frames)])


# --- byte surgery on a remux whose moov is the last box ----------------------------

def parse(buf, start, end):
    nodes, off = [], start
    while off < end:
        size, typ = struct.unpack_from(">I4s", buf, off)
        hl = 8
        if size == 1:
            size, hl = struct.unpack_from(">Q", buf, off + 8)[0], 16
        elif size == 0:
            size = end - off
        nodes.append([typ, parse(buf, off + hl, off + size) if typ in CONTAINERS else buf[off + hl:off + size]])
        off += size
    return nodes


def ser(nodes):
    out = b""
    for typ, c in nodes:
        p = ser(c) if isinstance(c, list) else c
        out += struct.pack(">I4s", 8 + len(p), typ) + p
    return out


def find(nodes, *path):
    """The node at <path> (types, first match at each level)."""
    for typ in path:
        node = next(n for n in nodes if n[0] == typ)
        nodes = node[1]
    return node


def top(data):
    """[(type, offset, size)] of the top-level boxes."""
    out, off = [], 0
    while off < len(data):
        size, typ = struct.unpack_from(">I4s", data, off)
        if size == 1:
            size = struct.unpack_from(">Q", data, off + 8)[0]
        elif size == 0:
            size = len(data) - off
        out.append((typ, off, size))
        off += size
    return out


def moov_of(path):
    """The moov's children of the file at <path>."""
    with open(path, "rb") as f:
        data = f.read()
    typ, off, size = top(data)[-1]
    return parse(data, off + 8, off + size)


def edit_moov(src, dst, fn, prefix_fn=None, tail=b""):
    """<dst>: <src> with fn(moov children) applied, the bytes before the
    moov through prefix_fn, and <tail> after the moov."""
    with open(src, "rb") as f:
        data = f.read()
    typ, off, size = top(data)[-1]
    assert typ == b"moov"
    moov = parse(data, off + 8, off + size)
    fn(moov)
    prefix = data[:off] if prefix_fn is None else prefix_fn(data[:off])
    with open(dst, "wb") as f:
        f.write(prefix + struct.pack(">I4s", 8 + len(ser(moov)), b"moov") + ser(moov) + tail)


def stbl(moov):
    return find(moov, b"trak", b"mdia", b"minf", b"stbl")[1]


def sample_offsets(moov):
    """Offsets and sizes of every sample, from stsc, stco and stsz."""
    st = {t: c for t, c in stbl(moov)}
    ssz, n = struct.unpack_from(">II", st[b"stsz"], 4)
    sizes = [ssz] * n if ssz else list(struct.unpack_from(f">{n}I", st[b"stsz"], 12))
    nc = struct.unpack_from(">I", st[b"stco"], 4)[0]
    chunks = struct.unpack_from(f">{nc}I", st[b"stco"], 8)
    ne = struct.unpack_from(">I", st[b"stsc"], 4)[0]
    stsc = [struct.unpack_from(">III", st[b"stsc"], 8 + 12 * i) for i in range(ne)]
    offs = []
    for e, (first, per, _) in enumerate(stsc):
        last = stsc[e + 1][0] - 1 if e + 1 < ne else nc
        for c in range(first - 1, last):
            at = chunks[c]
            for _ in range(per):
                offs.append(at)
                at += sizes[len(offs) - 1]
    return offs, sizes


def set_child(nodes, typ, payload):
    find(nodes, typ)[1] = payload


def to_v1(moov):
    """mvhd, tkhd, mdhd and elst in version 1 (64-bit times and durations)."""
    mvhd = find(moov, b"mvhd")
    c, m, ts, d = struct.unpack_from(">IIII", mvhd[1], 4)
    mvhd[1] = b"\1\0\0\0" + struct.pack(">QQIQ", c, m, ts, d) + mvhd[1][20:]
    tkhd = find(moov, b"trak", b"tkhd")
    c, m, tid, r, d = struct.unpack_from(">IIIII", tkhd[1], 4)
    tkhd[1] = b"\1" + tkhd[1][1:4] + struct.pack(">QQIIQ", c, m, tid, r, d) + tkhd[1][24:]
    mdhd = find(moov, b"trak", b"mdia", b"mdhd")
    c, m, ts, d = struct.unpack_from(">IIII", mdhd[1], 4)
    mdhd[1] = b"\1\0\0\0" + struct.pack(">QQIQ", c, m, ts, d) + mdhd[1][20:]
    elst = find(moov, b"trak", b"edts", b"elst")
    seg, mt, ri, rf = struct.unpack_from(">IiHH", elst[1], 8)
    elst[1] = b"\1\0\0\0" + struct.pack(">IQqHH", 1, seg, mt, ri, rf)


def to_co64(moov):
    nodes = stbl(moov)
    i = next(k for k, n in enumerate(nodes) if n[0] == b"stco")
    p = nodes[i][1]
    nc = struct.unpack_from(">I", p, 4)[0]
    nodes[i] = [b"co64", p[:8] + struct.pack(f">{nc}Q", *struct.unpack_from(f">{nc}I", p, 8))]


def to_chunks(moov, per_chunk):
    """The samples regrouped into chunks of per_chunk[i] samples (they lie
    back to back in the mdat), as several stsc entries."""
    offs, sizes = sample_offsets(moov)
    assert all(offs[i] + sizes[i] == offs[i + 1] for i in range(len(offs) - 1)), "samples not contiguous"
    assert sum(per_chunk) == len(offs)
    starts, s = [], 0
    for c in per_chunk:
        starts.append(offs[s])
        s += c
    entries = []
    for i, c in enumerate(per_chunk):
        if not entries or entries[-1][1] != c:
            entries.append((i + 1, c, 1))
    nodes = stbl(moov)
    set_child(nodes, b"stsc", b"\0" * 4 + struct.pack(">I", len(entries)) + b"".join(struct.pack(">III", *e) for e in entries))
    set_child(nodes, b"stco", b"\0" * 4 + struct.pack(">I", len(starts)) + struct.pack(f">{len(starts)}I", *starts))


def mdat64(prefix):
    """FFmpeg's own trick: the 8-byte `wide` before the mdat and the mdat's
    header become one 16-byte header with a 64-bit size; no offset moves."""
    boxes = top(prefix)
    for (t0, o0, s0), (t1, o1, s1) in zip(boxes, boxes[1:]):
        if t0 == b"wide" and s0 == 8 and t1 == b"mdat":
            return prefix[:o0] + struct.pack(">I4sQ", 1, b"mdat", s1 + 8) + prefix[o1 + 8:]
    raise AssertionError("no wide box before the mdat")


def movie_ts(moov, ts):
    """mvhd's timescale (version 0) set to <ts>, and the mvhd, tkhd and
    edit durations rescaled to it, rounded up as FFmpeg writes them."""
    mvhd = find(moov, b"mvhd")
    p = bytearray(mvhd[1])
    old, d = struct.unpack_from(">II", p, 12)

    def scale(v):
        return -(-v * ts // old)
    struct.pack_into(">II", p, 12, ts, scale(d))
    mvhd[1] = bytes(p)
    for path, off in (((b"trak", b"tkhd"), 20), ((b"trak", b"edts", b"elst"), 8)):
        node = find(moov, *path)
        p = bytearray(node[1])
        struct.pack_into(">I", p, off, scale(struct.unpack_from(">I", p, off)[0]))
        node[1] = bytes(p)


def set_edit(moov, segment=None, media_time=None, movie_ticks=None):
    """The one edit's segment and media time (version 0); movie_ticks also
    sets mvhd's timescale to it and the movie and track durations to the
    segment."""
    e = find(moov, b"trak", b"edts", b"elst")
    p = bytearray(e[1])
    if segment is not None:
        struct.pack_into(">I", p, 8, segment)
    if media_time is not None:
        struct.pack_into(">i", p, 12, media_time)
    e[1] = bytes(p)
    if movie_ticks is not None:
        h = find(moov, b"mvhd")
        p = bytearray(h[1])
        struct.pack_into(">II", p, 12, movie_ticks, segment)
        h[1] = bytes(p)
        h = find(moov, b"trak", b"tkhd")
        p = bytearray(h[1])
        struct.pack_into(">I", p, 20, segment)
        h[1] = bytes(p)


# Loads mov-cycle.py and sends itself <signal> at <point>: "fsync", the
# .tmp's first fsync, or "open", the moment its exclusive open returns
# (review r2, S5: between the creation and its being marked as this run's).
SIGNAL_HOOK = """import builtins, importlib.util, os, signal, sys
spec = importlib.util.spec_from_file_location("mc", sys.argv[1])
mc = importlib.util.module_from_spec(spec)
spec.loader.exec_module(mc)
sig, point = getattr(signal, sys.argv[2]), sys.argv[3]
real_fsync, real_open = os.fsync, builtins.open
def fsync(fd):
    real_fsync(fd)
    if point == "fsync":
        os.kill(os.getpid(), sig)
def open_(path, mode="r", *a, **kw):
    f = real_open(path, mode, *a, **kw)
    if point == "open" and mode == "xb":
        os.kill(os.getpid(), sig)
    return f
os.fsync = fsync
mc.open = open_
sys.exit(mc.main(sys.argv[4:]))
"""


def moov_size0(path):
    with open(path, "r+b") as f:
        data = f.read()
        typ, off, _ = top(data)[-1]
        f.seek(off)
        f.write(b"\0\0\0\0")


# --- the header durations, from this test's own reading of the tables ----------

def headers(moov):
    """{name: value} of the mvhd, tkhd, mdhd and elst fields that carry
    time, in version 0 or 1, read here without mov-cycle.py."""
    h = {}
    p = find(moov, b"mvhd")[1]
    h["movie_ts"], h["mvhd"] = struct.unpack_from(">II" if p[0] == 0 else ">IQ", p, 12 if p[0] == 0 else 20)
    p = find(moov, b"trak", b"tkhd")[1]
    h["tkhd"] = struct.unpack_from(">I" if p[0] == 0 else ">Q", p, 20 if p[0] == 0 else 28)[0]
    p = find(moov, b"trak", b"mdia", b"mdhd")[1]
    h["media_ts"], h["mdhd"] = struct.unpack_from(">II" if p[0] == 0 else ">IQ", p, 12 if p[0] == 0 else 20)
    trak = find(moov, b"trak")[1]
    if any(t == b"edts" for t, _ in trak):
        p = find(trak, b"edts", b"elst")[1]
        h["elst"], h["media_time"] = struct.unpack_from(">Ii" if p[0] == 0 else ">Qq", p, 8)
    return h


def sample_times(moov):
    """(durations, composition offsets) of every sample, from stts and ctts."""
    st = dict(stbl(moov))
    p = st[b"stts"]
    durs = []
    for i in range(struct.unpack_from(">I", p, 4)[0]):
        c, d = struct.unpack_from(">II", p, 8 + 8 * i)
        durs += [d] * c
    offs = [0] * len(durs)
    if b"ctts" in st:
        p = st[b"ctts"]
        offs = []
        for i in range(struct.unpack_from(">I", p, 4)[0]):
            c, o = struct.unpack_from(">II" if p[0] == 0 else ">Ii", p, 8 + 8 * i)
            offs += [o] * c
    return durs, offs


def expected_headers(src, frames):
    """What the cycled file's headers must say, worked out here from the
    source's own tables: mdhd the repeated durations' sum; mvhd, tkhd and
    the edit the presentation from the edit's media time to the end of the
    last presented sample, rounded up to a movie tick; the edit's media
    time kept."""
    moov = moov_of(src)
    h = headers(moov)
    durs, offs = sample_times(moov)
    n = len(durs)
    end = dts = 0
    for k in range(frames):
        end = max(end, dts + offs[k % n] + durs[k % n])
        dts += durs[k % n]
    mt = h.get("media_time", 0)
    movie = math.ceil(Fraction(end - mt) * h["movie_ts"] / h["media_ts"])
    want = {"movie_ts": h["movie_ts"], "media_ts": h["media_ts"], "mdhd": dts, "mvhd": movie, "tkhd": movie}
    if "elst" in h:
        want.update(elst=movie, media_time=mt)
    return want


# --- the legs -------------------------------------------------------------------

def same_as_stream_loop(what, src, n, frames, tmp, tag):
    """Cycle <src> (a remux, or a surgery of one) to <frames> and compare
    with -stream_loop of that same <src> (review r2, B4: a reference from an
    unmodified remux would assume the very edit equivalence under test)."""
    out = os.path.join(tmp, f"cycled-{tag}.mov")
    r = cycle(src, out, frames)
    ok = r.returncode == 0 and os.path.isfile(out)
    check(f"{what}: mov-cycle exit 0 for {frames} frames", ok, (r.returncode, r.stderr.strip()))
    if not ok:
        return None
    m = re.fullmatch(r"mov-cycle: .*: (\d+) source frames, (\d+) output frames, (\d+) bytes, moov (\d+) bytes", r.stdout.strip())
    check(f"{what}: one summary line with the counts", m is not None and int(m[1]) == n and int(m[2]) == frames
          and int(m[3]) == os.path.getsize(out), r.stdout)
    check(f"{what}: no .tmp left", not os.path.exists(out + ".tmp"))
    def first_diff(got, want):
        return next(((i, a, b) for i, (a, b) in enumerate(zip(got or [], want or [])) if a != b), (len(got or []), len(want or [])))

    got, err = framemd5("-i", out)
    want, err2 = framemd5("-stream_loop", str(frames // n + 1), "-i", src, frames=frames)
    check(f"{what}: framemd5 (time base, dts, pts, duration, size, hash) equals -stream_loop {frames // n + 1} cut to {frames}",
          got is not None and got == want and len(got) == frames + 1, err or err2 or first_diff(got, want))
    ref = os.path.join(tmp, f"loop-{tag}.mov")
    ffmpeg("-stream_loop", str(frames // n + 1), "-i", src, "-an", "-c", "copy", "-frames:v", str(frames), ref)
    got, want = packets(out), packets(ref)
    check(f"{what}: ffprobe's packets (time base, pts, dts, duration, size, keyframe and discard flags, payload hash) equal the -stream_loop file's",
          got is not None and got == want and len(got) == frames + 1, first_diff(got, want))
    got, err = framemd5("-i", out, decode=True)
    want, err2 = framemd5("-i", ref, decode=True)
    check(f"{what}: the decoded frames (time base, dts, pts, duration, size, hash) equal the -stream_loop file's",
          got is not None and got == want and len(got) == frames + 1, err or err2 or first_diff(got, want))
    pr = probe(out)
    want = expected_headers(src, frames)
    dur = Fraction(want["mdhd"], want["media_ts"])
    check(f"{what}: ffprobe nb_frames {frames}, duration {float(dur):.6f} s",
          pr.get("nb_frames") == str(frames) and abs(float(pr.get("duration", "nan")) - dur) < 2e-6, pr)
    got = headers(moov_of(out))
    check(f"{what}: mvhd, tkhd, mdhd and elst say {want}", got == want, got)
    moov = moov_of(out)
    kinds = [t for t, _ in stbl(moov)]
    check(f"{what}: the output's offsets are co64, its stsc one sample per chunk",
          b"co64" in kinds and b"stco" not in kinds
          and dict(stbl(moov))[b"stsc"][4:] == struct.pack(">IIII", 1, 1, 1, 1), kinds)
    check(f"{what}: stsd byte-identical to the input's", dict(stbl(moov))[b"stsd"] == dict(stbl(moov_of(src)))[b"stsd"])
    return out


def refused(what, src, tmp, tag, word, frames=17):
    out = os.path.join(tmp, f"refused-{tag}.mov")
    r = cycle(src, out, frames)
    check(f"refusal, {what}: exit 3 naming it ({word!r}), no traceback",
          r.returncode == 3 and word in r.stderr and "Traceback" not in r.stderr, (r.returncode, r.stderr.strip()[-400:]))
    check(f"refusal, {what}: no output and no .tmp left", not os.path.exists(out) and not os.path.exists(out + ".tmp"))


def gstreamer_leg(cycled, remux, n, frames):
    try:
        import gi
        gi.require_version("Gst", "1.0")
        gi.require_version("GstApp", "1.0")
        from gi.repository import Gst, GstApp  # noqa: F401  (GstApp: appsink's pull API)
        Gst.init(None)
    except (ImportError, ValueError) as e:
        print(f"mov-cycle-selftest: GStreamer leg skipped: python3 cannot load GStreamer's bindings ({e})")
        return
    if Gst.ElementFactory.find("qtdemux") is None:
        print("mov-cycle-selftest: GStreamer leg skipped: no qtdemux element (gst-plugins-good)")
        return

    def frames_of(path):
        p = Gst.parse_launch(f'filesrc location="{path}" ! decodebin ! appsink name=s sync=false max-buffers=8')
        s = p.get_by_name("s")
        p.set_state(Gst.State.PLAYING)
        got = []
        while True:
            smp = s.try_pull_sample(5 * Gst.SECOND)
            if smp is None:
                break
            b = smp.get_buffer()
            ok, mi = b.map(Gst.MapFlags.READ)
            got.append((b.pts, hashlib.sha256(mi.data).hexdigest() if ok else None))
            if ok:
                b.unmap(mi)
        eos = s.is_eos()
        p.set_state(Gst.State.NULL)
        return got, eos

    src, _ = frames_of(remux)
    got, eos = frames_of(cycled)
    check(f"GStreamer: the remux gives its {n} frames", len(src) == n, len(src))
    check(f"GStreamer: the cycled file gives {frames} frames, then end of stream", len(got) == frames and eos, (len(got), eos))
    bad_pts = [k for k, (pts, _) in enumerate(got) if abs(pts - k * 1001 * 10**9 // 60000) > 1000]
    check("GStreamer: every PTS is k*1001/60000 s within 1 us", not bad_pts, bad_pts[:5])
    bad = [k for k, (_, h) in enumerate(got) if len(src) == n and h != src[k % n][1]]
    check(f"GStreamer: every frame's bytes are source frame k mod {n}'s", not bad and len(src) == n, bad[:5])


def main():
    require = "--require-ffmpeg" in sys.argv[1:] or os.environ.get("NOTELE_REQUIRE_FFMPEG") == "1"
    if not (shutil.which("ffmpeg") and shutil.which("ffprobe")):
        if require:
            print("mov-cycle-selftest: FAIL: ffmpeg/ffprobe not found and FFmpeg is required (CI, D-025)")
            return 1
        print("mov-cycle-selftest: NOT RUN: ffmpeg/ffprobe not installed (bootstrap tier 2; CI installs it, D-025)")
        return 0
    tmp = tempfile.mkdtemp(prefix="mov-cycle-selftest.")
    try:
        j = lambda name: os.path.join(tmp, name)  # noqa: E731
        lavfi = ["-f", "lavfi", "-i", f"testsrc2=size=128x72:rate={RATE}"]
        ffmpeg(*lavfi, "-frames:v", "5", "-c:v", "v210", j("v210.mov"))
        ffmpeg(*lavfi, "-frames:v", "5", "-vf", "settb=1/60000,setpts=N*1001+gte(N\\,2)*1001+gte(N\\,4)*2002",
               "-fps_mode", "passthrough", "-video_track_timescale", "60000", "-c:v", "v210", j("vfr.mov"))
        ffmpeg(*lavfi, "-frames:v", "7", "-c:v", "prores_ks", "-profile:v", "3", "-pix_fmt", "yuv422p10le", j("prores.mov"))
        ffmpeg(*lavfi, "-frames:v", "9", "-c:v", "mpeg4", "-bf", "2", "-g", "4", j("bframes.mov"))
        for c in ("v210", "vfr", "prores", "bframes"):
            ffmpeg("-i", j(f"{c}.mov"), "-an", "-c", "copy", j(f"{c}-remux.mov"))
        v210 = j("v210-remux.mov")

        # The fixtures are what the legs claim.
        st = dict(stbl(moov_of(v210)))
        check("fixture: the v210 remux has a constant stsz, stco, one stsc entry", struct.unpack_from(">I", st[b"stsz"], 4)[0] > 0
              and b"stco" in st and struct.unpack_from(">I", st[b"stsc"], 4)[0] == 1, list(st))
        st = dict(stbl(moov_of(j("prores-remux.mov"))))
        sizes = struct.unpack_from(">7I", st[b"stsz"], 12) if struct.unpack_from(">I", st[b"stsz"], 4)[0] == 0 else ()
        check("fixture: the ProRes remux has a size per sample, not all equal", len(set(sizes)) > 1, sizes)
        st = dict(stbl(moov_of(j("bframes-remux.mov"))))
        check("fixture: the B-frame remux has stss and ctts", b"stss" in st and b"ctts" in st, list(st))
        vfr_rows, _ = framemd5("-i", j("vfr-remux.mov"))
        check("fixture: the variable-duration remux has unequal durations", vfr_rows and len({r[2] for r in vfr_rows[1:]}) > 1, vfr_rows)

        # FFmpeg's loop, packet for packet.
        cycled = same_as_stream_loop("v210, 5 frames to 17 (a partial last cycle)", v210, 5, 17, tmp, "v210-17")
        same_as_stream_loop("v210, 5 frames to 3 (less than one cycle)", v210, 5, 3, tmp, "v210-3")
        same_as_stream_loop("v210, 5 frames to 5 (one whole cycle)", v210, 5, 5, tmp, "v210-5")
        same_as_stream_loop("v210 with variable durations, 5 frames to 13", j("vfr-remux.mov"), 5, 13, tmp, "vfr-13")
        same_as_stream_loop("ProRes (stsz per sample), 7 frames to 31", j("prores-remux.mov"), 7, 31, tmp, "prores-31")
        # MPEG-4 with B-frames (stss, ctts, an edit at media time 1001), in
        # decode order I0 P3 B1 B2 P6 B4 B5 I8 P7: cuts before, inside and
        # after a reordered group, one short of the clip, the clip, and
        # partial later cycles. A cut's presentation ends on its latest
        # presented frame, not its last decoded one (review r1, B2).
        bf = j("bframes-remux.mov")
        for frames in (1, 2, 3, 4, 5, 8, 9, 10, 22):
            same_as_stream_loop(f"MPEG-4 with B-frames (stss, ctts, edit media time), 9 frames to {frames}", bf, 9, frames, tmp, f"bf-{frames}")

        # A movie timescale that is not the media's, the rescale not whole
        # (review r1, S1): 1000 and 600 against the media's 60000.
        for ts in (1000, 600):
            edit_moov(v210, j(f"s-ts{ts}.mov"), lambda m, ts=ts: movie_ts(m, ts))
            same_as_stream_loop(f"v210, movie timescale {ts}, 5 frames to 17", j(f"s-ts{ts}.mov"), 5, 17, tmp, f"ts{ts}")
        edit_moov(v210, j("s-ts1000-v1.mov"), lambda m: (movie_ts(m, 1000), to_v1(m)))
        same_as_stream_loop("v210, movie timescale 1000, version-1 headers, 5 frames to 17", j("s-ts1000-v1.mov"), 5, 17, tmp, "ts1000-v1")
        edit_moov(bf, j("s-bf-ts1000.mov"), lambda m: movie_ts(m, 1000))
        for frames in (2, 10):
            same_as_stream_loop(f"MPEG-4 with B-frames, movie timescale 1000, 9 frames to {frames}", j("s-bf-ts1000.mov"),
                                9, frames, tmp, f"bf-ts1000-{frames}")
        # A clip at 2 frames a second with a movie timescale of 1 tick a
        # second: its 2.5 s shown by an edit of 3 ticks (the end rounded up
        # to a tick) is exact; 2 ticks would trim the fifth frame (below).
        ffmpeg("-f", "lavfi", "-i", "testsrc2=size=128x72:rate=2", "-frames:v", "5", "-c:v", "v210", j("two.mov"))
        ffmpeg("-i", j("two.mov"), "-an", "-c", "copy", j("two-remux.mov"))
        edit_moov(j("two-remux.mov"), j("s-two-3.mov"), lambda m: set_edit(m, segment=3, movie_ticks=1))
        same_as_stream_loop("2 fps, movie timescale 1, an edit of 3 ticks over 2.5 s, 5 frames to 17", j("s-two-3.mov"),
                            5, 17, tmp, "two-3")
        # The edit's end at both effective bounds (review r2, B4), a movie
        # timescale coarser (1, 4) and finer (100000) than the 2 fps clip's
        # media timescale (16384; its last sample starts at 32768 and ends at
        # 40960): the end in media ticks, rounded down, must be after 32768,
        # and the end no later than 40960 rounded up to a movie tick. Each
        # accepted edit against -stream_loop of that same edited source;
        # the refused ones are below.
        def two_edit(name, ts, seg, v1=False):
            edit_moov(j("two-remux.mov"), j(name), lambda m: (set_edit(m, segment=seg, movie_ticks=ts), to_v1(m) if v1 else None))
            return j(name)
        for ts, seg, v1 in ((4, 9, False), (4, 10, False), (100000, 200007, False), (100000, 200007, True), (100000, 249999, False),
                            (100000, 250000, False), (100000, 250000, True)):
            form = "version 1" if v1 else "version 0"
            same_as_stream_loop(f"2 fps, movie timescale {ts}, an edit of {seg} ticks ({form}), 5 frames to 17",
                                two_edit(f"s-two-{ts}-{seg}-{int(v1)}.mov", ts, seg, v1), 5, 17, tmp, f"two-{ts}-{seg}-{int(v1)}")
        # No edit list at all, without ctts.
        ffmpeg(*lavfi, "-frames:v", "5", "-c:v", "v210", "-use_editlist", "0", j("v210-noedit.mov"))
        check("fixture: the no-edit v210 clip has no edts", b"edts" not in [t for t, _ in find(moov_of(j("v210-noedit.mov")), b"trak")[1]])
        same_as_stream_loop("v210 without an edit list, 5 frames to 17", j("v210-noedit.mov"), 5, 17, tmp, "noedit")
        # ctts version 1 with offsets that are all nonnegative: accepted.
        edit_moov(bf, j("s-bf-v1.mov"), lambda m: find(stbl(m), b"ctts").__setitem__(1, b"\1" + find(stbl(m), b"ctts")[1][1:]))
        for frames in (2, 3, 22):
            same_as_stream_loop(f"MPEG-4 with B-frames, ctts version 1, nonnegative, 9 frames to {frames}", j("s-bf-v1.mov"), 9, frames, tmp,
                                f"bf-v1-{frames}")

        # The header forms the tool must read, by surgery on the v210 remux.
        edit_moov(v210, j("s-mdat64.mov"), lambda m: None, prefix_fn=mdat64)
        same_as_stream_loop("a 64-bit mdat size", j("s-mdat64.mov"), 5, 17, tmp, "mdat64")
        shutil.copy(v210, j("s-size0.mov"))
        moov_size0(j("s-size0.mov"))
        same_as_stream_loop("a moov of size 0 (to the end of the file)", j("s-size0.mov"), 5, 17, tmp, "size0")
        edit_moov(v210, j("s-v1.mov"), to_v1)
        same_as_stream_loop("version-1 mvhd, tkhd, mdhd and elst", j("s-v1.mov"), 5, 17, tmp, "v1")
        edit_moov(v210, j("s-co64.mov"), to_co64)
        same_as_stream_loop("co64 in the input", j("s-co64.mov"), 5, 17, tmp, "co64")
        edit_moov(v210, j("s-chunks.mov"), lambda m: to_chunks(m, [2, 2, 1]))
        same_as_stream_loop("an stsc of two entries (chunks of 2, 2 and 1 samples)", j("s-chunks.mov"), 5, 17, tmp, "chunks")
        edit_moov(j("prores-remux.mov"), j("s-prores-chunks.mov"), lambda m: (to_chunks(m, [3, 1, 1, 2]), to_co64(m)))
        same_as_stream_loop("ProRes in chunks of 3, 1, 1 and 2 samples, co64", j("s-prores-chunks.mov"),
                            7, 31, tmp, "prores-chunks")

        # Every refusal fires, and leaves nothing behind.
        ffmpeg(*lavfi, "-f", "lavfi", "-i", "sine=frequency=1000:sample_rate=48000", "-frames:v", "5", "-shortest",
               "-c:v", "v210", "-c:a", "pcm_s16le", j("av.mov"))
        refused("a second track (audio)", j("av.mov"), tmp, "audio", "2 tracks")
        ffmpeg("-i", v210, "-an", "-c", "copy", "-movflags", "+faststart", j("faststart.mov"))
        refused("-movflags +faststart (moov first)", j("faststart.mov"), tmp, "faststart", "not the last top-level box")
        edit_moov(v210, j("r-tail.mov"), lambda m: None, tail=struct.pack(">I4s", 8, b"free"))
        refused("a box after the moov", j("r-tail.mov"), tmp, "tail", "not the last top-level box")

        def two_edits(m):
            e = find(m, b"trak", b"edts", b"elst")
            e[1] = e[1][:4] + struct.pack(">I", 2) + e[1][8:20] + e[1][8:20]
        edit_moov(v210, j("r-elst2.mov"), two_edits)
        refused("a two-entry edit list", j("r-elst2.mov"), tmp, "elst2", "2 entries")

        def rate2(m):
            e = find(m, b"trak", b"edts", b"elst")
            e[1] = e[1][:16] + struct.pack(">HH", 2, 0)
        edit_moov(v210, j("r-rate.mov"), rate2)
        refused("an edit at rate 2", j("r-rate.mov"), tmp, "rate", "not 1")

        def half_edit(m):
            e = find(m, b"trak", b"edts", b"elst")
            e[1] = e[1][:8] + struct.pack(">I", struct.unpack_from(">I", e[1], 8)[0] // 2) + e[1][12:]
        edit_moov(v210, j("r-halfedit.mov"), half_edit)
        refused("an edit of half the clip", j("r-halfedit.mov"), tmp, "halfedit", "would trim sample")

        # The one edit must show every sample once (review r1, B1): a
        # coarse movie timescale trimming the last frame, media times that
        # skip or add a start, an edit a tick past the rounded-up end.
        edit_moov(j("two-remux.mov"), j("r-two-2.mov"), lambda m: set_edit(m, segment=2, movie_ticks=1))
        refused("2 fps, movie timescale 1, an edit of 2 ticks over 2.5 s", j("r-two-2.mov"), tmp, "two-2", "would trim sample 5")
        edit_moov(v210, j("r-coarse0.mov"), lambda m: set_edit(m, segment=0, movie_ticks=1))
        refused("movie timescale 1, an edit of 0 ticks", j("r-coarse0.mov"), tmp, "coarse0", "would trim sample 5")
        for mt, word in ((1, "would skip sample 1"), (1001, "would skip sample 1"), (2002, "would skip sample 1"), (-2, "would add time before")):
            edit_moov(v210, j(f"r-mt{mt}.mov"), lambda m, mt=mt: set_edit(m, media_time=mt))
            refused(f"v210, the edit at media time {mt}", j(f"r-mt{mt}.mov"), tmp, f"mt{mt}", word)
        for mt, word in ((0, "would add time before sample 1"), (2002, "would skip sample")):
            edit_moov(bf, j(f"r-bf-mt{mt}.mov"), lambda m, mt=mt: set_edit(m, media_time=mt))
            refused(f"B-frames, the edit at media time {mt}, not the first presentation's 1001", j(f"r-bf-mt{mt}.mov"), tmp, f"bf-mt{mt}", word)

        def one_tick_long(m):
            e = find(m, b"trak", b"edts", b"elst")
            set_edit(m, segment=struct.unpack_from(">I", e[1], 8)[0] + 1)
        edit_moov(v210, j("r-long.mov"), one_tick_long)
        refused("an edit one movie tick past the rounded-up end", j("r-long.mov"), tmp, "long", "would add time after")
        # ctts the tool cannot loop exactly: without an edit list, and
        # version 1 with negative offsets (FFmpeg's demuxer leaves the last
        # entry out of its decode-time shift, so a cut ending on one demuxes
        # with other decode times than -stream_loop's cut).
        ffmpeg(*lavfi, "-frames:v", "9", "-c:v", "mpeg4", "-bf", "2", "-g", "4", "-use_editlist", "0", j("bf-noedit.mov"))
        refused("ctts without an edit list", j("bf-noedit.mov"), tmp, "bf-noedit", "ctts without an edit list")
        ffmpeg(*lavfi, "-frames:v", "9", "-c:v", "mpeg4", "-bf", "2", "-g", "4", "-movflags", "+negative_cts_offsets", j("bf-signed.mov"))
        refused("ctts version 1 with negative offsets", j("bf-signed.mov"), tmp, "bf-signed", "negative composition offsets", frames=2)
        # The same offsets as version 0, the high bit set (review r2, B5):
        # headers and edit consistent with the unsigned reading (version 1,
        # 64-bit), the edit at its first presentation; and version 0 tables
        # of one constant offset at 2^31 and at 2^32 - 1.

        def highbit(m):
            c = find(stbl(m), b"ctts")
            c[1] = b"\0" + c[1][1:]
            to_v1(m)
            durs, offs = sample_times(m)
            dts = end = 0
            first = None
            for d, o in zip(durs, offs):
                first = dts + o if first is None else min(first, dts + o)
                end = max(end, dts + o + d)
                dts += d
            for path, off in (((b"mvhd",), 24), ((b"trak", b"tkhd"), 28), ((b"trak", b"edts", b"elst"), 8)):
                h = find(m, *path)
                q = bytearray(h[1])
                struct.pack_into(">Q", q, off, end - first)
                h[1] = bytes(q)
            h = find(m, b"trak", b"edts", b"elst")
            q = bytearray(h[1])
            struct.pack_into(">q", q, 16, first)
            h[1] = bytes(q)
        edit_moov(j("bf-signed.mov"), j("r-highbit.mov"), highbit)
        check("fixture: the high-bit clip's ctts is version 0 with an offset of 2^31 or more",
              find(stbl(moov_of(j("r-highbit.mov"))), b"ctts")[1][0] == 0 and max(sample_times(moov_of(j("r-highbit.mov")))[1]) >= 1 << 31)
        for frames in (2, 3, 5, 22):
            refused(f"ctts version 0 with high-bit offsets, consistent headers, 9 frames to {frames}", j("r-highbit.mov"), tmp, f"highbit-{frames}",
                    "2^31 or more", frames=frames)
        for c in (0x80000000, 0xFFFFFFFF):
            edit_moov(bf, j(f"r-ctts-{c:x}.mov"),
                      lambda m, c=c: find(stbl(m), b"ctts").__setitem__(1, b"\0\0\0\0" + struct.pack(">III", 1, 9, c)))
            refused(f"ctts version 0, one offset 0x{c:x} for every sample", j(f"r-ctts-{c:x}.mov"), tmp, f"ctts-{c:x}", "2^31 or more")
        # The edit's end past either effective bound (B4 above): at or below
        # the last start in media ticks rounded down, the reviewer's
        # 200001/100000 s in both header versions, or a tick past the
        # rounded-up end.
        for ts, seg, v1, word in ((1, 4, False, "would add time after"), (4, 8, False, "would trim sample 5"),
                                  (4, 11, False, "would add time after"), (100000, 200000, False, "would trim sample 5"),
                                  (100000, 200001, False, "once read in the media timescale"),
                                  (100000, 200001, True, "once read in the media timescale"),
                                  (100000, 200006, False, "once read in the media timescale"), (100000, 250001, False, "would add time after")):
            refused(f"2 fps, movie timescale {ts}, an edit of {seg} ticks ({'version 1' if v1 else 'version 0'})",
                    two_edit(f"r-two-{ts}-{seg}-{int(v1)}.mov", ts, seg, v1), tmp, f"two-{ts}-{seg}-{int(v1)}", word)

        # Headers too short for their version (review r1, S2): empty, and
        # one byte short of the last field read.
        for typ, path, need in ((b"mvhd", (b"mvhd",), 20), (b"tkhd", (b"trak", b"tkhd"), 24), (b"mdhd", (b"trak", b"mdia", b"mdhd"), 20),
                                (b"elst", (b"trak", b"edts", b"elst"), 20)):
            for cut in (0, need - 1):
                tag = f"short-{typ.decode()}-{cut}"
                edit_moov(v210, j(f"r-{tag}.mov"), lambda m, path=path, cut=cut: find(m, *path).__setitem__(1, find(m, *path)[1][:cut]))
                refused(f"{typ.decode()} of {cut} bytes", j(f"r-{tag}.mov"), tmp, tag, "too short")
        edit_moov(v210, j("r-sdtp.mov"), lambda m: stbl(m).append([b"sdtp", b"\0" * 4 + b"\x20" * 5]))
        refused("an unknown stbl child (sdtp)", j("r-sdtp.mov"), tmp, "sdtp", "does not rewrite: sdtp")

        def two_descriptions(m):
            s = find(m, b"trak", b"mdia", b"minf", b"stbl", b"stsd")
            s[1] = s[1][:4] + struct.pack(">I", 2) + s[1][8:] + s[1][8:]
        edit_moov(v210, j("r-stsd2.mov"), two_descriptions)
        refused("a second sample description", j("r-stsd2.mov"), tmp, "stsd2", "2 sample descriptions")

        def description2(m):
            s = find(m, b"trak", b"mdia", b"minf", b"stbl", b"stsc")
            s[1] = s[1][:16] + struct.pack(">I", 2)
        edit_moov(v210, j("r-sdi2.mov"), description2)
        refused("a chunk naming sample description 2", j("r-sdi2.mov"), tmp, "sdi2", "sample description 2")

        def sound(m):
            h = find(m, b"trak", b"mdia", b"hdlr")
            h[1] = h[1][:8] + b"soun" + h[1][12:]
        edit_moov(v210, j("r-soun.mov"), sound)
        refused("the one track not video", j("r-soun.mov"), tmp, "soun", "not video")
        edit_moov(v210, j("r-mdat2.mov"), lambda m: None, prefix_fn=lambda p: p + struct.pack(">I4s", 8, b"mdat"))
        refused("a second mdat", j("r-mdat2.mov"), tmp, "mdat2", "2 mdat boxes")
        edit_moov(v210, j("r-nomdat.mov"), lambda m: None, prefix_fn=lambda p: p.replace(b"mdat", b"free", 1))
        refused("no mdat", j("r-nomdat.mov"), tmp, "nomdat", "0 mdat boxes")
        edit_moov(v210, j("r-mvex.mov"), lambda m: m.append([b"mvex", []]))
        refused("mvex (a fragmented file)", j("r-mvex.mov"), tmp, "mvex", "fragmented")

        def outside(m):
            s = find(m, b"trak", b"mdia", b"minf", b"stbl", b"stco")
            s[1] = s[1][:8] + struct.pack(">I", struct.unpack_from(">I", s[1], 8)[0] + 1_000_000)
        edit_moov(v210, j("r-outside.mov"), outside)
        refused("a sample outside the mdat", j("r-outside.mov"), tmp, "outside", "not inside the mdat")

        def short_stts(m):
            s = find(m, b"trak", b"mdia", b"minf", b"stbl", b"stts")
            s[1] = s[1][:8] + struct.pack(">II", 4, 1001)
        edit_moov(v210, j("r-stts.mov"), short_stts)
        refused("stts of 4 samples, stsz of 5", j("r-stts.mov"), tmp, "stts", "describes 4 samples")
        data = open(v210, "rb").read()
        with open(j("r-cut.mov"), "wb") as f:
            f.write(data[:-10])
        refused("a file cut 10 bytes short", j("r-cut.mov"), tmp, "cut", "past")
        # A moov over 4 GiB: a sparse file, whose moov header claims it.
        with open(j("r-big.mov"), "wb") as f:
            t = top(data)[-1]
            f.write(data[:t[1]] + struct.pack(">I4sQ", 1, b"moov", (4 << 30) + 16))
            f.truncate(t[1] + (4 << 30) + 16)
        refused("a moov over 4 GiB (sparse file)", j("r-big.mov"), tmp, "big", "over 4 GiB")
        os.unlink(j("r-big.mov"))

        # Usage and unreadable input: exit 2, nothing left.
        out = j("u-zero.mov")
        r = cycle(v210, out, 0)
        check("N = 0: exit 2", r.returncode == 2, (r.returncode, r.stderr.strip()))
        check("N = 0: no output and no .tmp left", not os.path.exists(out) and not os.path.exists(out + ".tmp"))
        r = cycle(j("missing.mov"), j("u-missing.mov"), 17)
        check("a missing input: exit 2", r.returncode == 2 and "unreadable" in r.stderr, (r.returncode, r.stderr.strip()))
        check("a missing input: nothing left", not os.path.exists(j("u-missing.mov")) and not os.path.exists(j("u-missing.mov.tmp")))
        with open(j("u-exists.mov"), "wb") as f:
            f.write(b"keep")
        r = cycle(v210, j("u-exists.mov"), 17)
        check("an output that exists: exit 2, the file untouched", r.returncode == 2 and open(j("u-exists.mov"), "rb").read() == b"keep",
              (r.returncode, r.stderr.strip()))

        # SIGTERM and SIGINT while the .tmp is open unwind through its
        # cleanup; a .tmp that is already there is a usage error and is
        # never written or removed (review r1, S3).
        hook = j("signal-hook.py")
        with open(hook, "w") as f:
            f.write(SIGNAL_HOOK)
        for point, where in (("fsync", "at the .tmp's fsync"), ("open", "just as the .tmp's exclusive open returns")):
            for sig, code in (("SIGTERM", 143), ("SIGINT", 130)):
                out = j(f"sig-{point}-{sig}.mov")
                r = run([sys.executable, hook, TOOL, sig, point, v210, out, "--frames", "17"])
                check(f"{sig} {where}: exit {code}, no output and no .tmp, and it says so",
                      r.returncode == code and not os.path.exists(out) and not os.path.exists(out + ".tmp")
                      and f"no {out} and no {out}.tmp" in r.stderr, (r.returncode, r.stderr.strip()[-300:]))
        for what, src in (("a good input", v210), ("a missing input", j("missing.mov"))):
            out = j(f"u-tmp-{len(what)}.mov")
            with open(out + ".tmp", "wb") as f:
                f.write(b"an earlier run's")
            r = cycle(src, out, 17)
            check(f"a .tmp already there, {what}: exit 2, the .tmp untouched, no output",
                  r.returncode == 2 and open(out + ".tmp", "rb").read() == b"an earlier run's" and not os.path.exists(out),
                  (r.returncode, r.stderr.strip()[-300:]))

        if cycled:
            gstreamer_leg(cycled, v210, 5, 17)
    except Exception as e:  # noqa: BLE001  (a fixture that could not be made is a failure, never a traceback)
        check("fixtures could be made", False, repr(e))
    finally:
        shutil.rmtree(tmp, ignore_errors=True)
    if FAILS:
        print(f"mov-cycle-selftest: FAIL ({len(FAILS)} cases)")
        return 1
    print("mov-cycle-selftest: PASS")
    return 0


if __name__ == "__main__":
    sys.exit(main())
