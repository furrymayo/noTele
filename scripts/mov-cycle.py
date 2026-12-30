#!/usr/bin/env python3
"""scripts/mov-cycle.py: a QuickTime clip played as a long file (D-071 a, b).

Usage: mov-cycle.py <in.mov> <out.mov> --frames N

Writes <out.mov>: the bytes of <in.mov> before its `moov`, unchanged, then a
new `moov` whose one video track lists N samples, sample k pointing at the
bytes, duration, composition offset and sync flag of clip sample k mod n in
the file's own `mdat`. Nothing is decoded and no frame is copied twice: the
file is the clip plus the new sample table.

What the new `moov` changes, and nothing else (D-071 b): in the track's
`stbl`, `stts` (the clip's durations repeated, run-length coded), `stsz`
(a constant size stays constant, otherwise the sizes repeated), `stsc` (one
sample per chunk), `co64` (each sample's offset, repeated; it takes the
place of the input's `stco` or `co64`) and `stss` / `ctts` repeated if the
clip has them; `mdhd`'s duration becomes the new decode duration (the
repeated durations' sum) and `mvhd`'s, `tkhd`'s and a single `elst`
entry's segment the new edited presentation (from the edit's media time to
the end of the last presented sample, which with `ctts` need not be the
last decoded one), rounded up to the movie timescale; the edit's media time
and rate are kept. Every other box, `stsd` included, is copied byte for
byte.

It refuses (exit 3) any input it cannot rewrite exactly, naming the reason:
- not exactly one track, or that track not video; more than one sample
  description, or a chunk naming another;
- an `stbl` child other than those above, or one of them twice; `ctts`
  version 1 with a negative offset, or version 0 with an offset of 2^31 or
  more (FFmpeg's demuxer then reads a cut with other decode times); `ctts`
  without an edit list;
- an edit list with other than one entry, an empty edit, a rate other than
  1, or an edit that does not present every sample once: its media time
  must be the earliest sample's presentation start (0 without `ctts`) and
  its end, computed exactly, after the latest sample's start, also when
  read in media ticks rounded down, and no later than the presentation's
  end rounded up to the next movie tick (the refusal names the sample it
  would trim, skip or add time to);
- a `moov` that is not the last top-level box, is over 4 GiB, or holds
  `mvex` (a fragmented file); more or fewer than one `mdat`;
- sample tables that disagree on the sample count or place a sample outside
  the `mdat`; a new duration that does not fit a version-0 header;
- a box whose size runs past its parent, or a header too short for the
  fields its version has.

Only the box headers and the `moov` are read; the bytes before the `moov`
are copied in chunks into <out.mov>.tmp (created exclusively), the new
`moov` is appended, the file is synced, read back and verified (N samples,
each equal to clip sample k mod n and inside the one `mdat`, `stsd`
byte-identical to the input's, and every header duration recomputed from
the written tables, not from the plan), and only then renamed to <out.mov>.
On a refusal, an error, SIGTERM or SIGINT the .tmp this run created is
removed (the two signals are held while it is created, so none falls
between its creation and its being marked as this run's) and <out.mov> is not made (a signal after the rename leaves the
finished, verified <out.mov>). SIGKILL or a power loss while writing can
leave <out.mov>.tmp; this tool never takes it for output and never writes
or removes a .tmp it did not create: the next run with that output exits 2
until it is removed. Standard library only.

Exit: 0 written and verified (one summary line on stdout); 1 the output
could not be written (an OS error); 2 usage error (N below 1, <out.mov> or
<out.mov>.tmp already there) or unreadable input; 3 refused, or the output
failed its verification (the reason on stderr); 130 / 143 SIGINT / SIGTERM.
"""

import argparse
import array
import os
import signal
import struct
import sys

MAX_MOOV = 4 << 30                 # bytes: a larger moov is refused
COPY_CHUNK = 8 << 20               # bytes per read while copying the prefix
STBL_KNOWN = (b"stsd", b"stts", b"ctts", b"stss", b"stsc", b"stsz", b"stco", b"co64")
PATH = (b"moov", b"trak", b"edts", b"mdia", b"minf")   # the containers on the way to what is rewritten


class Refused(Exception):
    """The input cannot be rewritten exactly (exit 3)."""


