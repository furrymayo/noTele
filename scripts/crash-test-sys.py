#!/usr/bin/env python3
"""scripts/crash-test-sys.py: the crash test's host-side helpers (D-068 j,
M4-05 round 4). Python standard library only; Linux only; tooling, never
on the live path.

  crash-test-sys.py sample <out.csv>
      one line a second until killed, CLOCK_MONOTONIC ns first (the clock of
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
                          --out <evict.csv> [--behind-s 2] [--ahead-s 0]
                          [--fps 59.94] [--frame-bytes N] [--period-ms 250]
      the eviction sidecar: every period, the read offset of the video core
      (the unit's MainPID) on the input file, from /proc/<pid>/fdinfo, and
      posix_fadvise(DONTNEED) of the file from 0 to that offset minus
      behind-s seconds of frames, so the input's pages leave the page cache
      once the core has read them and the loop cannot crowd out every other
      process's memory. With --ahead-s above 0 it also asks the kernel to
      read the file ahead of the core (posix_fadvise WILLNEED of [offset,
      offset + ahead-s seconds of frames]), so the core's reads come from
      memory and a slow moment of the disk is absorbed by that much read
      ahead. One CSV line a second: mono_ns, pid, offset, evicted_to,
      ahead_to (bytes). A core that restarts (a new MainPID) is found again.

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


def sample(out):
    with open(out, "w") as f:
        f.write(HEADER + "\n")
        f.flush()
        prev_t = time.monotonic_ns()
        prev_psi = {k: read_psi(k) for k in PSI}
        prev_vm = read_vmstat()
        prev_disk = read_disks()
        while True:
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


def main_pid(unit):
    try:
        out = subprocess.run(
            ["systemctl", "--user", "show", "-p", "MainPID", "--value", unit],
            capture_output=True, text=True, timeout=5,
        ).stdout.strip()
        return int(out) if out.isdigit() and out != "0" else None
    except (OSError, subprocess.SubprocessError, ValueError):
        return None


def read_offset(pid, path):
    """The highest read offset among `pid`'s open descriptors of `path`."""
    best = None
    try:
        fds = os.listdir(f"/proc/{pid}/fd")
    except OSError:
        return None
    real = os.path.realpath(path)
    for fd in fds:
        try:
            if os.path.realpath(f"/proc/{pid}/fd/{fd}") != real:
                continue
            with open(f"/proc/{pid}/fdinfo/{fd}") as f:
                for line in f:
                    if line.startswith("pos:"):
                        pos = int(line.split()[1])
                        best = pos if best is None else max(best, pos)
        except (OSError, ValueError):
            continue
    return best


def evict(args):
    per_s = args.fps * args.frame_bytes
    behind, ahead = int(args.behind_s * per_s), int(args.ahead_s * per_s)
    fd = os.open(args.file, os.O_RDONLY)
    pid, last_log = None, 0
    with open(args.out, "w") as log:
        log.write("mono_ns,pid,offset,evicted_to,ahead_to\n")
        log.flush()
        evicted = ahead_to = 0
        while True:
            t = time.monotonic_ns()
            if pid is None or not os.path.exists(f"/proc/{pid}"):
                pid = main_pid(args.unit)
                evicted = ahead_to = 0
            off = read_offset(pid, args.file) if pid else None
            if off is not None:
                to = max(0, off - behind)
                if to < evicted:
                    # The core started reading the file again (a new case
                    # or a restart): evict from the start again.
                    evicted = ahead_to = 0
                if to > evicted:
                    os.posix_fadvise(fd, 0, to, os.POSIX_FADV_DONTNEED)
                    evicted = to
                if ahead:
                    # Only what was not asked for yet: the kernel queues the
                    # reads and returns; pages already cached are skipped.
                    # At most half a second of frames a period (twice the
                    # core's rate), so a fresh start does not queue seconds
                    # of reads in front of the core's own.
                    start = max(off, ahead_to)
                    end = min(off + ahead, start + int(per_s / 2))
                    if end > start:
                        os.posix_fadvise(fd, start, end - start, os.POSIX_FADV_WILLNEED)
                        ahead_to = end
            if t - last_log >= 1_000_000_000:
                last_log = t
                log.write(f"{t},{pid or ''},{'' if off is None else off},{evicted},{ahead_to}\n")
                log.flush()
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
    e = sub.add_parser("evict")
    e.add_argument("--file", required=True)
    e.add_argument("--unit", required=True)
    e.add_argument("--out", required=True)
    e.add_argument("--behind-s", type=float, default=2.0)
    e.add_argument("--ahead-s", type=float, default=0.0)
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
            sample(a.out)
        elif a.cmd == "evict":
            evict(a)
        else:
            drop(a.file)
    except KeyboardInterrupt:
        pass
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
