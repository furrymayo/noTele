#!/usr/bin/env python3
"""scripts/crash-test-sys.py: the crash test's host-side helpers (D-068 j,
M4-05 round 4). Python standard library only; Linux only; tooling, never
on the live path.

  crash-test-sys.py sample <out.csv> [--parent <pid>]
      one line a second until killed (or the parent is gone), CLOCK_MONOTONIC ns first (the clock of
      every heartbeat and event of the crash test):
      mono_ns, mem_some_pct, mem_full_pct, io_some_pct, io_full_pct (the
      share of that second some/all tasks stalled, from /proc/pressure's
      `total` microseconds), pgscan_direct_s, pgsteal_direct_s,
      pgscan_kswapd_s, pgsteal_kswapd_s (pages a second, /proc/vmstat),
      mem_free_mb, cached_mb (/proc/meminfo), read_mb_s, write_mb_s (whole
      disks, /proc/diskstats), disk_busy_pct (the busiest disk's share of
      the second with I/O in flight), read_await_ms (mean time a read
      request took that second). Flushed every line.

  crash-test-sys.py evict --file <loop.mov> --unit <notele-video@1.service>
                          --out <evict.csv> --parent <pid> [--behind-s 2]
                          [--fps 59.94] [--frame-bytes N] [--period-ms 250]
      the eviction sidecar (review r5 R9): drops the input's pages from the
      page cache once the core has read them, so the loop cannot crowd out
      every other process's memory. The input is pinned by (st_dev, st_ino)
      when the sidecar starts, never by path. Each second the unit's MainPID
      is read again and checked against /proc/<pid>/stat's start time. Each
      period every descriptor of the core on that inode is read
      (/proc/<pid>/fdinfo); posix_fadvise(DONTNEED) is issued only behind
      the lowest offset among the descriptors that moved forward steadily
      through the last second, less behind-s seconds of frames. A move
      backwards, a jump larger than four times the core's read rate, a new
      or closed descriptor, or a new core suspends eviction until a second
      of steady progress. It exits within a period of the shell that started
      it (--parent) going away. evict.csv: mono_ns, kind (status once a
      second, evict for every range advised, suspend, core, exit), pid,
      frontier, from, to (bytes), note.

  crash-test-sys.py drop --file <path>
      fdatasync and drop the whole file from the page cache (after the loop
      is written, so a case starts with the cache free).
"""

import argparse
import os
import subprocess
import sys
import time

PSI = ("memory", "io")


def read_psi(kind):
    """{"some": total_us, "full": total_us} of /proc/pressure/<kind>."""
    out = {}
    try:
        with open(f"/proc/pressure/{kind}") as f:
            for line in f:
                parts = line.split()
                tot = [p for p in parts[1:] if p.startswith("total=")]
                if parts and tot:
                    out[parts[0]] = int(tot[0].split("=", 1)[1])
    except OSError:
        pass
    return out


def read_vmstat():
    want = ("pgscan_direct", "pgsteal_direct", "pgscan_kswapd", "pgsteal_kswapd")
    out = dict.fromkeys(want, 0)
    try:
        with open("/proc/vmstat") as f:
            for line in f:
                k, _, v = line.partition(" ")
                if k in out:
                    out[k] = int(v)
    except OSError:
        pass
    return out


def read_meminfo():
    out = {"MemFree": 0, "Cached": 0}
    try:
        with open("/proc/meminfo") as f:
            for line in f:
                k, _, v = line.partition(":")
                if k in out:
                    out[k] = int(v.split()[0])
    except OSError:
        pass
    return out


def is_disk(name):
    if name.startswith("sd") or name.startswith("vd"):
        return name[2:].isalpha()
    if name.startswith("nvme"):
        return "n" in name[4:] and "p" not in name[4:]
    return False


def read_disks():
    """(sectors read, sectors written, reads completed, ms reading,
    {disk: ms with I/O in flight}) over the whole disks."""
    r = w = n = ms = 0
    busy = {}
    try:
        with open("/proc/diskstats") as f:
            for line in f:
                p = line.split()
                if len(p) > 12 and is_disk(p[2]):
                    n += int(p[3])
                    r += int(p[5])
                    ms += int(p[6])
                    w += int(p[9])
                    busy[p[2]] = int(p[12])
    except OSError:
        pass
    return r, w, n, ms, busy


HEADER = (
    "mono_ns,mem_some_pct,mem_full_pct,io_some_pct,io_full_pct,"
    "pgscan_direct_s,pgsteal_direct_s,pgscan_kswapd_s,pgsteal_kswapd_s,"
    "mem_free_mb,cached_mb,read_mb_s,write_mb_s,disk_busy_pct,read_await_ms"
)