class Unreadable(Exception):
    """The input cannot be read (exit 2)."""


def name(t):
    return t.decode("latin-1")


def array_code(size, signed=False):
    for c in "ILQ":
        if array.array(c).itemsize == size:
            return c.lower() if signed else c
    raise RuntimeError(f"no array type of {size} bytes")


U32, S32, U64 = array_code(4), array_code(4, signed=True), array_code(8)


def unpack_be(code, data):
    a = array.array(code)
    a.frombytes(data)
    if sys.byteorder == "little":
        a.byteswap()
    return a


def pack_be(code, values):
    a = array.array(code, values)
    if sys.byteorder == "little":
        a.byteswap()
    return a.tobytes()


def box(typ, payload):
    """A box of <typ> around <payload>, with a 64-bit size only when needed."""
    if 8 + len(payload) <= 0xFFFFFFFF:
        return struct.pack(">I4s", 8 + len(payload), typ) + payload
    return struct.pack(">I4sQ", 1, typ, 16 + len(payload)) + payload


def box_at(h, off, end, where):
    """(type, header length, box end) of the box whose header starts h[0:],
    found at offset <off> of a parent that ends at <end>: a 32-bit size, a
    64-bit one (size 1) or, for the last box, size 0 (to the parent's end)."""
    if len(h) < 8 or end - off < 8:
        raise Refused(f"{where}: {end - off} stray bytes at offset {off}")
    size, typ = struct.unpack_from(">I4s", h, 0)
    hl = 8
    if size == 1:
        if len(h) < 16 or end - off < 16:
            raise Refused(f"{where}: box {name(typ)} at offset {off} has its 64-bit size cut short")
        size = struct.unpack_from(">Q", h, 8)[0]
        hl = 16
    elif size == 0:
        size = end - off
    if size < hl or off + size > end:
        raise Refused(f"{where}: box {name(typ)} at offset {off} has size {size}, past its parent's end ({end})")
    return typ, hl, off + size


def children(buf, start, end, where):
    """(type, start, payload start, end) of each box in buf[start:end]."""
    off = start
    while off < end:
        typ, hl, b_end = box_at(buf[off:off + 16], off, end, where)
        yield typ, off, off + hl, b_end
        off = b_end


def top_level(f, file_size):
    """The file's top-level boxes, read from their headers only."""
    boxes, off = [], 0
    while off < file_size:
        f.seek(off)
        typ, hl, end = box_at(f.read(16), off, file_size, "top level")
        boxes.append((typ, off, off + hl, end))
        off = end
    return boxes


def only(boxes, typ, where, optional=False):
    found = [b for b in boxes if b[0] == typ]
    if len(found) > 1 or (not found and not optional):
        raise Refused(f"{where}: {len(found)} {name(typ)} boxes, not exactly one")
    return found[0] if found else None


# The payload bytes a version 0 / version 1 header needs, up to and
# including the last field this tool reads (elst: its count and one entry).
HEADER_NEED = {b"mvhd": (20, 32), b"mdhd": (20, 32), b"tkhd": (24, 36), b"elst": (20, 28)}


def version(typ, p):
    """The version of full box <typ>, its payload <p> checked long enough
    for every field this tool reads in that version."""
    if len(p) < 4:
        raise Refused(f"{name(typ)} is {len(p)} bytes, too short for its version and flags")
    v = p[0]
    if v not in (0, 1):
        raise Refused(f"{name(typ)} version {v} is not 0 or 1")
    need = HEADER_NEED[typ][v]
    if len(p) < need:
        raise Refused(f"{name(typ)} is {len(p)} bytes, too short for version {v} ({need})")
    return v


def duration_field(typ, p):
    """(offset, struct format) of the duration in the payload <p> of a
    version 0 or 1 mvhd, tkhd or mdhd."""
    v = version(typ, p)
    at = {b"mvhd": (16, 24), b"mdhd": (16, 24), b"tkhd": (20, 28)}[typ]
    return (at[0], ">I") if v == 0 else (at[1], ">Q")


def timescale(typ, p):
    ts = struct.unpack_from(">I", p, 12 if version(typ, p) == 0 else 20)[0]
    if ts == 0:
        raise Refused(f"{name(typ)} has timescale 0")
    return ts


def table(p, typ, entry_size):
    """The entries of an stts/ctts/stss/stsc/stco/co64 payload, as bytes,
    and their count."""
    if len(p) < 8:
        raise Refused(f"{name(typ)} is {len(p)} bytes")
    count = struct.unpack_from(">I", p, 4)[0]
    if len(p) < 8 + count * entry_size:
        raise Refused(f"{name(typ)} lists {count} entries in {len(p) - 8} bytes")
    return p[8:8 + count * entry_size], count


def expand(pairs, total, typ, code):
    """One value per sample from (count, value) pairs, which must cover
    exactly <total> samples."""
    out = array.array(code)
    for i in range(0, len(pairs), 2):
        if len(out) + pairs[i] > total:
            raise Refused(f"{name(typ)} describes more than the {total} samples of stsz")
        out.extend(array.array(code, [pairs[i + 1]]) * pairs[i])
    if len(out) != total:
        raise Refused(f"{name(typ)} describes {len(out)} samples, stsz {total}")
    return out


def rle(values):
    """(count, value) pairs of runs of equal values, flattened."""
    out, prev, c = [], None, 0
    for v in values:
        if c and v == prev:
            c += 1
            continue
        if c:
            out += (c, prev)
        prev, c = v, 1
    if c:
        out += (c, prev)
    return out