def sample(out, parent=None):
    with open(out, "w") as f:
        f.write(HEADER + "\n")
        f.flush()
        prev_t = time.monotonic_ns()
        prev_psi = {k: read_psi(k) for k in PSI}
        prev_vm = read_vmstat()
        prev_disk = read_disks()
        while parent is None or Proc().parent_alive(parent):
            time.sleep(max(0.0, 1.0 - (time.monotonic_ns() - prev_t) / 1e9))
            t = time.monotonic_ns()
            dt = (t - prev_t) / 1e9 or 1.0
            psi = {k: read_psi(k) for k in PSI}
            vm = read_vmstat()
            disk = read_disks()
            mem = read_meminfo()
            pct = []
            for k in PSI:
                for s in ("some", "full"):
                    d = psi[k].get(s, 0) - prev_psi[k].get(s, 0)
                    pct.append(f"{100.0 * d / 1e6 / dt:.1f}")
            rates = [f"{(vm[k] - prev_vm[k]) / dt:.0f}" for k in ("pgscan_direct", "pgsteal_direct", "pgscan_kswapd", "pgsteal_kswapd")]
            io = [f"{(disk[i] - prev_disk[i]) * 512 / 1e6 / dt:.1f}" for i in (0, 1)]
            busy = max((v - prev_disk[4].get(k, v) for k, v in disk[4].items()), default=0)
            io.append(f"{100.0 * busy / 1000.0 / dt:.1f}")
            reads = disk[2] - prev_disk[2]
            io.append(f"{(disk[3] - prev_disk[3]) / reads:.2f}" if reads > 0 else "0")
            f.write(",".join([str(t)] + pct + rates + [str(mem["MemFree"] // 1024), str(mem["Cached"] // 1024)] + io) + "\n")
            f.flush()
            prev_t, prev_psi, prev_vm, prev_disk = t, psi, vm, disk


class Proc:
    """What the sidecar reads from the system: replaced in the selftest by
    a mock /proc (scripts/crash-test-sys-selftest.py)."""

    def main_pid(self, unit):
        try:
            out = subprocess.run(
                ["systemctl", "--user", "show", "-p", "MainPID", "--value", unit],
                capture_output=True, text=True, timeout=5,
            ).stdout.strip()
            return int(out) if out.isdigit() and out != "0" else None
        except (OSError, subprocess.SubprocessError, ValueError):
            return None

    def start_time(self, pid):
        """Field 22 of /proc/<pid>/stat (clock ticks since boot)."""
        try:
            with open(f"/proc/{pid}/stat") as f:
                rest = f.read().rsplit(")", 1)[1].split()
            return int(rest[19])
        except (OSError, IndexError, ValueError):
            return None

    def fds(self, pid, ident):
        """{fd: position} of `pid`'s descriptors open on inode `ident`
        ((st_dev, st_ino)); None when the process cannot be read."""
        try:
            names = os.listdir(f"/proc/{pid}/fd")
        except OSError:
            return None
        out = {}
        for name in names:
            try:
                st = os.stat(f"/proc/{pid}/fd/{name}")
                if (st.st_dev, st.st_ino) != ident:
                    continue
                with open(f"/proc/{pid}/fdinfo/{name}") as f:
                    for line in f:
                        if line.startswith("pos:"):
                            out[int(name)] = int(line.split()[1])
            except (OSError, ValueError):
                continue
        return out

    def parent_alive(self, parent):
        return os.getppid() == parent


class Evictor:
    """The eviction rule, one step per period ([`step`]); see the module
    text. `advise(start, end)` drops [start, end) from the cache; `log`
    takes (kind, pid, frontier, start, end, note)."""

    WINDOW_S = 1.0

    def __init__(self, ident, unit, behind, rate, proc, advise, log):
        self.ident, self.unit, self.behind, self.rate = ident, unit, behind, rate
        self.proc, self.advise, self.log = proc, advise, log
        self.core = None          # (pid, start time)
        self.hist = {}            # fd -> [(t, pos), ...] over the last window
        self.evicted = 0
        self.suspended_until = None
        self.last_core_check = None
        self.last_status = None
        self.frontier = None

    def suspend(self, t, why):
        self.suspended_until = t + self.WINDOW_S
        self.log("suspend", self.core[0] if self.core else None, self.frontier, None, None, why)

    def step(self, t):
        if self.last_core_check is None or t - self.last_core_check >= 1.0:
            self.last_core_check = t
            pid = self.proc.main_pid(self.unit)
            ident = (pid, self.proc.start_time(pid)) if pid else None
            if ident != self.core:
                self.core, self.hist, self.evicted, self.frontier = ident, {}, 0, None
                self.log("core", pid, None, None, None, f"start time {ident[1] if ident else None}")
                self.suspend(t, "a new core: nothing is trusted until it has read steadily for a second")
        if self.core is None:
            return
        pos = self.proc.fds(self.core[0], self.ident)
        if pos is None:
            self.core = None
            return
        if set(pos) != set(self.hist):
            new, gone = sorted(set(pos) - set(self.hist)), sorted(set(self.hist) - set(pos))
            for fd in gone:
                del self.hist[fd]
            for fd in new:
                self.hist[fd] = []
            if self.hist or gone:
                self.suspend(t, f"descriptors changed (new {new}, closed {gone})")
        for fd, p in pos.items():
            h = self.hist[fd]
            if h:
                pt, pp = h[-1]
                jump = max(4 * self.rate * max(t - pt, 0.0), 1)
                if p < pp:
                    self.hist[fd] = []
                    self.suspend(t, f"fd {fd} went back from {pp} to {p}")
                elif p - pp > jump:
                    self.hist[fd] = []
                    self.suspend(t, f"fd {fd} jumped {p - pp} bytes (a seek)")
            self.hist[fd].append((t, p))
            self.hist[fd] = [(a, b) for a, b in self.hist[fd] if a >= t - self.WINDOW_S - 0.5]
        if self.last_status is None or t - self.last_status >= 1.0:
            self.last_status = t
            self.log("status", self.core[0], self.frontier, None, self.evicted, " ".join(f"{fd}:{p}" for fd, p in sorted(pos.items())))
        if self.suspended_until is not None and t < self.suspended_until:
            return
        moving = []
        for fd, h in self.hist.items():
            old = [b for a, b in h if a <= t - self.WINDOW_S]
            if h and old and h[-1][1] > old[-1]:
                moving.append(h[-1][1])
        if not moving:
            return
        self.frontier = min(moving)
        end = (self.frontier - self.behind) // 4096 * 4096
        if end > self.evicted:
            self.advise(self.evicted, end)
            self.log("evict", self.core[0], self.frontier, self.evicted, end, "")
            self.evicted = end


def evict(args):
    st = os.stat(args.file)
    ident = (st.st_dev, st.st_ino)
    fd = os.open(args.file, os.O_RDONLY)
    fst = os.fstat(fd)
    if (fst.st_dev, fst.st_ino) != ident:
        print("crash-test-sys.py evict: the input changed while it was opened", file=sys.stderr)
        return 2
    rate = args.fps * args.frame_bytes
    proc = Proc()
    with open(args.out, "w") as out:
        out.write("mono_ns,kind,pid,frontier,from,to,note\n")
        out.flush()

        def log(kind, pid, frontier, start, end, note):
            row = [time.monotonic_ns(), kind, pid, frontier, start, end, note]
            out.write(",".join("" if v is None else str(v).replace(",", ";") for v in row) + "\n")
            out.flush()

        e = Evictor(ident, args.unit, int(args.behind_s * rate), rate, proc,
                    lambda a, b: os.posix_fadvise(fd, a, b - a, os.POSIX_FADV_DONTNEED), log)
        while True:
            if not proc.parent_alive(args.parent):
                log("exit", None, None, None, None, f"the parent {args.parent} is gone")
                return 0
            e.step(time.monotonic())
            time.sleep(args.period_ms / 1000.0)


def drop(path):
    fd = os.open(path, os.O_RDONLY)
    try:
        os.fdatasync(fd)
    except OSError:
        pass
    os.posix_fadvise(fd, 0, 0, os.POSIX_FADV_DONTNEED)
    os.close(fd)


def main(argv):
    p = argparse.ArgumentParser(prog="crash-test-sys.py")
    sub = p.add_subparsers(dest="cmd", required=True)
    s = sub.add_parser("sample")
    s.add_argument("out")
    s.add_argument("--parent", type=int, default=None)
    e = sub.add_parser("evict")
    e.add_argument("--file", required=True)
    e.add_argument("--unit", required=True)
    e.add_argument("--out", required=True)
    e.add_argument("--parent", type=int, required=True)
    e.add_argument("--behind-s", type=float, default=2.0)
    e.add_argument("--fps", type=float, default=60000 / 1001)
    e.add_argument("--frame-bytes", type=int, default=1920 * 1080 * 8 // 3)
    e.add_argument("--period-ms", type=int, default=250)
    d = sub.add_parser("drop")
    d.add_argument("--file", required=True)
    a = p.parse_args(argv[1:])
    if not sys.platform.startswith("linux"):
        print("crash-test-sys.py: Linux only", file=sys.stderr)
        return 3
    try:
        if a.cmd == "sample":
            sample(a.out, a.parent)
        elif a.cmd == "evict":
            return evict(a)
        else:
            drop(a.file)
    except KeyboardInterrupt:
        pass
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