class Movie:
    """What a file's moov says about its one video track, read without
    reading its mdat."""

    def __init__(self, path):
        try:
            f = open(path, "rb")
        except OSError as e:
            raise Unreadable(f"{path}: {e.strerror}") from e
        with f:
            try:
                self.file_size = os.fstat(f.fileno()).st_size
                self._read(f)
            except OSError as e:
                raise Unreadable(f"{path}: {e.strerror}") from e
            except (struct.error, IndexError) as e:
                raise Refused(f"a box too short for its fields ({e})") from e

    def _read(self, f):
        top = top_level(f, self.file_size)
        moovs = [b for b in top if b[0] == b"moov"]
        mdats = [b for b in top if b[0] == b"mdat"]
        if len(moovs) != 1:
            raise Refused(f"{len(moovs)} moov boxes, not exactly one")
        if top[-1][0] != b"moov":
            raise Refused(f"the moov is not the last top-level box (top level: {' '.join(name(b[0]) for b in top)})")
        if len(mdats) != 1:
            raise Refused(f"{len(mdats)} mdat boxes, not exactly one")
        _, self.moov_off, payload, moov_end = moovs[0]
        if moov_end - self.moov_off > MAX_MOOV:
            raise Refused(f"the moov is {moov_end - self.moov_off} bytes, over 4 GiB")
        self.mdat = (mdats[0][2], mdats[0][3])
        f.seek(self.moov_off)
        buf = self.buf = f.read(moov_end - self.moov_off)
        if len(buf) != moov_end - self.moov_off:
            raise Unreadable(f"the moov ends {moov_end - self.moov_off - len(buf)} bytes early")
        self.moov_hl = payload - self.moov_off
        moov = list(children(buf, self.moov_hl, len(buf), "moov"))
        if any(b[0] == b"mvex" for b in moov):
            raise Refused("the moov holds mvex: a fragmented file")
        traks = [b for b in moov if b[0] == b"trak"]
        if len(traks) != 1:
            raise Refused(f"{len(traks)} tracks, not exactly one")
        self.mvhd = only(moov, b"mvhd", "moov")
        trak = list(children(buf, traks[0][2], traks[0][3], "trak"))
        self.tkhd = only(trak, b"tkhd", "trak")
        edts = only(trak, b"edts", "trak", optional=True)
        self.elst = None if edts is None else only(list(children(buf, edts[2], edts[3], "edts")), b"elst", "edts")
        mdia_b = only(trak, b"mdia", "trak")
        mdia = list(children(buf, mdia_b[2], mdia_b[3], "mdia"))
        self.mdhd = only(mdia, b"mdhd", "mdia")
        hdlr = self.payload(only(mdia, b"hdlr", "mdia"))
        if len(hdlr) < 12 or hdlr[8:12] != b"vide":
            raise Refused(f"the track is not video (handler {name(hdlr[8:12])!r})")
        minf = only(mdia, b"minf", "mdia")
        self.stbl = only(list(children(buf, minf[2], minf[3], "minf")), b"stbl", "minf")
        self.stbl_children = list(children(buf, self.stbl[2], self.stbl[3], "stbl"))
        st = {}
        for b in self.stbl_children:
            if b[0] not in STBL_KNOWN:
                raise Refused(f"an stbl child this tool does not rewrite: {name(b[0])}")
            if b[0] in st:
                raise Refused(f"stbl holds {name(b[0])} twice")
            st[b[0]] = b
        for need in (b"stsd", b"stts", b"stsc", b"stsz"):
            if need not in st:
                raise Refused(f"stbl has no {name(need)}")
        if (b"stco" in st) == (b"co64" in st):
            raise Refused("stbl needs exactly one of stco and co64")
        self._headers()
        self._tables(st)

    def payload(self, b):
        return self.buf[b[2]:b[3]]

    def _headers(self):
        self.movie_ts = timescale(b"mvhd", self.payload(self.mvhd))
        self.media_ts = timescale(b"mdhd", self.payload(self.mdhd))
        self.durations = {}
        for typ, b in ((b"mvhd", self.mvhd), (b"tkhd", self.tkhd), (b"mdhd", self.mdhd)):
            p = self.payload(b)
            off, fmt = duration_field(typ, p)
            self.durations[typ] = struct.unpack_from(fmt, p, off)[0]
        self.media_time = 0
        if self.elst is not None:
            p = self.payload(self.elst)
            if len(p) < 8:
                raise Refused(f"elst is {len(p)} bytes, too short for its entry count")
            count = struct.unpack_from(">I", p, 4)[0]
            if count != 1:
                raise Refused(f"an edit list with {count} entries, not one")
            v = version(b"elst", p)
            seg, mtime, ri, rf = struct.unpack_from(">IiHH" if v == 0 else ">QqHH", p, 8)
            if mtime == -1:
                raise Refused("the one edit is empty (media time -1)")
            if (ri, rf) != (1, 0):
                raise Refused(f"an edit at rate {ri} + {rf}/65536, not 1")
            self.durations[b"elst"] = seg
            self.media_time = mtime

    def _tables(self, st):
        self.stsd = self.buf[st[b"stsd"][1]:st[b"stsd"][3]]
        _, nd = table(self.payload(st[b"stsd"]), b"stsd", 0)
        if nd != 1:
            raise Refused(f"{nd} sample descriptions, not one")
        self.vf = {t: self.payload(b)[:4] for t, b in st.items()}
        # stsz: the sample count every other table must agree with.
        p = self.payload(st[b"stsz"])
        if len(p) < 12:
            raise Refused(f"stsz is {len(p)} bytes")
        self.const_size, n = struct.unpack_from(">II", p, 4)
        if n == 0:
            raise Refused("the track has no samples")
        if self.const_size:
            self.sizes = array.array(U32, [self.const_size]) * n
        else:
            if len(p) < 12 + 4 * n:
                raise Refused(f"stsz lists {n} sizes in {len(p) - 12} bytes")
            self.sizes = unpack_be(U32, p[12:12 + 4 * n])
        self.n = n
        raw, _ = table(self.payload(st[b"stts"]), b"stts", 8)
        self.deltas = expand(unpack_be(U32, raw), n, b"stts", U32)
        self.ctts = None
        if b"ctts" in st:
            p = self.payload(st[b"ctts"])
            if len(p) < 8:
                raise Refused(f"ctts is {len(p)} bytes")
            if p[0] not in (0, 1):
                raise Refused(f"ctts version {p[0]} is not 0 or 1")
            raw, _ = table(p, b"ctts", 8)
            pairs = unpack_be(U32, raw)
            if p[0] == 1:          # version 1: signed offsets
                pairs = [v - (1 << 32) if i % 2 and v >= 1 << 31 else v for i, v in enumerate(pairs)]
                if any(pairs[i] < 0 for i in range(1, len(pairs), 2)):
                    # FFmpeg's demuxer shifts decode times by the most
                    # negative offset but the last entry's, so a cut ending
                    # on a negative offset reads with other decode times
                    # than -stream_loop's cut (t_09bad2e3 review r1, B2).
                    raise Refused("ctts version 1 with negative composition offsets: a cut can demux with other decode times")
            else:
                high = [pairs[i] for i in range(1, len(pairs), 2) if pairs[i] >= 1 << 31]
                if high:
                    # FFmpeg reads a version-0 offset with the high bit set
                    # as negative, with the same cut-dependent decode
                    # times as version 1 (t_09bad2e3 review r2, B5).
                    raise Refused(f"ctts version 0 with an offset of 2^31 or more ({high[0]}): a reader can take it as negative")
            self.ctts = expand(pairs, n, b"ctts", S32 if p[0] == 1 else U32)
        self.sync = None
        if b"stss" in st:
            raw, _ = table(self.payload(st[b"stss"]), b"stss", 4)
            nums = unpack_be(U32, raw)
            if any(not 1 <= s <= n for s in nums) or any(nums[i] >= nums[i + 1] for i in range(len(nums) - 1)):
                raise Refused("stss lists a sample number out of order or outside the track")
            self.sync = array.array(U32, (s - 1 for s in nums))
        # Chunks into sample offsets: any number of samples per chunk.
        if b"co64" in st:
            raw, nc = table(self.payload(st[b"co64"]), b"co64", 8)
            chunks = unpack_be(U64, raw)
        else:
            raw, nc = table(self.payload(st[b"stco"]), b"stco", 4)
            chunks = unpack_be(U32, raw)
        raw, ns = table(self.payload(st[b"stsc"]), b"stsc", 12)
        stsc = unpack_be(U32, raw)
        if ns == 0:
            raise Refused("stsc has no entry")
        offsets = array.array(U64)
        for e in range(ns):
            first, per, sdi = stsc[3 * e:3 * e + 3]
            last = stsc[3 * e + 3] - 1 if e + 1 < ns else nc
            if (e == 0 and first != 1) or first > last or last > nc or per == 0:
                raise Refused(f"stsc entry {e + 1} ({first}, {per}, {sdi}) does not fit {nc} chunks")
            if sdi != 1:
                raise Refused(f"stsc entry {e + 1} names sample description {sdi}, not 1")
            for c in range(first - 1, last):
                at = chunks[c]
                for _ in range(per):
                    if len(offsets) >= n:
                        raise Refused(f"stsc and the chunk offsets describe more than the {n} samples of stsz")
                    offsets.append(at)
                    at += self.sizes[len(offsets) - 1]
        if len(offsets) != n:
            raise Refused(f"stsc and the chunk offsets describe {len(offsets)} samples, stsz {n}")
        self.offsets = offsets
        lo, hi = self.mdat
        for s in range(n):
            if offsets[s] < lo or offsets[s] + self.sizes[s] > hi:
                raise Refused(f"sample {s + 1} ({self.sizes[s]} bytes at {offsets[s]}) is not inside the mdat ({lo} to {hi})")
        self.media_dur = sum(self.deltas)
        self.first, self.last, self.end = presentation(self.deltas, self.ctts)


def presentation(deltas, ctts):
    """((start, sample) of the earliest presentation, (start, sample) of the
    latest, the end of the last one), in the media timescale: sample k
    starts at its decode time plus its composition offset."""
    dts, first, last, end = 0, None, None, 0
    for k, d in enumerate(deltas):
        c = dts + (ctts[k] if ctts is not None else 0)
        if first is None or c < first[0]:
            first = (c, k)
        if last is None or c > last[0]:
            last = (c, k)
        end = max(end, c + d)
        dts += d
    return first, last, end


def movie_duration(mv, end):
    """The edited presentation's length, from <mv>'s media time to the end
    <end> of its last sample, in the movie timescale, rounded up to the next
    movie tick (as FFmpeg's muxer writes it)."""
    return -(-(end - mv.media_time) * mv.movie_ts // mv.media_ts)


def edit_problem(mv):
    """Why <mv>'s one edit does not present every sample once and only
    them, or None. The edit starts at the earliest sample's presentation
    (0 without ctts; the composition shift with it) and ends after the
    latest sample's start, no later than the presentation's end rounded up
    to the next movie tick. "After" holds in media ticks too: the end read
    in the media timescale, rounded down, is still after that start (a
    reader that converts the edit to media ticks must not lose the sample;
    sub-tick margins are refused). No edit at all presents every sample."""
    if mv.elst is None:
        return None
    (c0, k0), (c1, k1), end = mv.first, mv.last, mv.end
    seg, mt = mv.durations[b"elst"], mv.media_time
    if mt > c0:
        return f"the edit starts at media time {mt}, after sample {k0 + 1}'s presentation at {c0}: it would skip sample {k0 + 1}"
    if mt < c0:
        return f"the edit starts at media time {mt}, before sample {k0 + 1}'s presentation at {c0}: it would add time before sample {k0 + 1}"
    # The edit's end, mt + seg * media_ts / movie_ts, in exact integers.
    if seg * mv.media_ts <= (c1 - mt) * mv.movie_ts:
        return (f"the edit ends at media time {mt} + {seg}/{mv.movie_ts} s, at or before sample {k1 + 1}'s presentation "
                f"at {c1}/{mv.media_ts} s: it would trim sample {k1 + 1}")
    if mt + seg * mv.media_ts // mv.movie_ts <= c1:
        return (f"the edit ends at media tick {mt + seg * mv.media_ts // mv.movie_ts} once read in the media timescale "
                f"(rounded down from {mt} + {seg}/{mv.movie_ts} s), at or before sample {k1 + 1}'s presentation at {c1}: "
                f"it would trim sample {k1 + 1}")
    if seg > movie_duration(mv, end):
        return (f"the edit runs {seg} movie ticks of 1/{mv.movie_ts} s, past the presentation's end at {end}/{mv.media_ts} s "
                f"rounded up to a movie tick ({movie_duration(mv, end)}): it would add time after sample {k1 + 1}")
    return None


def repeat(a, n_out):
    q, r = divmod(n_out, len(a))
    return a * q + a[:r]


def plan(mv, n_out):
    """The output's per-sample values and header durations."""
    why = edit_problem(mv)
    if why:
        raise Refused(why)
    if mv.elst is None and mv.ctts is not None:
        # Without an edit, a composition shift starts the presentation
        # late, and -stream_loop does not loop it the same way.
        raise Refused("ctts without an edit list: the presentation's start is not the clip's")
    n = mv.n
    p = {
        "deltas": repeat(mv.deltas, n_out),
        "sizes": repeat(mv.sizes, n_out),
        "offsets": repeat(mv.offsets, n_out),
        "ctts": None if mv.ctts is None else repeat(mv.ctts, n_out),
        "sync": None if mv.sync is None else array.array(
            U32, (c * n + s for c in range(-(-n_out // n)) for s in mv.sync if c * n + s < n_out)),
    }
    p["media_dur"] = sum(p["deltas"])
    # The movie, track and edit durations: the edited presentation, from
    # the edit's media time to the end of the last presented sample (not
    # the decode duration: with ctts, a cut can end on a reordered frame).
    p["movie_dur"] = movie_duration(mv, presentation(p["deltas"], p["ctts"])[2])
    return p


def new_moov(mv, p, n_out):
    """The moov with the new sample table and durations; every other box
    byte for byte."""
    repl = {}
    for typ, b, value in ((b"mvhd", mv.mvhd, p["movie_dur"]), (b"tkhd", mv.tkhd, p["movie_dur"]),
                          (b"mdhd", mv.mdhd, p["media_dur"])):
        pl = bytearray(mv.payload(b))
        off, fmt = duration_field(typ, pl)
        if fmt == ">I" and value > 0xFFFFFFFF:
            raise Refused(f"the new duration {value} does not fit version-0 {name(typ)}")
        struct.pack_into(fmt, pl, off, value)
        repl[b[1]] = box(typ, bytes(pl))
    if mv.elst is not None:
        pl = bytearray(mv.payload(mv.elst))
        if pl[0] == 0 and p["movie_dur"] > 0xFFFFFFFF:
            raise Refused(f"the new duration {p['movie_dur']} does not fit version-0 elst")
        struct.pack_into(">I" if pl[0] == 0 else ">Q", pl, 8, p["movie_dur"])
        repl[mv.elst[1]] = box(b"elst", bytes(pl))
    vf = mv.vf
    stts = rle(p["deltas"])
    tables = {
        b"stsd": mv.stsd,
        b"stts": box(b"stts", vf[b"stts"] + struct.pack(">I", len(stts) // 2) + pack_be(U32, stts)),
        b"stsc": box(b"stsc", vf[b"stsc"] + struct.pack(">IIII", 1, 1, 1, 1)),
    }
    if p["ctts"] is not None:
        ctts = rle(p["ctts"])
        tables[b"ctts"] = box(b"ctts", vf[b"ctts"] + struct.pack(">I", len(ctts) // 2)
                              + b"".join(struct.pack(">Ii" if vf[b"ctts"][0] == 1 else ">II", ctts[i], ctts[i + 1])
                                         for i in range(0, len(ctts), 2)))
    if p["sync"] is not None:
        tables[b"stss"] = box(b"stss", vf[b"stss"] + struct.pack(">I", len(p["sync"])) + pack_be(U32, (s + 1 for s in p["sync"])))
    if mv.const_size:
        tables[b"stsz"] = box(b"stsz", vf[b"stsz"] + struct.pack(">II", mv.const_size, n_out))
    else:
        tables[b"stsz"] = box(b"stsz", vf[b"stsz"] + struct.pack(">II", 0, n_out) + pack_be(U32, p["sizes"]))
    co64 = box(b"co64", vf.get(b"co64", vf.get(b"stco")) + struct.pack(">I", n_out) + pack_be(U64, p["offsets"]))
    tables[b"co64"] = tables[b"stco"] = co64
    repl[mv.stbl[1]] = box(b"stbl", b"".join(tables[b[0]] for b in mv.stbl_children))

    def rebuild(start, end):
        parts = []
        for typ, b_start, b_payload, b_end in children(mv.buf, start, end, "moov"):
            if b_start in repl:
                parts.append(repl[b_start])
            elif typ in PATH and any(b_start < r < b_end for r in repl):
                parts.append(box(typ, rebuild(b_payload, b_end)))
            else:
                parts.append(mv.buf[b_start:b_end])
        return b"".join(parts)

    return box(b"moov", rebuild(mv.moov_hl, len(mv.buf)))


def verify(path, mv, p, n_out, size):
    """Read the written file back and check it against the plan."""
    try:
        om = Movie(path)
    except (Refused, Unreadable) as e:
        raise Refused(f"the output failed verification: {e}") from e
    problems = []
    if om.file_size != size:
        problems.append(f"{om.file_size} bytes, {size} written")
    if om.moov_off != mv.moov_off or om.mdat != mv.mdat:
        problems.append("the bytes before the moov moved")
    if om.n != n_out:
        problems.append(f"{om.n} samples, not {n_out}")
    # The header durations against the written tables themselves, not the
    # plan: mdhd the decode duration, mvhd, tkhd and the edit the edited
    # presentation, and the edit presenting every sample.
    if om.durations[b"mdhd"] != om.media_dur:
        problems.append(f"mdhd duration {om.durations[b'mdhd']}, the written stts sums to {om.media_dur}")
    want = movie_duration(om, om.end)
    for typ in (b"mvhd", b"tkhd") + ((b"elst",) if om.elst is not None else ()):
        if om.durations.get(typ) != want:
            problems.append(f"{name(typ)} duration {om.durations.get(typ)}, the written tables present {want}")
    if (om.elst is None) != (mv.elst is None) or om.media_time != mv.media_time:
        problems.append(f"the edit's media time is {om.media_time if om.elst is not None else 'gone'}, not {mv.media_time}")
    why = edit_problem(om)
    if why:
        problems.append(f"the written edit does not present every sample: {why}")
    if om.stsd != mv.stsd:
        problems.append("stsd differs from the input's")
    for key, got in (("deltas", om.deltas), ("sizes", om.sizes), ("offsets", om.offsets), ("ctts", om.ctts), ("sync", om.sync)):
        if (got is None) != (p[key] is None) or (got is not None and list(got) != list(p[key])):
            problems.append(f"the samples' {key} are not clip sample k mod {mv.n}'s")
    lo, hi = om.mdat
    if any(om.offsets[s] < lo or om.offsets[s] + om.sizes[s] > hi for s in range(om.n)):
        problems.append("a sample lies outside the mdat")
    if problems:
        raise Refused("the output failed verification: " + "; ".join(problems))


class Interrupted(BaseException):
    """SIGTERM or SIGINT, raised so the write unwinds through its cleanup."""

    def __init__(self, signum):
        super().__init__(signum)
        self.signum = signum


class TmpExists(Exception):
    """<out>.tmp is there, and not this run's (exit 2)."""


def on_signal(signum, frame):
    raise Interrupted(signum)


def write(src, out, n_out):
    """(movie, output bytes, moov bytes): <out> written and verified, or an
    exception and nothing of this run's left behind. <out>.tmp is created
    exclusively: one that is already there is never written or removed."""
    mv = Movie(src)
    p = plan(mv, n_out)
    moov = new_moov(mv, p, n_out)
    size = mv.moov_off + len(moov)
    tmp = out + ".tmp"
    created = False
    try:
        # SIGINT and SIGTERM wait while the .tmp is created and marked as
        # this run's, so no signal falls between the two; one that came
        # meanwhile unwinds through the cleanup below once unblocked.
        held = {signal.SIGINT, signal.SIGTERM}
        signal.pthread_sigmask(signal.SIG_BLOCK, held)
        try:
            try:
                fo = open(tmp, "xb")
            except FileExistsError as e:
                raise TmpExists(f"{tmp} already exists (an interrupted run's?): remove it first") from e
            created = True
        finally:
            signal.pthread_sigmask(signal.SIG_UNBLOCK, held)
        with open(src, "rb") as fi, fo:
            left = mv.moov_off
            while left:
                chunk = fi.read(min(left, COPY_CHUNK))
                if not chunk:
                    raise Unreadable(f"{src} ended {left} bytes before its moov while being copied")
                fo.write(chunk)
                left -= len(chunk)
            fo.write(moov)
            fo.flush()
            os.fsync(fo.fileno())
        verify(tmp, mv, p, n_out, size)
        os.rename(tmp, out)
        created = False
    except BaseException:
        if created:
            try:
                os.unlink(tmp)
            except FileNotFoundError:
                pass
        raise
    try:
        d = os.open(os.path.dirname(os.path.abspath(out)), os.O_RDONLY)
        try:
            os.fsync(d)
        finally:
            os.close(d)
    except OSError:
        pass                       # a directory that cannot be synced: the rename stands
    return mv, size, len(moov)


def main(argv=None):
    ap = argparse.ArgumentParser(prog="mov-cycle.py", description="A QuickTime clip played as a long file (D-071).")
    ap.add_argument("src", metavar="in.mov")
    ap.add_argument("out", metavar="out.mov")
    ap.add_argument("--frames", type=int, required=True, help="the output's sample count, 1 or more")
    a = ap.parse_args(argv)
    if a.frames < 1:
        ap.error(f"--frames {a.frames}: needs 1 or more")
    if os.path.lexists(a.out):
        ap.error(f"{a.out} already exists: this tool never replaces a file")
    if os.path.lexists(a.out + ".tmp"):
        ap.error(f"{a.out}.tmp already exists (an interrupted run's?): this tool never touches a .tmp it did not create")
    signal.signal(signal.SIGTERM, on_signal)
    signal.signal(signal.SIGINT, on_signal)
    try:
        mv, size, moov = write(a.src, a.out, a.frames)
    except Interrupted as e:
        if os.path.exists(a.out):
            left = f"{a.out} was already complete"
        elif os.path.lexists(a.out + ".tmp"):
            left = f"{a.out}.tmp is still there"
        else:
            left = f"no {a.out} and no {a.out}.tmp"
        print(f"mov-cycle: interrupted by signal {e.signum}; {left}", file=sys.stderr)
        return 128 + e.signum
    except TmpExists as e:
        print(f"mov-cycle: {e}", file=sys.stderr)
        return 2
    except Unreadable as e:
        print(f"mov-cycle: unreadable input: {e}", file=sys.stderr)
        return 2
    except Refused as e:
        print(f"mov-cycle: refused: {a.src}: {e}", file=sys.stderr)
        return 3
    except (OSError, MemoryError) as e:
        print(f"mov-cycle: could not write {a.out}: {e}", file=sys.stderr)
        return 1
    print(f"mov-cycle: {a.out}: {mv.n} source frames, {a.frames} output frames, {size} bytes, moov {moov} bytes")
    return 0


if __name__ == "__main__":
    sys.exit(main())
